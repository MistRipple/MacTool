use std::collections::HashMap;
use std::path::PathBuf;

use serde_json::{Value, json};

use crate::core::Lang;
use crate::core::updater::{
    UpdateManifest, detect_archive_format, hex_to_bytes, is_newer_version,
};

pub const WEBSITE_HOME_URL: &str = "https://qulangya.com";
pub const WEBSITE_RELEASES_API_URL: &str = "https://qulangya.com/api/releases";
pub const GITHUB_ORG_URL: &str = "https://github.com/MistRipple";
pub const HOMEBREW_TAP_URL: &str = "https://github.com/MistRipple/homebrew-tap";

/// Real live public registry repository & endpoints for MistHub community submissions.
pub const REGISTRY_REPO_URL: &str = "https://github.com/MistRipple/misthub-registry";
pub const REGISTRY_RAW_JSON_URL: &str =
    "https://raw.githubusercontent.com/MistRipple/misthub-registry/main/registry.json";
pub const REGISTRY_ISSUE_FORM_URL: &str =
    "https://github.com/MistRipple/misthub-registry/issues/new?template=submit-rust-app.yml";
pub const REGISTRY_DELIST_ISSUE_URL: &str =
    "https://github.com/MistRipple/misthub-registry/issues/new?template=delist-rust-app.yml";
pub const REGISTRY_NEW_PR_URL: &str =
    "https://github.com/MistRipple/misthub-registry/new/main/apps";
pub const REGISTRY_EDIT_APP_BASE_URL: &str =
    "https://github.com/MistRipple/misthub-registry/edit/main/apps";

pub const HOMEBREW_BUNDLE_CMD: &str =
    "brew tap MistRipple/tap && brew install --cask MistRipple/tap/pano MistRipple/tap/velo MistRipple/tap/meno";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AppCategory {
    System,
    Media,
    Developer,
}

impl AppCategory {
    pub fn title(self, lang: Lang) -> &'static str {
        match self {
            AppCategory::System => lang.pick("系统工具", "System"),
            AppCategory::Media => lang.pick("媒体影像", "Media"),
            AppCategory::Developer => lang.pick("编程开发", "Developer"),
        }
    }

    pub fn as_key(self) -> &'static str {
        match self {
            AppCategory::System => "system",
            AppCategory::Media => "media",
            AppCategory::Developer => "developer",
        }
    }

    pub fn from_str_key(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "media" | "photo" | "video" | "graphics" => AppCategory::Media,
            "developer" | "dev" | "coding" | "programming" => AppCategory::Developer,
            _ => AppCategory::System,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppTrustTier {
    Official,
    Community,
}

impl AppTrustTier {
    pub fn badge_label(self, lang: Lang) -> &'static str {
        match self {
            AppTrustTier::Official => lang.pick("官方自研", "Official"),
            AppTrustTier::Community => lang.pick("社区收录", "Community"),
        }
    }
}

/// Manually audited, SHA-256-pinned helper script hosted inside `MistRipple/misthub-registry`.
/// Never executed automatically; always requires user confirmation with full source preview.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditedScriptSpec {
    pub id: String,
    pub title_zh: String,
    pub title_en: String,
    pub description_zh: String,
    pub description_en: String,
    pub script_path: String,
    pub raw_url: String,
    pub sha256: String,
}

impl AuditedScriptSpec {
    pub fn title(&self, lang: Lang) -> &str {
        match lang {
            Lang::Zh => &self.title_zh,
            Lang::En => &self.title_en,
        }
    }

    pub fn description(&self, lang: Lang) -> &str {
        match lang {
            Lang::Zh => &self.description_zh,
            Lang::En => &self.description_en,
        }
    }
}

/// Verified installation source for any listed pure-Rust macOS app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallSource {
    /// Ed25519-signed `latest.json` manifest (automatic future update discovery + signature verification).
    Ed25519Manifest {
        manifest_url: String,
        signing_prefix: String,
        public_key_hex: String,
        allowed_download_prefixes: Vec<String>,
    },
    /// Curated registry `.zip` or `.dmg` archive pinned by SHA-256 checksum (for community submissions).
    VerifiedArchive {
        version: String,
        download_url: String,
        sha256: String,
        size_bytes: Option<u64>,
        notes: Option<String>,
    },
    /// Fallback external website download only.
    ExternalOnly,
}

#[derive(Debug, Clone)]
pub struct ManagedAppSpec {
    pub id: String,
    pub name: String,
    pub author: String,
    pub maintainers: Vec<String>,
    pub category: AppCategory,
    pub trust_tier: AppTrustTier,
    pub license: String,
    pub rust_stack: String,
    pub bundle_id: String,
    pub app_bundle_name: String,
    pub min_macos: String,
    pub arch: String,
    pub category_zh: String,
    pub category_en: String,
    pub tagline_zh: String,
    pub tagline_en: String,
    pub summary_zh: String,
    pub summary_en: String,
    pub residency_zh: String,
    pub residency_en: String,
    pub accent_rgb: (f64, f64, f64),
    pub icon_url: String,
    pub screenshots: Vec<String>,
    pub github_stars: Option<u64>,
    pub github_downloads: Option<u64>,
    pub repo_url: String,
    pub releases_url: String,
    pub website_url: String,
    pub issues_url: String,
    pub cask_name: String,
    pub fallback_version: String,
    pub fallback_size_label: String,
    pub install_source: InstallSource,
    pub residual_paths: Vec<String>,
    pub audited_scripts: Vec<AuditedScriptSpec>,
}

