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

use misthub::core::catalog::{SubmissionDraft, url_encode};
use misthub::core::updater::detect_archive_format;

use crate::platform::installer::fetch_url_bytes_blocking;

/// Public GitHub OAuth App Client ID for MistHub (Device Flow enabled, no secret required).
pub const GITHUB_OAUTH_CLIENT_ID: &str = "Ov23liWaOTAIfe1L01XX";
pub const GITHUB_OAUTH_SCOPE: &str = "read:user public_repo";
pub const GITHUB_DEVICE_CODE_URL: &str = "https://github.com/login/device/code";
pub const GITHUB_OAUTH_TOKEN_URL: &str = "https://github.com/login/oauth/access_token";
pub const GITHUB_API_USER_URL: &str = "https://api.github.com/user";
pub const GITHUB_API_USER_ORGS_URL: &str = "https://api.github.com/user/orgs?per_page=100";
pub const REGISTRY_OWNER_REPO: &str = "MistRipple/misthub-registry";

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
    pub scopes: Vec<String>,
}

impl GitHubSession {
    pub fn display_name(&self) -> &str {
        if self.name.trim().is_empty() {
            &self.login
        } else {
            self.name.trim()
        }
    }

    /// Returns true if the OAuth token has write access to public repositories (required for
    /// direct in-app Issue creation and automated PR submission).
    pub fn has_submit_scope(&self) -> bool {
        self.scopes
            .iter()
            .any(|s| s.eq_ignore_ascii_case("public_repo") || s.eq_ignore_ascii_case("repo"))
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
pub struct DirectSubmissionResult {
    pub number: u64,
    pub html_url: String,
    pub is_pr: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirectSubmitError {
    MissingScope,
    Unauthorized,
    Api(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitHubRepoItem {
    pub full_name: String,
    pub name: String,
    pub owner: String,
    pub html_url: String,
    pub description: String,
    pub language: String,
    pub default_branch: String,
    pub stargazers_count: u64,
    pub fork: bool,
}

impl GitHubRepoItem {
    pub fn is_rust(&self) -> bool {
        self.language.eq_ignore_ascii_case("rust")
    }

    /// Strips Scheme-A distribution repo suffixes like `-releases`, `_releases`, `-release`, `-dist`
    /// so selecting `MistRipple/reko-releases` derives `Reko` / `dev.mistripple.reko`.
    fn canonical_repo_name(&self) -> &str {
        let lower = self.name.to_ascii_lowercase();
        for suffix in [
            "-releases",
            "_releases",
            "-release",
            "_release",
            "-dist",
            "_dist",
        ] {
            if lower.ends_with(suffix) && self.name.len() > suffix.len() {
                return &self.name[..self.name.len() - suffix.len()];
            }
        }
        &self.name
    }

    /// Turns `ferro-term` or `reko-releases` into `FerroTerm` / `Reko`.
    pub fn suggested_app_name(&self) -> String {
        let base = self.canonical_repo_name();
        let mut out = String::new();
        for part in base.split(['-', '_', '.', ' ']) {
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
        let repo = clean(self.canonical_repo_name());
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
    let (status, bytes, _) =
        http_request_with_scopes_blocking(method, url_str, headers, body, timeout_secs)?;
    Ok((status, bytes))
}

fn http_request_with_scopes_blocking(
    method: &str,
    url_str: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
    timeout_secs: f64,
) -> Result<(isize, Vec<u8>, Vec<String>), String> {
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

    let (tx, rx) = std::sync::mpsc::channel::<Result<(isize, Vec<u8>, Vec<String>), String>>();
    let tx_mutex = Mutex::new(Some(tx));
    let session_ref = session.clone();

    let block = RcBlock::new(
        move |data: *mut NSData, response: *mut NSURLResponse, error: *mut NSError| {
            session_ref.finishTasksAndInvalidate();
            let result = if !error.is_null() {
                let err = unsafe { &*error };
                Err(err.localizedDescription().to_string())
            } else {
                let (status, scopes) = if !response.is_null() {
                    let resp = unsafe { &*response };
                    if let Some(h) = resp.downcast_ref::<NSHTTPURLResponse>() {
                        let scope_hdr = h
                            .valueForHTTPHeaderField(&NSString::from_str("X-OAuth-Scopes"))
                            .map(|s| parse_scopes_header(&s.to_string()))
                            .unwrap_or_default();
                        (h.statusCode(), scope_hdr)
                    } else {
                        (200, Vec::new())
                    }
                } else {
                    (200, Vec::new())
                };
                let bytes = if data.is_null() {
                    Vec::new()
                } else {
                    unsafe { &*data }.to_vec()
                };
                Ok((status, bytes, scopes))
            };
            if let Some(sender) = tx_mutex.lock().unwrap_or_else(|e| e.into_inner()).take() {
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
        url_encode(GITHUB_OAUTH_SCOPE)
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
        Ok((status, _)) => {
            DevicePollOutcome::Error(format!("GitHub 授权轮询异常（HTTP {status}）"))
        }
        Err(e) => DevicePollOutcome::Error(e),
    }
}

pub fn fetch_authenticated_session(access_token: &str) -> Result<GitHubSession, String> {
    let auth = format!("Bearer {access_token}");
    let (status, bytes, scopes) = http_request_with_scopes_blocking(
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
        scopes,
    })
}

fn extract_github_error_message(bytes: &[u8], status: isize) -> String {
    if let Ok(v) = serde_json::from_slice::<Value>(bytes)
        && let Some(msg) = v.get("message").and_then(Value::as_str)
    {
        if let Some(first_err) = v
            .get("errors")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(|e| {
                e.get("message")
                    .and_then(Value::as_str)
                    .or_else(|| e.get("code").and_then(Value::as_str))
            })
        {
            return format!("{msg}: {first_err} (HTTP {status})");
        }
        return format!("{msg} (HTTP {status})");
    }
    format!("GitHub API 请求失败（HTTP {status}）")
}

fn has_public_repo_in_scopes(scopes: &[String]) -> bool {
    scopes
        .iter()
        .any(|s| s.eq_ignore_ascii_case("public_repo") || s.eq_ignore_ascii_case("repo"))
}

fn map_write_error(status: isize, bytes: &[u8], scopes: &[String]) -> DirectSubmitError {
    if status == 401 {
        return DirectSubmitError::Unauthorized;
    }
    if (status == 403 || status == 404) && !has_public_repo_in_scopes(scopes) {
        return DirectSubmitError::MissingScope;
    }
    DirectSubmitError::Api(extract_github_error_message(bytes, status))
}

/// Directly submits a new app listing Issue to `MistRipple/misthub-registry` via GitHub REST API.
pub fn submit_registry_issue_direct(
    access_token: &str,
    draft: &SubmissionDraft,
) -> Result<DirectSubmissionResult, DirectSubmitError> {
    let auth = format!("Bearer {access_token}");
    let url = format!("https://api.github.com/repos/{REGISTRY_OWNER_REPO}/issues");
    let payload = json!({
        "title": draft.build_github_issue_title(),
        "body": draft.build_github_issue_body(),
        "labels": ["app-submission"],
    });
    let body = serde_json::to_vec(&payload).map_err(|e| DirectSubmitError::Api(e.to_string()))?;
    let (status, bytes, scopes) = http_request_with_scopes_blocking(
        "POST",
        &url,
        &[
            ("Accept", "application/vnd.github+json"),
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
            ("X-GitHub-Api-Version", "2022-11-28"),
        ],
        Some(&body),
        20.0,
    )
    .map_err(DirectSubmitError::Api)?;

    if status != 201 {
        return Err(map_write_error(status, &bytes, &scopes));
    }

    let v: Value = serde_json::from_slice(&bytes)
        .map_err(|e| DirectSubmitError::Api(format!("解析 GitHub 响应失败：{e}")))?;
    let number = v.get("number").and_then(Value::as_u64).unwrap_or(0);
    let html_url = v
        .get("html_url")
        .and_then(Value::as_str)
        .unwrap_or("https://github.com/MistRipple/misthub-registry/issues")
        .to_string();
    Ok(DirectSubmissionResult {
        number,
        html_url,
        is_pr: false,
    })
}

/// Directly creates a Pull Request adding `apps/<id>.json` to `MistRipple/misthub-registry` via
/// GitHub REST API (uses a direct branch for maintainers, or automatically forks + branches for
/// community developers — zero browser clicks, zero external relay).
pub fn submit_registry_pr_direct(
    access_token: &str,
    login: &str,
    draft: &SubmissionDraft,
) -> Result<DirectSubmissionResult, DirectSubmitError> {
    let auth = format!("Bearer {access_token}");
    let json_headers = [
        ("Accept", "application/vnd.github+json"),
        ("Authorization", auth.as_str()),
        ("Content-Type", "application/json"),
        ("X-GitHub-Api-Version", "2022-11-28"),
    ];
    let get_headers = [
        ("Accept", "application/vnd.github+json"),
        ("Authorization", auth.as_str()),
        ("X-GitHub-Api-Version", "2022-11-28"),
    ];

    // 1. Inspect upstream registry default branch and push permission
    let repo_url = format!("https://api.github.com/repos/{REGISTRY_OWNER_REPO}");
    let (status, bytes, scopes) =
        http_request_with_scopes_blocking("GET", &repo_url, &get_headers, None, 15.0)
            .map_err(DirectSubmitError::Api)?;
    if status != 200 {
        return Err(map_write_error(status, &bytes, &scopes));
    }
    if !has_public_repo_in_scopes(&scopes) {
        return Err(DirectSubmitError::MissingScope);
    }
    let repo_val: Value = serde_json::from_slice(&bytes)
        .map_err(|e| DirectSubmitError::Api(format!("解析注册表信息失败：{e}")))?;
    let base_branch = repo_val
        .get("default_branch")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("main")
        .to_string();
    let can_push_upstream = repo_val
        .pointer("/permissions/push")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    // 2. Choose target repo: upstream directly if maintainer, otherwise auto-fork
    let (target_repo, head_prefix, target_branch) = if can_push_upstream {
        (REGISTRY_OWNER_REPO.to_string(), None, base_branch.clone())
    } else {
        let fork_url = format!("https://api.github.com/repos/{REGISTRY_OWNER_REPO}/forks");
        let fork_body = serde_json::to_vec(&json!({ "default_branch_only": true }))
            .map_err(|e| DirectSubmitError::Api(e.to_string()))?;
        let (f_status, f_bytes, f_scopes) = http_request_with_scopes_blocking(
            "POST",
            &fork_url,
            &json_headers,
            Some(&fork_body),
            20.0,
        )
        .map_err(DirectSubmitError::Api)?;
        if f_status != 202 && f_status != 200 && f_status != 201 {
            return Err(map_write_error(f_status, &f_bytes, &f_scopes));
        }
        let fork_val: Value = serde_json::from_slice(&f_bytes)
            .map_err(|e| DirectSubmitError::Api(format!("解析 Fork 响应失败：{e}")))?;
        let fork_full = fork_val
            .get("full_name")
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("{login}/misthub-registry"));
        let fork_owner = fork_val
            .pointer("/owner/login")
            .and_then(Value::as_str)
            .unwrap_or(login)
            .to_string();
        let fork_default = fork_val
            .get("default_branch")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(&base_branch)
            .to_string();

        // Wait briefly for GitHub's async fork provisioning if newly forked
        let ref_check_url = format!(
            "https://api.github.com/repos/{fork_full}/git/ref/heads/{}",
            url_encode(&fork_default)
        );
        let mut ready = false;
        for _ in 0..12 {
            if let Ok((200, _, _)) =
                http_request_with_scopes_blocking("GET", &ref_check_url, &get_headers, None, 10.0)
            {
                ready = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
        if !ready {
            return Err(DirectSubmitError::Api(
                "GitHub Fork 初始化超时，请稍后重试".to_string(),
            ));
        }

        // Best-effort sync fork with upstream so the PR has zero conflicts
        let merge_url = format!("https://api.github.com/repos/{fork_full}/merge-upstream");
        let merge_body = serde_json::to_vec(&json!({ "branch": fork_default })).unwrap_or_default();
        let _ = http_request_with_scopes_blocking(
            "POST",
            &merge_url,
            &json_headers,
            Some(&merge_body),
            12.0,
        );

        (fork_full, Some(fork_owner), fork_default)
    };

    // 3. Read base commit SHA
    let ref_url = format!(
        "https://api.github.com/repos/{target_repo}/git/ref/heads/{}",
        url_encode(&target_branch)
    );
    let (r_status, r_bytes, r_scopes) =
        http_request_with_scopes_blocking("GET", &ref_url, &get_headers, None, 15.0)
            .map_err(DirectSubmitError::Api)?;
    if r_status != 200 {
        return Err(map_write_error(r_status, &r_bytes, &r_scopes));
    }
    let ref_val: Value = serde_json::from_slice(&r_bytes)
        .map_err(|e| DirectSubmitError::Api(format!("读取基线分支失败：{e}")))?;
    let base_sha = ref_val
        .pointer("/object/sha")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| DirectSubmitError::Api("基线分支缺少 commit SHA".to_string()))?
        .to_string();

    // 4. Create submission branch
    let app_id = draft.normalized_id();
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let branch_name = format!("misthub/submit-{app_id}-{ts}");
    let create_ref_url = format!("https://api.github.com/repos/{target_repo}/git/refs");
    let create_ref_body = serde_json::to_vec(&json!({
        "ref": format!("refs/heads/{branch_name}"),
        "sha": base_sha,
    }))
    .map_err(|e| DirectSubmitError::Api(e.to_string()))?;
    let (b_status, b_bytes, b_scopes) = http_request_with_scopes_blocking(
        "POST",
        &create_ref_url,
        &json_headers,
        Some(&create_ref_body),
        15.0,
    )
    .map_err(DirectSubmitError::Api)?;
    if b_status != 201 {
        return Err(map_write_error(b_status, &b_bytes, &b_scopes));
    }

    // 5. Commit apps/<id>.json onto the new branch
    let file_path = format!("apps/{app_id}.json");
    let content_url = format!("https://api.github.com/repos/{target_repo}/contents/{file_path}");
    let existing_sha = {
        let check_url = format!("{content_url}?ref={}", url_encode(&branch_name));
        http_request_with_scopes_blocking("GET", &check_url, &get_headers, None, 10.0)
            .ok()
            .filter(|(s, _, _)| *s == 200)
            .and_then(|(_, b, _)| serde_json::from_slice::<Value>(&b).ok())
            .and_then(|v| {
                v.get("sha")
                    .and_then(Value::as_str)
                    .map(ToString::to_string)
            })
    };
    let manifest_text = format!("{}\n", draft.to_manifest_json());
    let mut put_obj = json!({
        "message": draft.build_github_pr_title(),
        "content": base64_encode(manifest_text.as_bytes()),
        "branch": branch_name,
    });
    if let Some(sha) = existing_sha
        && let Some(map) = put_obj.as_object_mut()
    {
        map.insert("sha".to_string(), Value::String(sha));
    }
    let put_body =
        serde_json::to_vec(&put_obj).map_err(|e| DirectSubmitError::Api(e.to_string()))?;
    let (p_status, p_bytes, p_scopes) = http_request_with_scopes_blocking(
        "PUT",
        &content_url,
        &json_headers,
        Some(&put_body),
        20.0,
    )
    .map_err(DirectSubmitError::Api)?;
    if p_status != 200 && p_status != 201 {
        return Err(map_write_error(p_status, &p_bytes, &p_scopes));
    }

    // 6. Open Pull Request against MistRipple/misthub-registry
    let head = match head_prefix {
        Some(owner) => format!("{owner}:{branch_name}"),
        None => branch_name,
    };
    let pulls_url = format!("https://api.github.com/repos/{REGISTRY_OWNER_REPO}/pulls");
    let pr_body = serde_json::to_vec(&json!({
        "title": draft.build_github_pr_title(),
        "head": head,
        "base": base_branch,
        "body": draft.build_github_pr_body(),
    }))
    .map_err(|e| DirectSubmitError::Api(e.to_string()))?;
    let (pr_status, pr_bytes, pr_scopes) =
        http_request_with_scopes_blocking("POST", &pulls_url, &json_headers, Some(&pr_body), 20.0)
            .map_err(DirectSubmitError::Api)?;
    if pr_status != 201 {
        return Err(map_write_error(pr_status, &pr_bytes, &pr_scopes));
    }

    let pr_val: Value = serde_json::from_slice(&pr_bytes)
        .map_err(|e| DirectSubmitError::Api(format!("解析 PR 响应失败：{e}")))?;
    let number = pr_val.get("number").and_then(Value::as_u64).unwrap_or(0);
    let html_url = pr_val
        .get("html_url")
        .and_then(Value::as_str)
        .unwrap_or("https://github.com/MistRipple/misthub-registry/pulls")
        .to_string();
    Ok(DirectSubmissionResult {
        number,
        html_url,
        is_pr: true,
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

pub fn probe_repo_icon_url(
    access_token: &str,
    owner_repo: &str,
    default_branch: &str,
) -> Option<String> {
    let branch = if default_branch.trim().is_empty() {
        "main"
    } else {
        default_branch.trim()
    };
    let auth = format!("Bearer {access_token}");
    let url = format!(
        "https://api.github.com/repos/{owner_repo}/git/trees/{}?recursive=1",
        url_encode(branch)
    );
    let (status, bytes) = http_request_blocking(
        "GET",
        &url,
        &[
            ("Accept", "application/vnd.github+json"),
            ("Authorization", &auth),
            ("X-GitHub-Api-Version", "2022-11-28"),
        ],
        None,
        10.0,
    )
    .ok()?;
    if status != 200 {
        return None;
    }
    let v: Value = serde_json::from_slice(&bytes).ok()?;
    let tree = v.get("tree")?.as_array()?;
    let mut blobs = std::collections::HashMap::new();
    for entry in tree {
        if entry.get("type").and_then(Value::as_str) == Some("blob")
            && let Some(p) = entry.get("path").and_then(Value::as_str)
        {
            blobs.insert(p.to_ascii_lowercase(), p.to_string());
        }
    }
    for cand in [
        "icon.png",
        "assets/icon.png",
        "assets/appicon.png",
        "assets/app-icon.png",
        "assets/app_icon.png",
        "resources/icon.png",
        "docs/icon.png",
        "images/icon.png",
        ".github/icon.png",
        "assets/icon_source.png",
        "assets/icon_source.jpg",
    ] {
        if let Some(real_path) = blobs.get(cand) {
            return Some(format!(
                "https://raw.githubusercontent.com/{owner_repo}/{branch}/{real_path}"
            ));
        }
    }
    None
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
            if lower.contains("universal") {
                score += 20;
            } else if lower.contains(mistkit::bundle::macho::HOST)
                || (mistkit::bundle::macho::HOST == "arm64" && lower.contains("aarch64"))
            {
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
    let bytes = fetch_url_bytes_blocking(&sized_url, 12.0, 2 * 1024 * 1024).ok()?;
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
    let scopes = v
        .get("scopes")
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
        scopes,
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
        "scopes": session.scopes,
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

pub fn parse_scopes_header(raw: &str) -> Vec<String> {
    raw.split([',', ' '])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect()
}

pub fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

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
    let interval = v
        .get("interval")
        .and_then(Value::as_u64)
        .unwrap_or(5)
        .max(5);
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
        let archived = obj
            .get("archived")
            .and_then(Value::as_bool)
            .unwrap_or(false);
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
            default_branch: obj
                .get("default_branch")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("main")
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

        let rel_repo = GitHubRepoItem {
            full_name: "MistRipple/reko-releases".to_string(),
            name: "reko-releases".to_string(),
            owner: "MistRipple".to_string(),
            html_url: "https://github.com/MistRipple/reko-releases".to_string(),
            description: String::new(),
            language: "Rust".to_string(),
            default_branch: "main".to_string(),
            stargazers_count: 10,
            fork: false,
        };
        assert_eq!(rel_repo.suggested_app_name(), "Reko");
        assert_eq!(rel_repo.suggested_bundle_id(), "dev.mistripple.reko");
    }

    #[test]
    fn test_scopes_parsing_and_base64_encode() {
        assert_eq!(
            parse_scopes_header("public_repo, read:user"),
            vec!["public_repo".to_string(), "read:user".to_string()]
        );
        let session_ro = GitHubSession {
            access_token: "t".into(),
            login: "u".into(),
            name: String::new(),
            avatar_url: String::new(),
            html_url: String::new(),
            orgs: vec![],
            scopes: vec!["read:user".into()],
        };
        assert!(!session_ro.has_submit_scope());
        let session_rw = GitHubSession {
            scopes: vec!["read:user".into(), "public_repo".into()],
            ..session_ro
        };
        assert!(session_rw.has_submit_scope());

        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }

    /// Manual live smoke test (run with `--ignored --nocapture` and `MISTHUB_LIVE_TEST_TOKEN`):
    /// exercises the exact production `submit_registry_issue_direct` and `submit_registry_pr_direct`
    /// code paths against `MistRipple/misthub-registry`.
    #[test]
    #[ignore]
    fn test_live_direct_issue_and_pr_submission() {
        let token = std::env::var("MISTHUB_LIVE_TEST_TOKEN")
            .expect("set MISTHUB_LIVE_TEST_TOKEN to run live submission smoke test");
        let session = fetch_authenticated_session(&token).expect("fetch_authenticated_session");
        assert!(
            session.has_submit_scope(),
            "token must have public_repo/repo scope, got {:?}",
            session.scopes
        );

        let draft = SubmissionDraft {
            mode: misthub::core::catalog::SubmissionMode::GithubReleases,
            id: "misthub-smoke-test".to_string(),
            name: "MistHub Smoke Test".to_string(),
            author: session.display_name().to_string(),
            github_handle: session.login.clone(),
            category: misthub::core::catalog::AppCategory::Developer,
            bundle_id: "dev.mistripple.smoketest".to_string(),
            app_bundle_name: "MistHubSmokeTest.app".to_string(),
            icon_url: String::new(),
            rust_stack: "Rust · objc2 · AppKit".to_string(),
            repo_url: "https://github.com/MistRipple/misthub-smoke-test".to_string(),
            asset_regex: misthub::core::catalog::DEFAULT_GITHUB_ASSET_REGEX.to_string(),
            download_url: String::new(),
            sha256: String::new(),
            tagline: "Temporary smoke test for MistHub in-app direct Issue & PR submission"
                .to_string(),
        };

        let issue_res =
            submit_registry_issue_direct(&token, &draft).expect("submit_registry_issue_direct");
        assert!(!issue_res.is_pr);
        assert!(issue_res.number > 0);
        println!(
            "LIVE_ISSUE_CREATED number={} url={}",
            issue_res.number, issue_res.html_url
        );

        let pr_res = submit_registry_pr_direct(&token, &session.login, &draft)
            .expect("submit_registry_pr_direct");
        assert!(pr_res.is_pr);
        assert!(pr_res.number > 0);
        println!(
            "LIVE_PR_CREATED number={} url={}",
            pr_res.number, pr_res.html_url
        );
    }
}
