use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Mutex;

use block2::RcBlock;
use objc2_foundation::{
    NSData, NSError, NSHTTPURLResponse, NSMutableURLRequest, NSString, NSURL,
    NSURLRequestCachePolicy, NSURLResponse, NSURLSession, NSURLSessionConfiguration,
};
use serde_json::{Value, json};

use misthub::core::catalog::url_encode;
use misthub::core::updater::detect_archive_format;

use crate::platform::installer::fetch_url_bytes_blocking;

/// Public GitHub OAuth App Client ID for MistHub (Device Flow enabled, no secret required).
pub const GITHUB_OAUTH_CLIENT_ID: &str = "Ov23liWaOTAIfe1L01XX";
pub const GITHUB_DEVICE_CODE_URL: &str = "https://github.com/login/device/code";
pub const GITHUB_OAUTH_TOKEN_URL: &str = "https://github.com/login/oauth/access_token";
pub const GITHUB_API_USER_URL: &str = "https://api.github.com/user";
pub const GITHUB_API_USER_ORGS_URL: &str = "https://api.github.com/user/orgs?per_page=100";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitHubDeviceCode {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub expires_in: u64,
    pub interval: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitHubSession {
    pub access_token: String,
    pub login: String,
    pub name: String,
    pub avatar_url: String,
    pub html_url: String,
    pub orgs: Vec<String>,
}

impl GitHubSession {
    pub fn display_name(&self) -> &str {
        if self.name.trim().is_empty() {
            &self.login
        } else {
            self.name.trim()
        }
    }

    /// Returns all GitHub handles (personal login + public org memberships) owned/maintained by this user.
    pub fn all_handles(&self) -> Vec<String> {
        let mut out = vec![self.login.clone()];
        for org in &self.orgs {
            if !out.iter().any(|h| h.eq_ignore_ascii_case(org)) {
                out.push(org.clone());
            }
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitHubRepoItem {
    pub full_name: String,
    pub name: String,
    pub owner: String,
    pub html_url: String,
    pub description: String,
    pub language: String,
    pub stargazers_count: u64,
    pub fork: bool,
}

impl GitHubRepoItem {
    pub fn is_rust(&self) -> bool {
        self.language.eq_ignore_ascii_case("rust")
    }

    /// Turns `ferro-term` or `my_rust_app` into `FerroTerm` / `MyRustApp`.
    pub fn suggested_app_name(&self) -> String {
        let mut out = String::new();
        for part in self.name.split(['-', '_', '.', ' ']) {
            if part.is_empty() {
                continue;
            }
            let mut chars = part.chars();
            if let Some(first) = chars.next() {
                out.extend(first.to_uppercase());
                out.push_str(chars.as_str());
            }
        }
        if out.is_empty() {
            self.name.clone()
        } else {
            out
        }
    }

    /// Generates a clean reverse-DNS Bundle ID suggestion such as `dev.alice.ferroterm`.
    pub fn suggested_bundle_id(&self) -> String {
        let clean = |s: &str| -> String {
            s.to_ascii_lowercase()
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .collect()
        };
        let owner = clean(&self.owner);
        let repo = clean(&self.name);
        format!(
            "dev.{}.{}",
            if owner.is_empty() { "example" } else { &owner },
            if repo.is_empty() { "app" } else { &repo }
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitHubReleaseProbe {
    pub version: String,
    pub asset_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DevicePollOutcome {
    Pending,
    SlowDown(u64),
    Authorized(String),
    Expired,
    Denied,
    Error(String),
}

// ---------------------------------------------------------------------------
// Native NSURLSession HTTP helper (GET & POST with custom headers)
// ---------------------------------------------------------------------------

fn http_request_blocking(
    method: &str,
    url_str: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
    timeout_secs: f64,
) -> Result<(isize, Vec<u8>), String> {
    let ns_url_str = NSString::from_str(url_str);
    let url = NSURL::URLWithString(&ns_url_str).ok_or_else(|| format!("无效的 URL：{url_str}"))?;

    let req = NSMutableURLRequest::requestWithURL_cachePolicy_timeoutInterval(
        &url,
        NSURLRequestCachePolicy::ReloadIgnoringLocalCacheData,
        timeout_secs,
    );
    req.setHTTPMethod(&NSString::from_str(method));
    req.setValue_forHTTPHeaderField(
        Some(&NSString::from_str(concat!(
            "MistHub/",
            env!("CARGO_PKG_VERSION"),
            " (+https://qulangya.com)"
        ))),
        &NSString::from_str("User-Agent"),
    );
    for (k, v) in headers {
        req.setValue_forHTTPHeaderField(Some(&NSString::from_str(v)), &NSString::from_str(k));
    }
    if let Some(bytes) = body {
        let data = NSData::with_bytes(bytes);
        req.setHTTPBody(Some(&data));
    }

    let cfg = NSURLSessionConfiguration::ephemeralSessionConfiguration();
    let session = NSURLSession::sessionWithConfiguration(&cfg);

    let (tx, rx) = std::sync::mpsc::channel::<Result<(isize, Vec<u8>), String>>();
    let tx_mutex = Mutex::new(Some(tx));
    let session_ref = session.clone();

    let block = RcBlock::new(
        move |data: *mut NSData, response: *mut NSURLResponse, error: *mut NSError| {
            session_ref.finishTasksAndInvalidate();
            let result = if !error.is_null() {
                let err = unsafe { &*error };
                Err(err.localizedDescription().to_string())
            } else {
                let status = if !response.is_null() {
                    let resp = unsafe { &*response };
                    resp.downcast_ref::<NSHTTPURLResponse>()
                        .map(|h| h.statusCode())
                        .unwrap_or(200)
                } else {
                    200
                };
                let bytes = if data.is_null() {
                    Vec::new()
                } else {
                    unsafe { &*data }.to_vec()
                };
                Ok((status, bytes))
            };
            if let Some(sender) = tx_mutex
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                let _ = sender.send(result);
            }
        },
    );

    let task = unsafe { session.dataTaskWithRequest_completionHandler(&req, &block) };
    task.resume();

    rx.recv().map_err(|_| "网络请求已中断".to_string())?
}

// ---------------------------------------------------------------------------
// GitHub OAuth Device Flow & REST API
// ---------------------------------------------------------------------------

pub fn request_device_code() -> Result<GitHubDeviceCode, String> {
    let body = format!(
        "client_id={}&scope={}",
        url_encode(GITHUB_OAUTH_CLIENT_ID),
        url_encode("read:user")
    );
    let (status, bytes) = http_request_blocking(
        "POST",
        GITHUB_DEVICE_CODE_URL,
        &[
            ("Accept", "application/json"),
            ("Content-Type", "application/x-www-form-urlencoded"),
        ],
        Some(body.as_bytes()),
        15.0,
    )?;
    if status != 200 {
        return Err(format!("GitHub 授权初始化失败（HTTP {status}）"));
    }
    parse_device_code_json(&bytes)
}

pub fn poll_device_token(device_code: &str) -> DevicePollOutcome {
    let body = format!(
        "client_id={}&device_code={}&grant_type={}",
        url_encode(GITHUB_OAUTH_CLIENT_ID),
        url_encode(device_code),
        url_encode("urn:ietf:params:oauth:grant-type:device_code")
    );
    match http_request_blocking(
        "POST",
        GITHUB_OAUTH_TOKEN_URL,
        &[
            ("Accept", "application/json"),
            ("Content-Type", "application/x-www-form-urlencoded"),
        ],
        Some(body.as_bytes()),
        15.0,
    ) {
        Ok((200, bytes)) => parse_token_poll_json(&bytes),
        Ok((status, _)) => DevicePollOutcome::Error(format!("GitHub 授权轮询异常（HTTP {status}）")),
        Err(e) => DevicePollOutcome::Error(e),
    }
}

pub fn fetch_authenticated_session(access_token: &str) -> Result<GitHubSession, String> {
    let auth = format!("Bearer {access_token}");
    let (status, bytes) = http_request_blocking(
        "GET",
        GITHUB_API_USER_URL,
        &[
            ("Accept", "application/vnd.github+json"),
            ("Authorization", &auth),
            ("Cache-Control", "no-cache"),
            ("Pragma", "no-cache"),
            ("X-GitHub-Api-Version", "2022-11-28"),
        ],
        None,
        15.0,
    )?;
    if status == 401 {
        return Err("UNAUTHORIZED".to_string());
    }
    if status != 200 {
        return Err(format!("获取 GitHub 用户信息失败（HTTP {status}）"));
    }

    let v: Value =
        serde_json::from_slice(&bytes).map_err(|e| format!("解析 GitHub 用户资料失败：{e}"))?;
    let login = v
        .get("login")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "GitHub 响应缺少 login 字段".to_string())?
        .to_string();
    let name = v
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let avatar_url = v
        .get("avatar_url")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let html_url = v
        .get("html_url")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();

    // Best-effort fetch of public organization memberships so org maintainers (e.g. MistRipple)
    // automatically see and manage their org's listed apps as well.
    let mut orgs = Vec::new();
    if let Ok((200, org_bytes)) = http_request_blocking(
        "GET",
        GITHUB_API_USER_ORGS_URL,
        &[
            ("Accept", "application/vnd.github+json"),
            ("Authorization", &auth),
            ("Cache-Control", "no-cache"),
            ("X-GitHub-Api-Version", "2022-11-28"),
        ],
        None,
        12.0,
    ) && let Ok(Value::Array(arr)) = serde_json::from_slice::<Value>(&org_bytes)
    {
        for item in arr {
            if let Some(org_login) = item
                .get("login")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                orgs.push(org_login.to_string());
            }
        }
    }

    Ok(GitHubSession {
        access_token: access_token.to_string(),
        login,
        name,
        avatar_url,
        html_url,
        orgs,
    })
}

pub fn fetch_user_public_repos(session: &GitHubSession) -> Result<Vec<GitHubRepoItem>, String> {
    let auth = format!("Bearer {}", session.access_token);
    let headers = [
        ("Accept", "application/vnd.github+json"),
        ("Authorization", auth.as_str()),
        ("X-GitHub-Api-Version", "2022-11-28"),
    ];

    let mut repos = Vec::new();
    let mut seen_full_names = std::collections::HashSet::new();

    // 1. Fetch personal public repos
    let user_url = format!(
        "https://api.github.com/users/{}/repos?type=owner&sort=updated&per_page=100",
        url_encode(&session.login)
    );
    if let Ok((200, bytes)) = http_request_blocking("GET", &user_url, &headers, None, 15.0)
        && let Ok(list) = parse_repos_json(&bytes)
    {
        for r in list {
            if seen_full_names.insert(r.full_name.to_ascii_lowercase()) {
                repos.push(r);
            }
        }
    }

    // 2. Also fetch public repos from the user's organizations (up to first 4 orgs)
    for org in session.orgs.iter().take(4) {
        let org_url = format!(
            "https://api.github.com/orgs/{}/repos?type=public&sort=updated&per_page=50",
            url_encode(org)
        );
        if let Ok((200, bytes)) = http_request_blocking("GET", &org_url, &headers, None, 12.0)
            && let Ok(list) = parse_repos_json(&bytes)
        {
            for r in list {
                if seen_full_names.insert(r.full_name.to_ascii_lowercase()) {
                    repos.push(r);
                }
            }
        }
    }

    sort_repos_for_rust_store(&mut repos);
    Ok(repos)
}

pub fn fetch_latest_release_probe(
    access_token: &str,
    owner_repo: &str,
) -> Option<GitHubReleaseProbe> {
    let auth = format!("Bearer {access_token}");
    let url = format!("https://api.github.com/repos/{owner_repo}/releases/latest");
    let (status, bytes) = http_request_blocking(
        "GET",
        &url,
        &[
            ("Accept", "application/vnd.github+json"),
            ("Authorization", &auth),
            ("X-GitHub-Api-Version", "2022-11-28"),
        ],
        None,
        12.0,
    )
    .ok()?;
    if status != 200 {
        return None;
    }
    let v: Value = serde_json::from_slice(&bytes).ok()?;
    let tag = v.get("tag_name").and_then(Value::as_str)?.trim();
    let version = tag.trim_start_matches(['v', 'V']).to_string();
    if version.is_empty() {
        return None;
    }

    let mut best_asset: Option<(i32, String)> = None;
    if let Some(assets) = v.get("assets").and_then(Value::as_array) {
        for a in assets {
            let Some(name) = a.get("name").and_then(Value::as_str) else {
                continue;
            };
            let Some(dl) = a.get("browser_download_url").and_then(Value::as_str) else {
                continue;
            };
            if detect_archive_format(dl).is_none() {
                continue;
            }
            let lower = name.to_ascii_lowercase();
            let mut score = 0;
            if lower.contains("arm64") || lower.contains("aarch64") || lower.contains("universal") {
                score += 10;
            }
            if lower.ends_with(".dmg") {
                score += 4;
            } else if lower.ends_with(".zip") {
                score += 2;
            }
            if best_asset.as_ref().is_none_or(|b| score > b.0) {
                best_asset = Some((score, name.to_string()));
            }
        }
    }

    Some(GitHubReleaseProbe {
        version,
        asset_name: best_asset.map(|b| b.1),
    })
}

// ---------------------------------------------------------------------------
// Avatar & Session Persistence (0600 local session, zero passwords)
// ---------------------------------------------------------------------------

pub fn avatar_cache_path(login: &str) -> Option<PathBuf> {
    let home = std::env::var("HOME").ok()?;
    let safe: String = login
        .trim()
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if safe.is_empty() {
        return None;
    }
    Some(
        PathBuf::from(home)
            .join("Library/Caches/dev.misthub.app/avatars")
            .join(format!("{safe}.img")),
    )
}

pub fn fetch_avatar_to_cache(avatar_url: &str, login: &str) -> Option<PathBuf> {
    if !avatar_url.starts_with("https://") {
        return None;
    }
    let path = avatar_cache_path(login)?;
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let sized_url = if avatar_url.contains('?') {
        format!("{avatar_url}&s=128&_ts={ts}")
    } else {
        format!("{avatar_url}?s=128&_ts={ts}")
    };
    let bytes = fetch_url_bytes_blocking(&sized_url, 12.0).ok()?;
    if bytes.is_empty() || bytes.len() > 2 * 1024 * 1024 {
        return None;
    }
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, &bytes).ok()?;
    fs::rename(&tmp, &path).ok()?;
    Some(path)
}

fn session_file_path() -> Option<PathBuf> {
    let home = std::env::var("HOME").ok()?;
    Some(PathBuf::from(home).join("Library/Application Support/MistHub/github_session.json"))
}

pub fn load_github_session() -> Option<GitHubSession> {
    let path = session_file_path()?;
    let raw = fs::read(&path).ok()?;
    let v: Value = serde_json::from_slice(&raw).ok()?;
    let access_token = v
        .get("accessToken")
        .and_then(Value::as_str)?
        .trim()
        .to_string();
    let login = v.get("login").and_then(Value::as_str)?.trim().to_string();
    if access_token.is_empty() || login.is_empty() {
        return None;
    }
    let name = v
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let avatar_url = v
        .get("avatarUrl")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let html_url = v
        .get("htmlUrl")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let orgs = v
        .get("orgs")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    Some(GitHubSession {
        access_token,
        login,
        name,
        avatar_url,
        html_url,
        orgs,
    })
}

pub fn save_github_session(session: &GitHubSession) -> Result<(), String> {
    let path = session_file_path().ok_or_else(|| "无法定位应用配置目录".to_string())?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建配置目录失败：{e}"))?;
    }
    let payload = json!({
        "accessToken": session.access_token,
        "login": session.login,
        "name": session.name,
        "avatarUrl": session.avatar_url,
        "htmlUrl": session.html_url,
        "orgs": session.orgs,
    });
    let serialized = serde_json::to_vec_pretty(&payload).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, &serialized).map_err(|e| format!("保存登录状态失败：{e}"))?;
    let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    fs::rename(&tmp, &path).map_err(|e| format!("替换登录状态失败：{e}"))?;
    let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
    Ok(())
}

pub fn clear_github_session() {
    if let Some(path) = session_file_path() {
        let _ = fs::remove_file(path);
    }
}

// ---------------------------------------------------------------------------
// Pure JSON Parsers (Unit-Tested)
// ---------------------------------------------------------------------------

pub fn parse_device_code_json(bytes: &[u8]) -> Result<GitHubDeviceCode, String> {
    let v: Value = serde_json::from_slice(bytes).map_err(|e| format!("解析授权响应失败：{e}"))?;
    if let Some(err) = v.get("error").and_then(Value::as_str) {
        let desc = v
            .get("error_description")
            .and_then(Value::as_str)
            .unwrap_or(err);
        return Err(format!("GitHub 授权请求被拒绝：{desc}"));
    }
    let device_code = v
        .get("device_code")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "响应缺少 device_code".to_string())?
        .to_string();
    let user_code = v
        .get("user_code")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "响应缺少 user_code".to_string())?
        .to_string();
    let verification_uri = v
        .get("verification_uri")
        .and_then(Value::as_str)
        .filter(|s| s.starts_with("https://"))
        .unwrap_or("https://github.com/login/device")
        .to_string();
    let expires_in = v.get("expires_in").and_then(Value::as_u64).unwrap_or(900);
    let interval = v.get("interval").and_then(Value::as_u64).unwrap_or(5).max(5);
    Ok(GitHubDeviceCode {
        device_code,
        user_code,
        verification_uri,
        expires_in,
        interval,
    })
}