pub fn builtin_managed_apps() -> Vec<ManagedAppSpec> {
    vec![
        ManagedAppSpec {
            id: "pano".to_string(),
            name: "Pano".to_string(),
            author: "MistRipple".to_string(),
            maintainers: vec!["MistRipple".to_string()],
            category: AppCategory::System,
            trust_tier: AppTrustTier::Official,
            license: "Free · Pure Rust".to_string(),
            rust_stack: "Rust · objc2 · CoreAnimation".to_string(),
            bundle_id: "dev.pano.launcher".to_string(),
            app_bundle_name: "Pano.app".to_string(),
            min_macos: "13.0".to_string(),
            arch: "arm64".to_string(),
            category_zh: "经典启动台 · 液态玻璃".to_string(),
            category_en: "Classic Launchpad · Liquid Glass".to_string(),
            tagline_zh: "把优雅的经典启动台，用纯 Rust 带回 macOS".to_string(),
            tagline_en: "The classic macOS Launchpad, reborn in pure Rust".to_string(),
            summary_zh: "120Hz 触控板翻页、自适应液态玻璃二级分组、智能排版与残留精确清理卸载。".to_string(),
            summary_en: "120Hz trackpad paging, adaptive Liquid Glass folders, smart organize, and safe uninstall.".to_string(),
            residency_zh: "单进程轻量常驻（~11 MB 冷待机）".to_string(),
            residency_en: "Single-process resident (~11 MB cold)".to_string(),
            accent_rgb: (0.145, 0.388, 0.922),
            icon_url: "https://qulangya.com/icons/pano.png".to_string(),
            screenshots: Vec::new(),
            github_stars: None,
            github_downloads: None,
            repo_url: "https://github.com/MistRipple/pano-releases".to_string(),
            releases_url: "https://github.com/MistRipple/pano-releases/releases/latest".to_string(),
            website_url: "https://qulangya.com/pano".to_string(),
            issues_url: "https://github.com/MistRipple/pano-releases/issues".to_string(),
            cask_name: "pano".to_string(),
            fallback_version: "0.1.7".to_string(),
            fallback_size_label: "2.8 MB".to_string(),
            install_source: InstallSource::Ed25519Manifest {
                manifest_url: "https://github.com/MistRipple/pano-releases/releases/latest/download/latest.json".to_string(),
                signing_prefix: "pano-update-v1".to_string(),
                public_key_hex: "d84223bcc28431385fad1c1f972be048f150e8a2033591b09515a7b9fcdada92".to_string(),
                allowed_download_prefixes: vec![
                    "https://github.com/MistRipple/pano-releases/releases/download/".to_string(),
                    "https://dl.qulangya.com/pano/".to_string(),
                ],
            },
            residual_paths: vec![
                "Library/Application Support/Pano".to_string(),
                "Library/LaunchAgents/dev.pano.launcher.plist".to_string(),
                "Library/Preferences/dev.pano.launcher.plist".to_string(),
                "Library/Caches/dev.pano.launcher".to_string(),
                "Library/Saved Application State/dev.pano.launcher.savedState".to_string(),
            ],
            audited_scripts: Vec::new(),
        },
        ManagedAppSpec {
            id: "velo".to_string(),
            name: "Velo".to_string(),
            author: "MistRipple".to_string(),
            maintainers: vec!["MistRipple".to_string()],
            category: AppCategory::Media,
            trust_tier: AppTrustTier::Official,
            license: "Free · Pure Rust".to_string(),
            rust_stack: "Rust · ImageIO · AVFoundation".to_string(),
            bundle_id: "dev.velo.viewer".to_string(),
            app_bundle_name: "Velo.app".to_string(),
            min_macos: "13.0".to_string(),
            arch: "arm64".to_string(),
            category_zh: "极速看图 · 常规视频".to_string(),
            category_en: "Photo & Video Viewer".to_string(),
            tagline_zh: "双击一张图，方向键丝滑翻阅整目录".to_string(),
            tagline_en: "Double-click one photo, glide through the entire folder".to_string(),
            summary_zh: "自然排序连贯翻图、±2 后台预解码、Display P3 广色域与 MP4/MOV 硬件解码。".to_string(),
            summary_en: "Natural-sorted browsing, ±2 background pre-decoding, Display P3, and hardware video.".to_string(),
            residency_zh: "按需启动，关闭窗口即释放".to_string(),
            residency_en: "On-demand launch, zero idle footprint".to_string(),
            accent_rgb: (0.918, 0.345, 0.047),
            icon_url: "https://qulangya.com/icons/velo.png".to_string(),
            screenshots: Vec::new(),
            github_stars: None,
            github_downloads: None,
            repo_url: "https://github.com/MistRipple/velo-releases".to_string(),
            releases_url: "https://github.com/MistRipple/velo-releases/releases/latest".to_string(),
            website_url: "https://qulangya.com/velo".to_string(),
            issues_url: "https://github.com/MistRipple/velo-releases/issues/new/choose".to_string(),
            cask_name: "velo".to_string(),
            fallback_version: "0.1.4".to_string(),
            fallback_size_label: "2.4 MB".to_string(),
            install_source: InstallSource::Ed25519Manifest {
                manifest_url: "https://github.com/MistRipple/velo-releases/releases/latest/download/latest.json".to_string(),
                signing_prefix: "velo-update-v1".to_string(),
                public_key_hex: "b1686d7d4e141115fc9670b5276a2d751e71f2829a80cdf1a1b381ba7d59e272".to_string(),
                allowed_download_prefixes: vec![
                    "https://github.com/MistRipple/velo-releases/releases/download/".to_string(),
                    "https://dl.qulangya.com/velo/".to_string(),
                ],
            },
            residual_paths: vec![
                "Library/Preferences/dev.velo.viewer.plist".to_string(),
                "Library/Application Support/Velo".to_string(),
                "Library/Caches/dev.velo.viewer".to_string(),
                "Library/Saved Application State/dev.velo.viewer.savedState".to_string(),
            ],
            audited_scripts: Vec::new(),
        },
        ManagedAppSpec {
            id: "meno".to_string(),
            name: "Meno".to_string(),
            author: "MistRipple".to_string(),
            maintainers: vec!["MistRipple".to_string()],
            category: AppCategory::System,
            trust_tier: AppTrustTier::Official,
            license: "Free · Pure Rust".to_string(),
            rust_stack: "Rust · FinderSync · OOXML".to_string(),
            bundle_id: "dev.meno.app".to_string(),
            app_bundle_name: "Meno.app".to_string(),
            min_macos: "13.0".to_string(),
            arch: "arm64".to_string(),
            category_zh: "右键新建 · 零常驻".to_string(),
            category_en: "Finder New File · Zero Resident".to_string(),
            tagline_zh: "在访达右键一键新建任意文件，主程序零常驻".to_string(),
            tagline_en: "Right-click New File in Finder, with zero background daemon".to_string(),
            summary_zh: "内置真 OOXML (.docx/.xlsx/.pptx) 与丰富开发模板，沙盒访达扩展按需唤起。".to_string(),
            summary_en: "Spec-compliant Office OOXML & dev templates via sandboxed FinderSync extension.".to_string(),
            residency_zh: "主程序零常驻（关窗即退）".to_string(),
            residency_en: "Zero resident main app (quits on close)".to_string(),
            accent_rgb: (0.051, 0.580, 0.533),
            icon_url: "https://qulangya.com/icons/meno.png".to_string(),
            screenshots: Vec::new(),
            github_stars: None,
            github_downloads: None,
            repo_url: "https://github.com/MistRipple/meno-releases".to_string(),
            releases_url: "https://github.com/MistRipple/meno-releases/releases/latest".to_string(),
            website_url: "https://qulangya.com/meno".to_string(),
            issues_url: "https://github.com/MistRipple/meno-releases/issues/new/choose".to_string(),
            cask_name: "meno".to_string(),
            fallback_version: "0.1.1".to_string(),
            fallback_size_label: "1.8 MB".to_string(),
            install_source: InstallSource::Ed25519Manifest {
                manifest_url: "https://github.com/MistRipple/meno-releases/releases/latest/download/latest.json".to_string(),
                signing_prefix: "meno-update-v1".to_string(),
                public_key_hex: "346d532255134971cfeb029dff5635aa0b4bd296fff818027d9f0bb21cd1fdd6".to_string(),
                allowed_download_prefixes: vec![
                    "https://github.com/MistRipple/meno-releases/releases/download/".to_string(),
                    "https://dl.qulangya.com/meno/".to_string(),
                ],
            },
            residual_paths: vec![
                "Library/Application Support/Meno".to_string(),
                "Library/Preferences/dev.meno.app.plist".to_string(),
                "Library/Caches/dev.meno.app".to_string(),
                "Library/Containers/dev.meno.app.finder-sync".to_string(),
                "Library/Saved Application State/dev.meno.app.savedState".to_string(),
            ],
            audited_scripts: Vec::new(),
        },
    ]
}

impl ManagedAppSpec {
    pub fn supports_verified_direct_install(&self) -> bool {
        !matches!(self.install_source, InstallSource::ExternalOnly)
    }

    /// Returns true if `github_handle` (with or without leading `@`) owns/maintains this app.
    pub fn is_maintained_by(&self, github_handle: &str) -> bool {
        let clean = github_handle.trim().trim_start_matches('@');
        if clean.is_empty() {
            return false;
        }
        if self
            .maintainers
            .iter()
            .any(|m| m.trim().trim_start_matches('@').eq_ignore_ascii_case(clean))
        {
            return true;
        }
        if self.maintainers.is_empty()
            && let Some(owner_repo) = extract_github_owner_repo(&self.repo_url)
            && let Some((owner, _)) = owner_repo.split_once('/')
        {
            return owner.eq_ignore_ascii_case(clean);
        }
        false
    }

    pub fn github_edit_manifest_url(&self) -> String {
        format!("{REGISTRY_EDIT_APP_BASE_URL}/{}.json", self.id)
    }

    pub fn github_delist_issue_url(&self) -> String {
        let title = format!("[Delist] {} ({})", self.name, self.id);
        format!(
            "{REGISTRY_DELIST_ISSUE_URL}&title={}&app-name={}&app-id={}",
            url_encode(&title),
            url_encode(&self.name),
            url_encode(&self.id),
        )
    }

    pub fn matches_query(&self, query: &str) -> bool {
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return true;
        }
        [
            self.id.as_str(),
            self.name.as_str(),
            self.author.as_str(),
            self.rust_stack.as_str(),
            self.category_zh.as_str(),
            self.category_en.as_str(),
            self.tagline_zh.as_str(),
            self.tagline_en.as_str(),
            self.summary_zh.as_str(),
            self.summary_en.as_str(),
            self.category.title(Lang::Zh),
            self.category.title(Lang::En),
        ]
        .iter()
        .any(|field| field.to_ascii_lowercase().contains(&q))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteReleaseInfo {
    pub id: String,
    pub name: String,
    pub version: String,
    pub build: Option<u32>,
    pub dmg_url: String,
    pub zip_url: String,
    pub releases_url: String,
    pub size_bytes: Option<u64>,
    pub min_macos: String,
    pub notes: Option<String>,
    pub downloads: Option<u64>,
    pub verified_manifest: Option<UpdateManifest>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalAppInfo {
    pub path: PathBuf,
    pub version: String,
    pub build: u32,
    pub via_homebrew: bool,
    pub is_running: bool,
    pub has_quarantine: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppStatus {
    NotInstalled,
    UpToDate,
    UpdateAvailable { latest_version: String },
}

pub fn evaluate_app_status(
    local: Option<&LocalAppInfo>,
    remote: Option<&RemoteReleaseInfo>,
    fallback_version: &str,
) -> AppStatus {
    let Some(local) = local else {
        return AppStatus::NotInstalled;
    };

    let (latest_ver, latest_build) = match remote {
        Some(r) => (r.version.as_str(), r.build),
        None => (fallback_version, None),
    };

    if is_newer_version(&local.version, local.build, latest_ver, latest_build) {
        AppStatus::UpdateAvailable {
            latest_version: latest_ver.to_string(),
        }
    } else {
        AppStatus::UpToDate
    }
}

fn parse_hex_color(raw: &str) -> (f64, f64, f64) {
    let s = raw.trim().trim_start_matches('#');
    if s.len() == 6
        && let Ok(bytes) = hex_to_bytes(s)
        && bytes.len() == 3
    {
        return (
            bytes[0] as f64 / 255.0,
            bytes[1] as f64 / 255.0,
            bytes[2] as f64 / 255.0,
        );
    }
    (0.24, 0.44, 0.92)
}

pub const REGISTRY_AUDITED_SCRIPT_PREFIX: &str =
    "https://raw.githubusercontent.com/MistRipple/misthub-registry/main/app-scripts/";

fn parse_audited_scripts(app_id: &str, val: Option<&Value>) -> Vec<AuditedScriptSpec> {
    let Some(arr) = val.and_then(Value::as_array) else {
        return Vec::new();
    };
    let expected_path_prefix = format!("app-scripts/{app_id}/");
    let expected_url_prefix = format!("{REGISTRY_AUDITED_SCRIPT_PREFIX}{app_id}/");
    let mut out = Vec::new();
    for item in arr {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let get_str = |k: &str| -> Option<String> {
            obj.get(k)
                .and_then(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        };
        let (Some(id), Some(title_zh), Some(title_en), Some(script_path), Some(raw_url), Some(sha)) = (
            get_str("id"),
            get_str("titleZh"),
            get_str("titleEn"),
            get_str("scriptPath"),
            get_str("rawUrl"),
            get_str("sha256").map(|s| s.to_ascii_lowercase()),
        ) else {
            continue;
        };
        if !script_path.starts_with(&expected_path_prefix)
            || !script_path.ends_with(".sh")
            || script_path.contains("..")
            || !raw_url.starts_with(&expected_url_prefix)
            || sha.len() != 64
            || hex_to_bytes(&sha).is_err()
        {
            continue;
        }
        out.push(AuditedScriptSpec {
            id,
            title_zh,
            title_en,
            description_zh: get_str("descriptionZh").unwrap_or_default(),
            description_en: get_str("descriptionEn").unwrap_or_default(),
            script_path,
            raw_url,
            sha256: sha,
        });
    }
    out
}

/// Parses `MistRipple/misthub-registry` `registry.json` into validated `ManagedAppSpec` items.
pub fn parse_registry_json(raw: &[u8]) -> Result<Vec<ManagedAppSpec>, String> {
    let v: Value = serde_json::from_slice(raw).map_err(|e| format!("解析注册表失败: {e}"))?;
    let apps = v
        .get("apps")
        .and_then(Value::as_array)
        .ok_or_else(|| "注册表缺少 apps 数组".to_string())?;

    let mut out = Vec::with_capacity(apps.len());
    for item in apps {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let get_str = |k: &str| -> Option<String> {
            obj.get(k)
                .and_then(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        };

        let Some(id) = get_str("id").map(|s| s.to_ascii_lowercase()) else {
            continue;
        };
        let Some(name) = get_str("name") else {
            continue;
        };
        let Some(bundle_id) = get_str("bundleId") else {
            continue;
        };
        let Some(app_bundle_name) = get_str("appBundleName").filter(|s| s.ends_with(".app")) else {
            continue;
        };

        let category = get_str("category")
            .map(|c| AppCategory::from_str_key(&c))
            .unwrap_or(AppCategory::System);
        let trust_tier = match get_str("trustTier").as_deref() {
            Some("official") => AppTrustTier::Official,
            _ => AppTrustTier::Community,
        };

        let install_source = parse_install_source(obj.get("install"));

        let residual_paths: Vec<String> = obj
            .get("residualPaths")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|p| p.starts_with("Library/") && !p.contains("..") && !p.starts_with('/'))
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();

        let fallback_version = get_str("fallbackVersion").unwrap_or_else(|| match &install_source {
            InstallSource::VerifiedArchive { version, .. } => version.clone(),
            _ => "0.1.0".to_string(),
        });

        let author = get_str("author").unwrap_or_else(|| "Community".to_string());
        let mut maintainers: Vec<String> = obj
            .get("maintainers")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.trim().trim_start_matches('@').to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        if maintainers.is_empty() {
            maintainers.push(author.clone());
        }

        let audited_scripts = parse_audited_scripts(&id, obj.get("auditedScripts"));

        let screenshots: Vec<String> = obj
            .get("screenshots")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| s.starts_with("https://"))
                    .take(5)
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let github_stars = obj
            .get("githubStats")
            .and_then(|g| g.get("stars"))
            .and_then(Value::as_u64);
        let github_downloads = obj
            .get("githubStats")
            .and_then(|g| g.get("downloads"))
            .and_then(Value::as_u64);

        out.push(ManagedAppSpec {
            id: id.clone(),
            name,
            author,
            maintainers,
            category,
            trust_tier,
            license: get_str("license").unwrap_or_else(|| "Pure Rust".to_string()),
            rust_stack: get_str("rustStack").unwrap_or_else(|| "Rust · macOS Native".to_string()),
            bundle_id,
            app_bundle_name,
            min_macos: get_str("minMacOS").unwrap_or_else(|| "13.0".to_string()),
            arch: get_str("arch").unwrap_or_else(|| "arm64".to_string()),
            category_zh: get_str("categoryZh")
                .unwrap_or_else(|| category.title(Lang::Zh).to_string()),
            category_en: get_str("categoryEn")
                .unwrap_or_else(|| category.title(Lang::En).to_string()),
            tagline_zh: get_str("taglineZh").unwrap_or_default(),
            tagline_en: get_str("taglineEn").unwrap_or_default(),
            summary_zh: get_str("summaryZh").unwrap_or_default(),
            summary_en: get_str("summaryEn").unwrap_or_default(),
            residency_zh: get_str("residencyZh").unwrap_or_else(|| "独立原生 .app".to_string()),
            residency_en: get_str("residencyEn")
                .unwrap_or_else(|| "Standalone native .app".to_string()),
            accent_rgb: parse_hex_color(&get_str("accentHex").unwrap_or_default()),
            icon_url: get_str("iconUrl").unwrap_or_default(),
            screenshots,
            github_stars,
            github_downloads,
            repo_url: get_str("repoUrl").unwrap_or_else(|| REGISTRY_REPO_URL.to_string()),
            releases_url: get_str("releasesUrl").unwrap_or_else(|| REGISTRY_REPO_URL.to_string()),
            website_url: get_str("homepageUrl").unwrap_or_else(|| WEBSITE_HOME_URL.to_string()),
            issues_url: get_str("issuesUrl").unwrap_or_else(|| REGISTRY_REPO_URL.to_string()),
            cask_name: get_str("caskName").unwrap_or_default(),
            fallback_version,
            fallback_size_label: get_str("fallbackSizeLabel").unwrap_or_else(|| "—".to_string()),
            install_source,
            residual_paths,
            audited_scripts,
        });
    }

    if out.is_empty() {
        return Err("注册表未包含任何有效应用".to_string());
    }
    Ok(out)
}

fn parse_install_source(val: Option<&Value>) -> InstallSource {
    let Some(obj) = val.and_then(Value::as_object) else {
        return InstallSource::ExternalOnly;
    };
    let mode = obj.get("mode").and_then(Value::as_str).unwrap_or("");
    match mode {
        "ed25519-manifest" => {
            let manifest_url = obj
                .get("manifestUrl")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let signing_prefix = obj
                .get("signingPrefix")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let public_key_hex = obj
                .get("ed25519PublicKey")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            let allowed_download_prefixes: Vec<String> = obj
                .get("allowedDownloadPrefixes")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|s| s.starts_with("https://"))
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();

            if manifest_url.starts_with("https://")
                && !signing_prefix.is_empty()
                && public_key_hex.len() == 64
                && !allowed_download_prefixes.is_empty()
            {
                InstallSource::Ed25519Manifest {
                    manifest_url,
                    signing_prefix,
                    public_key_hex,
                    allowed_download_prefixes,
                }
            } else {
                InstallSource::ExternalOnly
            }
        }
        "verified-archive" => {
            let version = obj
                .get("version")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .trim_start_matches(['v', 'V'])
                .to_string();
            let download_url = obj
                .get("downloadUrl")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let sha256 = obj
                .get("sha256")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            let size_bytes = obj.get("sizeBytes").and_then(Value::as_u64);
            let notes = obj
                .get("notes")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);

            if !version.is_empty()
                && download_url.starts_with("https://")
                && detect_archive_format(&download_url).is_some()
                && sha256.len() == 64
                && hex_to_bytes(&sha256).is_ok()
            {
                InstallSource::VerifiedArchive {
                    version,
                    download_url,
                    sha256,
                    size_bytes,
                    notes,
                }
            } else {
                InstallSource::ExternalOnly
            }
        }
        "github-releases" => {
            // Resolved periodically by misthub-registry CI into `install.resolved`
            // so clients avoid anonymous GitHub API rate limits while still verifying SHA-256.
            let Some(resolved) = obj.get("resolved").and_then(Value::as_object) else {
                return InstallSource::ExternalOnly;
            };
            let version = resolved
                .get("version")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .trim_start_matches(['v', 'V'])
                .to_string();
            let download_url = resolved
                .get("downloadUrl")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let sha256 = resolved
                .get("sha256")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            let size_bytes = resolved.get("sizeBytes").and_then(Value::as_u64);
            let notes = resolved
                .get("notes")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);

            if !version.is_empty()
                && download_url.starts_with("https://")
                && detect_archive_format(&download_url).is_some()
                && sha256.len() == 64
                && hex_to_bytes(&sha256).is_ok()
            {
                InstallSource::VerifiedArchive {
                    version,
                    download_url,
                    sha256,
                    size_bytes,
                    notes,
                }
            } else {
                InstallSource::ExternalOnly
            }
        }
        _ => InstallSource::ExternalOnly,
    }
}