pub fn parse_token_poll_json(bytes: &[u8]) -> DevicePollOutcome {
    let Ok(v) = serde_json::from_slice::<Value>(bytes) else {
        return DevicePollOutcome::Error("无法解析 GitHub 令牌响应".to_string());
    };
    if let Some(token) = v
        .get("access_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return DevicePollOutcome::Authorized(token.to_string());
    }
    match v.get("error").and_then(Value::as_str).unwrap_or("") {
        "authorization_pending" => DevicePollOutcome::Pending,
        "slow_down" => {
            let next_interval = v.get("interval").and_then(Value::as_u64).unwrap_or(10);
            DevicePollOutcome::SlowDown(next_interval)
        }
        "expired_token" => DevicePollOutcome::Expired,
        "access_denied" => DevicePollOutcome::Denied,
        other => {
            let desc = v
                .get("error_description")
                .and_then(Value::as_str)
                .unwrap_or(other);
            DevicePollOutcome::Error(format!("GitHub 授权失败：{desc}"))
        }
    }
}

pub fn parse_repos_json(bytes: &[u8]) -> Result<Vec<GitHubRepoItem>, String> {
    let arr = serde_json::from_slice::<Value>(bytes)
        .map_err(|e| format!("解析仓库列表失败：{e}"))?
        .as_array()
        .cloned()
        .ok_or_else(|| "仓库响应不是数组".to_string())?;

    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(full_name) = obj.get("full_name").and_then(Value::as_str) else {
            continue;
        };
        let Some(name) = obj.get("name").and_then(Value::as_str) else {
            continue;
        };
        let Some(html_url) = obj.get("html_url").and_then(Value::as_str) else {
            continue;
        };
        let owner = obj
            .get("owner")
            .and_then(|o| o.get("login"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let archived = obj.get("archived").and_then(Value::as_bool).unwrap_or(false);
        let fork = obj.get("fork").and_then(Value::as_bool).unwrap_or(false);
        if archived {
            continue;
        }
        out.push(GitHubRepoItem {
            full_name: full_name.to_string(),
            name: name.to_string(),
            owner,
            html_url: html_url.to_string(),
            description: obj
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string(),
            language: obj
                .get("language")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string(),
            stargazers_count: obj
                .get("stargazers_count")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            fork,
        });
    }
    sort_repos_for_rust_store(&mut out);
    Ok(out)
}

fn sort_repos_for_rust_store(repos: &mut [GitHubRepoItem]) {
    repos.sort_by(|a, b| {
        let rank = |r: &GitHubRepoItem| -> (u8, u8, std::cmp::Reverse<u64>) {
            (
                u8::from(r.fork),
                u8::from(!r.is_rust()),
                std::cmp::Reverse(r.stargazers_count),
            )
        };
        rank(a).cmp(&rank(b)).then_with(|| a.name.cmp(&b.name))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_device_code_and_poll_outcomes() {
        let dc_json = br#"{"device_code":"abc","user_code":"WDJB-MJHT","verification_uri":"https://github.com/login/device","expires_in":900,"interval":5}"#;
        let dc = parse_device_code_json(dc_json).unwrap();
        assert_eq!(dc.user_code, "WDJB-MJHT");
        assert_eq!(dc.interval, 5);

        assert_eq!(
            parse_token_poll_json(br#"{"error":"authorization_pending"}"#),
            DevicePollOutcome::Pending
        );
        assert_eq!(
            parse_token_poll_json(br#"{"error":"slow_down","interval":12}"#),
            DevicePollOutcome::SlowDown(12)
        );
        assert_eq!(
            parse_token_poll_json(br#"{"error":"access_denied"}"#),
            DevicePollOutcome::Denied
        );
        assert_eq!(
            parse_token_poll_json(br#"{"access_token":"gho_test123","token_type":"bearer"}"#),
            DevicePollOutcome::Authorized("gho_test123".to_string())
        );
    }

    #[test]
    fn test_parse_repos_prioritizes_rust_and_derives_defaults() {
        let sample = br#"[
          {"full_name":"alice/web-site","name":"web-site","owner":{"login":"alice"},"html_url":"https://github.com/alice/web-site","description":"Blog","language":"TypeScript","stargazers_count":50,"archived":false,"fork":false},
          {"full_name":"alice/ferro-term","name":"ferro-term","owner":{"login":"alice"},"html_url":"https://github.com/alice/ferro-term","description":"GPU Rust Terminal","language":"Rust","stargazers_count":12,"archived":false,"fork":false},
          {"full_name":"alice/old-fork","name":"old-fork","owner":{"login":"alice"},"html_url":"https://github.com/alice/old-fork","description":"Fork","language":"Rust","stargazers_count":99,"archived":false,"fork":true}
        ]"#;
        let repos = parse_repos_json(sample).unwrap();
        assert_eq!(repos.len(), 3);
        assert_eq!(repos[0].name, "ferro-term");
        assert!(repos[0].is_rust());
        assert_eq!(repos[0].suggested_app_name(), "FerroTerm");
        assert_eq!(repos[0].suggested_bundle_id(), "dev.alice.ferroterm");
        assert_eq!(repos[2].name, "old-fork");
    }
}