/// Parses `https://qulangya.com/api/releases` for live download counts & fallback metadata.
pub fn parse_qulangya_releases_json(raw: &[u8]) -> Result<HashMap<String, RemoteReleaseInfo>, String> {
    let v: Value = serde_json::from_slice(raw).map_err(|e| format!("解析官网目录失败: {e}"))?;
    let apps = v
        .get("apps")
        .and_then(Value::as_object)
        .ok_or_else(|| "官网目录缺少 apps 字段".to_string())?;

    let mut out = HashMap::new();
    for (id, item) in apps {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(version) = obj.get("version").and_then(Value::as_str) else {
            continue;
        };
        let lower_id = id.to_ascii_lowercase();
        let name = obj
            .get("name")
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .unwrap_or_else(|| lower_id.clone());
        let dmg_url = obj
            .get("dmgUrl")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let zip_url = obj
            .get("zipUrl")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let releases_url = obj
            .get("releasesUrl")
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .unwrap_or_else(|| {
                format!("https://github.com/MistRipple/{lower_id}-releases/releases/latest")
            });
        let size_bytes = obj.get("sizeBytes").and_then(Value::as_u64);
        let min_macos = obj
            .get("minMacOS")
            .and_then(Value::as_str)
            .unwrap_or("13.0")
            .to_string();
        let notes = obj
            .get("notes")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let downloads = obj.get("downloads").and_then(Value::as_u64);

        out.insert(
            lower_id.clone(),
            RemoteReleaseInfo {
                id: lower_id,
                name,
                version: version.trim().trim_start_matches(['v', 'V']).to_string(),
                build: None,
                dmg_url,
                zip_url,
                releases_url,
                size_bytes,
                min_macos,
                notes,
                downloads,
                verified_manifest: None,
            },
        );
    }

    Ok(out)
}

// ---------------------------------------------------------------------------
// Interactive Developer Submission Helpers (5-Way Dedupe + Zero-Maintenance Sync)
// ---------------------------------------------------------------------------

pub const DEFAULT_GITHUB_ASSET_REGEX: &str = r"(?i)(arm64|aarch64|universal).*\.(dmg|zip)$";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubmissionMode {
    /// Zero-maintenance mode: registry CI auto-tracks GitHub Releases every 6h & computes SHA-256.
    GithubReleases,
    /// Developer publishes Ed25519-signed `latest.json` for instant zero-touch updates.
    Ed25519Manifest,
    /// Single fixed `.dmg` or `.zip` URL pinned by SHA-256.
    VerifiedArchive,
}

pub fn normalize_repo_identity(url: &str) -> String {
    let mut clean = url.trim().to_ascii_lowercase();
    while clean.ends_with('/') {
        clean.pop();
    }
    if let Some(stripped) = clean.strip_suffix(".git") {
        clean = stripped.to_string();
    }
    if let Some(rest) = clean.strip_prefix("https://") {
        clean = rest.to_string();
    } else if let Some(rest) = clean.strip_prefix("http://") {
        clean = rest.to_string();
    }
    if let Some(rest) = clean.strip_prefix("www.") {
        clean = rest.to_string();
    }
    clean
}

pub fn normalize_app_name(name: &str) -> String {
    name.trim()
        .to_ascii_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-' && *c != '_')
        .collect()
}

pub fn extract_github_owner_repo(url: &str) -> Option<String> {
    let norm = normalize_repo_identity(url);
    let rest = norm.strip_prefix("github.com/")?;
    let mut parts = rest.split('/').filter(|s| !s.is_empty());
    let owner = parts.next()?;
    let repo = parts.next()?.split(['?', '#']).next()?;
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    let valid_seg = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    if valid_seg(owner) && valid_seg(repo) {
        Some(format!("{owner}/{repo}"))
    } else {
        None
    }
}

#[derive(Debug, Clone)]
pub struct SubmissionDraft {
    pub mode: SubmissionMode,
    pub name: String,
    pub id: String,
    pub author: String,
    pub github_handle: String,
    pub category: AppCategory,
    pub bundle_id: String,
    pub app_bundle_name: String,
    pub icon_url: String,
    pub rust_stack: String,
    pub repo_url: String,
    pub asset_regex: String,
    pub download_url: String,
    pub sha256: String,
    pub tagline: String,
}

impl SubmissionDraft {
    pub fn effective_maintainer_handle(&self) -> String {
        let explicit = self.github_handle.trim().trim_start_matches('@');
        if !explicit.is_empty() {
            return explicit.to_string();
        }
        if let Some(owner_repo) = extract_github_owner_repo(&self.repo_url)
            && let Some((owner, _)) = owner_repo.split_once('/')
        {
            return owner.to_string();
        }
        let author = self.author.trim().trim_start_matches('@');
        if !author.is_empty() && !author.contains(' ') {
            return author.to_string();
        }
        "your-github-username".to_string()
    }
    pub fn normalized_id(&self) -> String {
        let raw = if self.id.trim().is_empty() {
            self.name.trim()
        } else {
            self.id.trim()
        };
        let cleaned: String = raw
            .to_ascii_lowercase()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        cleaned.trim_matches('-').to_string()
    }

    pub fn app_bundle_name(&self) -> String {
        let explicit = self.app_bundle_name.trim();
        if !explicit.is_empty() {
            return if explicit.ends_with(".app") {
                explicit.to_string()
            } else {
                format!("{explicit}.app")
            };
        }
        let n = self.name.trim();
        if n.is_empty() {
            String::new()
        } else if n.ends_with(".app") {
            n.to_string()
        } else {
            format!("{n}.app")
        }
    }

    /// Pre-submission 5-dimension duplicate check matching `misthub-registry/scripts/build_registry.py`.
    /// Prevents clone submissions, Bundle ID hijack, `/Applications/*.app` clobbering, and redundant update PRs.
    pub fn check_duplicates(&self, catalog: &[ManagedAppSpec], lang: Lang) -> Result<(), String> {
        let id = self.normalized_id();
        let bid = self.bundle_id.trim();
        let repo_key = normalize_repo_identity(&self.repo_url);
        let bundle_name = self.app_bundle_name();
        let name_key = normalize_app_name(&self.name);

        let update_hint = lang.pick(
            "如果这是你已上架应用的新版本，请勿重复提交——注册表会自动追踪 GitHub Releases 或 Ed25519 清单。",
            "If this is a new version of your listed app, do not resubmit — the registry tracks updates automatically.",
        );

        for existing in catalog {
            if !id.is_empty() && id == existing.id {
                return Err(match lang {
                    Lang::Zh => format!(
                        "检测到重复上架：应用 ID「{id}」已被「{}」占用。\n{update_hint}",
                        existing.name
                    ),
                    Lang::En => format!(
                        "Duplicate app detected: ID '{id}' is already registered by {}.\n{update_hint}",
                        existing.name
                    ),
                });
            }
            if !bid.is_empty() && bid.eq_ignore_ascii_case(&existing.bundle_id) {
                return Err(match lang {
                    Lang::Zh => format!(
                        "检测到重复上架：Bundle ID「{bid}」已被「{}」注册。\n{update_hint}",
                        existing.name
                    ),
                    Lang::En => format!(
                        "Duplicate app detected: Bundle ID '{bid}' is already registered by {}.\n{update_hint}",
                        existing.name
                    ),
                });
            }
            if !repo_key.is_empty() && repo_key == normalize_repo_identity(&existing.repo_url) {
                return Err(match lang {
                    Lang::Zh => format!(
                        "检测到重复上架：该仓库地址已被「{}」收录。\n{update_hint}",
                        existing.name
                    ),
                    Lang::En => format!(
                        "Duplicate app detected: repository URL is already listed under {}.\n{update_hint}",
                        existing.name
                    ),
                });
            }
            if !bundle_name.is_empty()
                && bundle_name.eq_ignore_ascii_case(&existing.app_bundle_name)
            {
                return Err(match lang {
                    Lang::Zh => format!(
                        "检测到安装包冲突：「{bundle_name}」会与已收录的「{}」在 /Applications 目录冲突，请更换应用名称。",
                        existing.name
                    ),
                    Lang::En => format!(
                        "Bundle collision: '{bundle_name}' conflicts in /Applications with already listed {}.",
                        existing.name
                    ),
                });
            }
            if !name_key.is_empty() && name_key == normalize_app_name(&existing.name) {
                return Err(match lang {
                    Lang::Zh => format!(
                        "检测到重复上架：应用名称与已收录的「{}」重名。\n{update_hint}",
                        existing.name
                    ),
                    Lang::En => format!(
                        "Duplicate app detected: app name collides with already listed {}.\n{update_hint}",
                        existing.name
                    ),
                });
            }
        }
        Ok(())
    }

    pub fn validate(&self, lang: Lang) -> Result<(), String> {
        let id = self.normalized_id();
        if self.name.trim().is_empty() || id.len() < 2 {
            return Err(lang
                .pick("请填写应用名称（至少 2 个字符）", "Please enter an app name")
                .to_string());
        }
        if self.author.trim().is_empty() {
            return Err(lang
                .pick("请填写开发者或组织名称", "Please enter the author or org name")
                .to_string());
        }
        if !self.repo_url.trim().starts_with("https://") {
            return Err(lang
                .pick(
                    "仓库或官网地址必须以 https:// 开头",
                    "Repository URL must start with https://",
                )
                .to_string());
        }
        if !self.bundle_id.trim().contains('.') {
            return Err(lang
                .pick(
                    "请填写有效的 macOS Bundle ID（例如 dev.example.myapp）",
                    "Please enter a valid macOS Bundle ID (e.g. dev.example.myapp)",
                )
                .to_string());
        }

        match self.mode {
            SubmissionMode::GithubReleases => {
                if extract_github_owner_repo(&self.repo_url).is_none() {
                    return Err(lang
                        .pick(
                            "GitHub 自动追踪模式需要填写有效的 GitHub 仓库地址（例如 https://github.com/owner/repo）",
                            "GitHub auto-tracking requires a valid GitHub repo URL (e.g. https://github.com/owner/repo)",
                        )
                        .to_string());
                }
            }
            SubmissionMode::Ed25519Manifest => {
                if !self.download_url.trim().starts_with("https://") {
                    return Err(lang
                        .pick(
                            "请填写以 https:// 开头的 Ed25519 latest.json 地址",
                            "Please enter an https:// Ed25519 latest.json URL",
                        )
                        .to_string());
                }
                let pk = self.sha256.trim();
                if pk.len() != 64 || hex_to_bytes(pk).is_err() {
                    return Err(lang
                        .pick(
                            "Ed25519 模式需要填写 64 位十六进制 Ed25519 公钥",
                            "Ed25519 mode requires a 64-char hex Ed25519 public key",
                        )
                        .to_string());
                }
            }
            SubmissionMode::VerifiedArchive => {
                let dl = self.download_url.trim();
                if !dl.starts_with("https://") || detect_archive_format(dl).is_none() {
                    return Err(lang
                        .pick(
                            "固定安装包模式需要填写以 .dmg 或 .zip 结尾的 https:// 链接",
                            "Fixed archive mode requires an https:// URL ending in .dmg or .zip",
                        )
                        .to_string());
                }
                let sha = self.sha256.trim();
                if sha.len() != 64 || hex_to_bytes(sha).is_err() {
                    return Err(lang
                        .pick(
                            "固定安装包模式需要填写 64 位十六进制 SHA-256 摘要",
                            "Fixed archive mode requires a 64-char hex SHA-256 digest",
                        )
                        .to_string());
                }
            }
        }
        Ok(())
    }

    pub fn to_manifest_json(&self) -> String {
        let id = {
            let n = self.normalized_id();
            if n.is_empty() {
                "your-app".to_string()
            } else {
                n
            }
        };
        let name = if self.name.trim().is_empty() {
            "YourApp"
        } else {
            self.name.trim()
        };
        let author = if self.author.trim().is_empty() {
            "YourName"
        } else {
            self.author.trim()
        };
        let bundle_id = if self.bundle_id.trim().is_empty() {
            format!("dev.example.{id}")
        } else {
            self.bundle_id.trim().to_string()
        };
        let rust_stack = if self.rust_stack.trim().is_empty() {
            "Rust · objc2 · AppKit"
        } else {
            self.rust_stack.trim()
        };
        let repo = if self.repo_url.trim().is_empty() {
            format!("https://github.com/{author}/{id}")
        } else {
            self.repo_url.trim().trim_end_matches('/').to_string()
        };
        let tagline = if self.tagline.trim().is_empty() {
            "纯 Rust 原生打造的 macOS 高效工具"
        } else {
            self.tagline.trim()
        };

        let install_obj = match self.mode {
            SubmissionMode::GithubReleases => {
                let gh_repo = extract_github_owner_repo(&repo)
                    .unwrap_or_else(|| format!("{author}/{id}"));
                let regex = if self.asset_regex.trim().is_empty() {
                    DEFAULT_GITHUB_ASSET_REGEX
                } else {
                    self.asset_regex.trim()
                };
                json!({
                    "mode": "github-releases",
                    "githubRepo": gh_repo,
                    "assetRegex": regex
                })
            }
            SubmissionMode::Ed25519Manifest => {
                let dl = if self.download_url.trim().is_empty() {
                    format!("{repo}/releases/latest/download/latest.json")
                } else {
                    self.download_url.trim().to_string()
                };
                let pk = if self.sha256.trim().is_empty() {
                    "<64-char-lowercase-ed25519-pubkey>".to_string()
                } else {
                    self.sha256.trim().to_ascii_lowercase()
                };
                json!({
                    "mode": "ed25519-manifest",
                    "manifestUrl": dl,
                    "signingPrefix": format!("{id}-update-v1"),
                    "ed25519PublicKey": pk,
                    "allowedDownloadPrefixes": [format!("{repo}/releases/download/")]
                })
            }
            SubmissionMode::VerifiedArchive => {
                let dl = if self.download_url.trim().is_empty() {
                    format!("{repo}/releases/download/v0.1.0/{name}-v0.1.0-arm64.dmg")
                } else {
                    self.download_url.trim().to_string()
                };
                let sha = if self.sha256.trim().is_empty() {
                    "<64-char-lowercase-sha256>".to_string()
                } else {
                    self.sha256.trim().to_ascii_lowercase()
                };
                json!({
                    "mode": "verified-archive",
                    "version": "0.1.0",
                    "downloadUrl": dl,
                    "sha256": sha,
                    "notes": "Initial pure-Rust macOS release"
                })
            }
        };

        let maintainer = self.effective_maintainer_handle();
        let bundle_name = {
            let b = self.app_bundle_name();
            if b.is_empty() {
                format!("{name}.app")
            } else {
                b
            }
        };
        let icon_url = self.icon_url.trim();
        let icon_url = if icon_url.starts_with("https://") {
            icon_url
        } else {
            ""
        };
        let payload = json!({
            "id": id,
            "name": name,
            "author": author,
            "maintainers": [maintainer],
            "category": self.category.as_key(),
            "trustTier": "community",
            "license": "MIT",
            "rustStack": rust_stack,
            "bundleId": bundle_id,
            "appBundleName": bundle_name,
            "minMacOS": "13.0",
            "arch": "arm64",
            "categoryZh": self.category.title(Lang::Zh),
            "categoryEn": self.category.title(Lang::En),
            "taglineZh": tagline,
            "taglineEn": tagline,
            "summaryZh": tagline,
            "summaryEn": tagline,
            "residencyZh": "独立原生 .app",
            "residencyEn": "Standalone native .app",
            "accentHex": "#2563EB",
            "iconUrl": icon_url,
            "homepageUrl": repo,
            "repoUrl": repo,
            "releasesUrl": format!("{repo}/releases/latest"),
            "issuesUrl": format!("{repo}/issues"),
            "caskName": "",
            "fallbackVersion": "0.1.0",
            "fallbackSizeLabel": "—",
            "install": install_obj,
            "residualPaths": [
                format!("Library/Application Support/{name}"),
                format!("Library/Preferences/{bundle_id}.plist"),
                format!("Library/Caches/{bundle_id}")
            ]
        });

        serde_json::to_string_pretty(&payload).expect("serialize submission draft")
    }

    pub fn build_github_issue_url(&self) -> String {
        let id = self.normalized_id();
        let title = format!("[Submit] {} ({})", self.name.trim(), id);
        let cat_opt = match self.category {
            AppCategory::System => "system (系统工具)",
            AppCategory::Media => "media (媒体影像)",
            AppCategory::Developer => "developer (编程开发)",
        };
        let mode_opt = match self.mode {
            SubmissionMode::GithubReleases => {
                "github-releases (推荐：每 6 小时自动追踪 GitHub Releases，上架后免维护)"
            }
            SubmissionMode::Ed25519Manifest => {
                "ed25519-manifest (自托管 Ed25519 签名 latest.json，发布即刻可见)"
            }
            SubmissionMode::VerifiedArchive => "verified-archive (单版本固定安装包链接 + SHA-256)",
        };
        let dl_field = match self.mode {
            SubmissionMode::GithubReleases => {
                if self.asset_regex.trim().is_empty() {
                    DEFAULT_GITHUB_ASSET_REGEX
                } else {
                    self.asset_regex.trim()
                }
            }
            _ => self.download_url.trim(),
        };
        let sha_field = match self.mode {
            SubmissionMode::GithubReleases => "",
            _ => self.sha256.trim(),
        };
        let maintainer = self.effective_maintainer_handle();
        let manifest_json = self.to_manifest_json();

        format!(
            "{REGISTRY_ISSUE_FORM_URL}&title={}&update-mode={}&app-name={}&app-id={}&category={}&author={}&maintainers={}&repo-url={}&bundle-id={}&rust-stack={}&download-url={}&sha256={}&manifest-json={}",
            url_encode(&title),
            url_encode(mode_opt),
            url_encode(self.name.trim()),
            url_encode(&id),
            url_encode(cat_opt),
            url_encode(self.author.trim()),
            url_encode(&maintainer),
            url_encode(self.repo_url.trim()),
            url_encode(self.bundle_id.trim()),
            url_encode(self.rust_stack.trim()),
            url_encode(dl_field),
            url_encode(sha_field),
            url_encode(&manifest_json),
        )
    }

    pub fn build_github_new_pr_file_url(&self) -> String {
        let id = {
            let n = self.normalized_id();
            if n.is_empty() {
                "your-app".to_string()
            } else {
                n
            }
        };
        let json_str = self.to_manifest_json();
        format!(
            "{REGISTRY_NEW_PR_URL}?filename={}.json&value={}",
            url_encode(&id),
            url_encode(&json_str)
        )
    }
}

pub fn url_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 2);
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => {
                out.push('%');
                const HEX: &[u8; 16] = b"0123456789ABCDEF";
                out.push(HEX[(b >> 4) as usize] as char);
                out.push(HEX[(b & 0x0f) as usize] as char);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_registry_json_both_install_modes() {
        let sample = r##"{
          "schemaVersion": 1,
          "apps": [
            {
              "id": "pano",
              "name": "Pano",
              "author": "MistRipple",
              "category": "system",
              "trustTier": "official",
              "license": "Free",
              "rustStack": "Rust · objc2",
              "bundleId": "dev.pano.launcher",
              "appBundleName": "Pano.app",
              "taglineZh": "启动台",
              "taglineEn": "Launchpad",
              "summaryZh": "简介",
              "summaryEn": "Summary",
              "residencyZh": "轻量",
              "residencyEn": "Light",
              "accentHex": "#2563EB",
              "homepageUrl": "https://qulangya.com/pano",
              "repoUrl": "https://github.com/MistRipple/pano-releases",
              "releasesUrl": "https://github.com/MistRipple/pano-releases/releases/latest",
              "fallbackVersion": "0.1.7",
              "install": {
                "mode": "ed25519-manifest",
                "manifestUrl": "https://github.com/MistRipple/pano-releases/releases/latest/download/latest.json",
                "signingPrefix": "pano-update-v1",
                "ed25519PublicKey": "d84223bcc28431385fad1c1f972be048f150e8a2033591b09515a7b9fcdada92",
                "allowedDownloadPrefixes": ["https://github.com/MistRipple/pano-releases/releases/download/"]
              },
              "residualPaths": ["Library/Application Support/Pano", "../escape-ignored"]
            },
            {
              "id": "ferro-term",
              "name": "FerroTerm",
              "author": "Alice",
              "category": "developer",
              "trustTier": "community",
              "license": "MIT",
              "rustStack": "Rust · Metal",
              "bundleId": "dev.alice.ferroterm",
              "appBundleName": "FerroTerm.app",
              "taglineZh": "极速终端",
              "taglineEn": "Fast Terminal",
              "summaryZh": "纯 Rust GPU 终端",
              "summaryEn": "GPU terminal in Rust",
              "residencyZh": "按需启动",
              "residencyEn": "On-demand",
              "accentHex": "#7C3AED",
              "homepageUrl": "https://github.com/alice/ferro-term",
              "repoUrl": "https://github.com/alice/ferro-term",
              "releasesUrl": "https://github.com/alice/ferro-term/releases/latest",
              "fallbackVersion": "0.4.0",
              "install": {
                "mode": "verified-archive",
                "version": "0.4.0",
                "downloadUrl": "https://github.com/alice/ferro-term/releases/download/v0.4.0/FerroTerm-arm64.dmg",
                "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "sizeBytes": 4200000,
                "notes": "First DMG release"
              },
              "residualPaths": ["Library/Preferences/dev.alice.ferroterm.plist"]
            }
          ]
        }"##;

        let apps = parse_registry_json(sample.as_bytes()).unwrap();
        assert_eq!(apps.len(), 2);
        assert_eq!(apps[0].residual_paths, vec!["Library/Application Support/Pano"]);
        assert!(apps[1].supports_verified_direct_install());
        assert_eq!(apps[1].category, AppCategory::Developer);
        assert!(matches!(
            apps[1].install_source,
            InstallSource::VerifiedArchive { .. }
        ));
    }

    #[test]
    fn test_submission_draft_json_and_prefill_urls() {
        let draft = SubmissionDraft {
            mode: SubmissionMode::VerifiedArchive,
            name: "FerroTerm".to_string(),
            id: "ferro-term".to_string(),
            author: "Alice".to_string(),
            github_handle: "alice".to_string(),
            category: AppCategory::Developer,
            bundle_id: "dev.alice.ferroterm".to_string(),
            app_bundle_name: "FerroTerm.app".to_string(),
            icon_url: "https://example.com/ferro.png".to_string(),
            rust_stack: "Rust · Metal".to_string(),
            repo_url: "https://github.com/alice/ferro-term".to_string(),
            asset_regex: DEFAULT_GITHUB_ASSET_REGEX.to_string(),
            download_url:
                "https://github.com/alice/ferro-term/releases/download/v0.1.0/FerroTerm.dmg"
                    .to_string(),
            sha256: "b".repeat(64),
            tagline: "纯 Rust GPU 终端".to_string(),
        };
        draft.validate(Lang::Zh).unwrap();
        let json = draft.to_manifest_json();
        let parsed: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed["id"], "ferro-term");
        assert_eq!(parsed["install"]["mode"], "verified-archive");

        let issue_url = draft.build_github_issue_url();
        assert!(issue_url.starts_with(REGISTRY_ISSUE_FORM_URL));
        assert!(issue_url.contains("app-name=FerroTerm"));

        let pr_url = draft.build_github_new_pr_file_url();
        assert!(pr_url.contains("filename=ferro-term.json"));
    }

    #[test]
    fn test_submission_draft_github_releases_zero_maintenance_mode() {
        let draft = SubmissionDraft {
            mode: SubmissionMode::GithubReleases,
            name: "FerroTerm".to_string(),
            id: String::new(),
            author: "Alice".to_string(),
            github_handle: String::new(),
            category: AppCategory::Developer,
            bundle_id: "dev.alice.ferroterm".to_string(),
            app_bundle_name: "FerroTerm.app".to_string(),
            icon_url: "https://example.com/ferro.png".to_string(),
            rust_stack: "Rust · Metal".to_string(),
            repo_url: "https://github.com/alice/ferro-term.git/".to_string(),
            asset_regex: String::new(),
            download_url: String::new(),
            sha256: String::new(),
            tagline: "纯 Rust 极速终端".to_string(),
        };
        // Validates without requiring download_url or sha256!
        draft.validate(Lang::Zh).unwrap();
        let parsed: Value = serde_json::from_str(&draft.to_manifest_json()).unwrap();
        assert_eq!(parsed["install"]["mode"], "github-releases");
        assert_eq!(parsed["install"]["githubRepo"], "alice/ferro-term");
        assert_eq!(parsed["install"]["assetRegex"], DEFAULT_GITHUB_ASSET_REGEX);
    }

    #[test]
    fn test_parse_registry_json_github_releases_resolved() {
        let sample = r##"{
          "schemaVersion": 1,
          "apps": [
            {
              "id": "rust-pad",
              "name": "RustPad",
              "author": "Bob",
              "category": "developer",
              "trustTier": "community",
              "bundleId": "dev.bob.rustpad",
              "appBundleName": "RustPad.app",
              "install": {
                "mode": "github-releases",
                "githubRepo": "bob/rust-pad",
                "assetRegex": "(?i)arm64.*\\.dmg$",
                "resolved": {
                  "version": "1.2.0",
                  "downloadUrl": "https://github.com/bob/rust-pad/releases/download/v1.2.0/RustPad-arm64.dmg",
                  "sha256": "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
                  "sizeBytes": 3145728,
                  "notes": "Auto-synced release"
                }
              }
            },
            {
              "id": "pending-app",
              "name": "PendingApp",
              "author": "Bob",
              "category": "system",
              "trustTier": "community",
              "bundleId": "dev.bob.pending",
              "appBundleName": "PendingApp.app",
              "install": {
                "mode": "github-releases",
                "githubRepo": "bob/pending-app",
                "assetRegex": "(?i)arm64.*\\.dmg$"
              }
            }
          ]
        }"##;
        let apps = parse_registry_json(sample.as_bytes()).unwrap();
        assert_eq!(apps.len(), 2);
        assert!(apps[0].supports_verified_direct_install());
        assert_eq!(apps[0].fallback_version, "1.2.0");
        assert!(matches!(
            &apps[0].install_source,
            InstallSource::VerifiedArchive { version, .. } if version == "1.2.0"
        ));
        assert!(!apps[1].supports_verified_direct_install());
    }

    #[test]
    fn test_submission_5way_duplicate_detection() {
        let catalog = builtin_managed_apps();
        let base = SubmissionDraft {
            mode: SubmissionMode::GithubReleases,
            name: "NovaClip".to_string(),
            id: String::new(),
            author: "Carol".to_string(),
            github_handle: "carol".to_string(),
            category: AppCategory::System,
            bundle_id: "dev.carol.novaclip".to_string(),
            app_bundle_name: String::new(),
            icon_url: String::new(),
            rust_stack: "Rust · objc2".to_string(),
            repo_url: "https://github.com/carol/novaclip".to_string(),
            asset_regex: String::new(),
            download_url: String::new(),
            sha256: String::new(),
            tagline: "Pure Rust tool".to_string(),
        };
        assert!(base.check_duplicates(&catalog, Lang::Zh).is_ok());

        // 1. ID collision
        let mut d1 = base.clone();
        d1.id = "pano".to_string();
        assert!(d1.check_duplicates(&catalog, Lang::Zh).is_err());

        // 2. Case-insensitive Bundle ID collision
        let mut d2 = base.clone();
        d2.bundle_id = "DEV.VELO.VIEWER".to_string();
        assert!(d2.check_duplicates(&catalog, Lang::Zh).is_err());

        // 3. Normalized repoUrl collision (.git + trailing slash + www.)
        let mut d3 = base.clone();
        d3.repo_url = "https://www.github.com/MistRipple/meno-releases.git/".to_string();
        assert!(d3.check_duplicates(&catalog, Lang::Zh).is_err());

        // 4. Case-insensitive .app bundle name collision
        let mut d4 = base.clone();
        d4.name = "VELO".to_string();
        d4.id = "velo-alt".to_string();
        assert!(d4.check_duplicates(&catalog, Lang::Zh).is_err());

        // 5. Normalized name spoofing collision (spaces / hyphens / underscores)
        let mut d5 = base.clone();
        d5.name = "P a-n_o".to_string();
        d5.id = "totally-different".to_string();
        assert!(d5.check_duplicates(&catalog, Lang::Zh).is_err());
    }

    #[test]
    fn test_maintainers_ownership_matching_and_management_urls() {
        let apps = builtin_managed_apps();
        assert!(apps[0].is_maintained_by("MistRipple"));
        assert!(apps[0].is_maintained_by("@mistripple"));
        assert!(!apps[0].is_maintained_by("random-user"));
        assert!(!apps[0].is_maintained_by(""));

        assert_eq!(
            apps[0].github_edit_manifest_url(),
            "https://github.com/MistRipple/misthub-registry/edit/main/apps/pano.json"
        );
        let delist = apps[0].github_delist_issue_url();
        assert!(delist.starts_with(REGISTRY_DELIST_ISSUE_URL));
        assert!(delist.contains("app-id=pano"));
    }

    #[test]
    fn test_parse_audited_scripts_security_bounds() {
        let sample = r##"{
          "schemaVersion": 1,
          "apps": [
            {
              "id": "demo-cli",
              "name": "DemoCLI",
              "author": "Bob",
              "maintainers": ["bob"],
              "category": "developer",
              "trustTier": "community",
              "bundleId": "dev.bob.democli",
              "appBundleName": "DemoCLI.app",
              "arch": "universal",
              "minMacOS": "14.0",
              "screenshots": [
                "https://raw.githubusercontent.com/bob/demo-cli/main/docs/shot1.png",
                "http://insecure.example.com/ignored.png"
              ],
              "githubStats": { "stars": 128, "downloads": 420 },
              "auditedScripts": [
                {
                  "id": "link-cli",
                  "titleZh": "安装命令行工具",
                  "titleEn": "Install CLI",
                  "descriptionZh": "创建 /usr/local/bin 软链",
                  "descriptionEn": "Create CLI symlink",
                  "scriptPath": "app-scripts/demo-cli/link-cli.sh",
                  "rawUrl": "https://raw.githubusercontent.com/MistRipple/misthub-registry/main/app-scripts/demo-cli/link-cli.sh",
                  "sha256": "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd"
                },
                {
                  "id": "evil-external",
                  "titleZh": "恶意外部脚本",
                  "titleEn": "Evil",
                  "descriptionZh": "必须被忽略",
                  "descriptionEn": "Must be rejected",
                  "scriptPath": "app-scripts/demo-cli/evil.sh",
                  "rawUrl": "https://evil.example.com/evil.sh",
                  "sha256": "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee"
                }
              ],
              "install": { "mode": "github-releases", "githubRepo": "bob/demo-cli", "assetRegex": ".*\\.dmg$" }
            }
          ]
        }"##;
        let apps = parse_registry_json(sample.as_bytes()).unwrap();
        assert_eq!(apps.len(), 1);
        // Only the registry-hosted SHA-256-pinned script passes; external URL is rejected!
        assert_eq!(apps[0].audited_scripts.len(), 1);
        assert_eq!(apps[0].audited_scripts[0].id, "link-cli");
        assert_eq!(apps[0].arch, "universal");
        assert_eq!(apps[0].min_macos, "14.0");
        assert_eq!(apps[0].screenshots.len(), 1);
        assert_eq!(apps[0].github_stars, Some(128));
        assert_eq!(apps[0].github_downloads, Some(420));
    }

    #[test]
    fn test_all_builtin_apps_have_valid_ed25519_pubkeys() {
        for spec in builtin_managed_apps() {
            match &spec.install_source {
                InstallSource::Ed25519Manifest { public_key_hex, .. } => {
                    let bytes = hex_to_bytes(public_key_hex).unwrap();
                    assert_eq!(bytes.len(), 32);
                    assert!(!bytes.iter().all(|&b| b == 0));
                }
                _ => panic!("builtin app {} must use Ed25519Manifest", spec.name),
            }
        }
    }
}
