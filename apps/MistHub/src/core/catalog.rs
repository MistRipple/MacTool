pub const FEATURED_PICKS_LIMIT: usize = 6;

pub fn unix_now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Computes an objective freshness + popularity score for store curation (higher = ranked earlier).
pub fn curation_score(
    spec: &ManagedAppSpec,
    now_unix_secs: i64,
    official_parity_bonus: u64,
) -> u64 {
    let recency: u64 = spec
        .latest_released_at
        .as_deref()
        .and_then(iso8601_utc_to_unix_secs)
        .map_or(0, |ts| {
            let age_days = ((now_unix_secs - ts).max(0)) / 86_400;
            if age_days <= 7 {
                320u64.saturating_sub((age_days as u64) * 10)
            } else if age_days <= 30 {
                240u64.saturating_sub(((age_days - 7) as u64) * 3)
            } else if age_days <= 90 {
                150u64.saturating_sub((age_days - 30) as u64)
            } else if age_days <= 180 {
                60
            } else {
                0
            }
        });
    let stars = spec.github_stars.unwrap_or(0);
    let downloads = spec.github_downloads.unwrap_or(0);
    let pop_stars = ((stars as f64 + 1.0).log10() * 80.0).round() as u64;
    let pop_dl = ((downloads as f64 + 1.0).log10() * 45.0).round() as u64;
    let screenshots_bonus = if spec.screenshots.is_empty() { 0 } else { 30 };
    let official_bonus = if matches!(spec.trust_tier, AppTrustTier::Official) {
        official_parity_bonus
    } else {
        0
    };
    recency + pop_stars + pop_dl + screenshots_bonus + official_bonus
}

/// Splits `catalog` into `(featured_picks, explore_more)` indices for the Discover page.
///
/// - Only host-compatible apps can enter `featured_picks` (up to `FEATURED_PICKS_LIMIT`).
/// - Explicit `featuredRank` entries from `misthub-registry` come first in ascending order.
/// - Remaining slots interleave top-scored Official and Community apps so both ecosystems
///   stay balanced without client-side hardcoding.
/// - `explore_more` holds the rest sorted by host compatibility, freshness + popularity, then id.
pub fn curate_featured_sections(
    catalog: &[ManagedAppSpec],
    now_unix_secs: i64,
) -> (Vec<usize>, Vec<usize>) {
    let mut featured: Vec<usize> = Vec::with_capacity(FEATURED_PICKS_LIMIT);
    let mut picked = vec![false; catalog.len()];

    // 1. Explicit editorial picks from misthub-registry (`featuredRank`)
    let mut ranked: Vec<(u32, usize)> = catalog
        .iter()
        .enumerate()
        .filter_map(|(i, s)| {
            if s.is_supported_on_host() {
                s.featured_rank.map(|r| (r, i))
            } else {
                None
            }
        })
        .collect();
    ranked.sort_by(|&(ra, ia), &(rb, ib)| {
        ra.cmp(&rb)
            .then_with(|| catalog[ia].id.cmp(&catalog[ib].id))
    });
    for (_, idx) in ranked.into_iter().take(FEATURED_PICKS_LIMIT) {
        featured.push(idx);
        picked[idx] = true;
    }

    // 2. Auto-fill remaining featured slots with balanced Official + Community highlights
    let mut official_pool: Vec<usize> = catalog
        .iter()
        .enumerate()
        .filter(|&(i, s)| {
            !picked[i] && s.is_supported_on_host() && matches!(s.trust_tier, AppTrustTier::Official)
        })
        .map(|(i, _)| i)
        .collect();
    let mut community_pool: Vec<usize> = catalog
        .iter()
        .enumerate()
        .filter(|&(i, s)| {
            !picked[i]
                && s.is_supported_on_host()
                && matches!(s.trust_tier, AppTrustTier::Community)
        })
        .map(|(i, _)| i)
        .collect();

    let cmp_desc = |a: &usize, b: &usize| {
        curation_score(&catalog[*b], now_unix_secs, 0)
            .cmp(&curation_score(&catalog[*a], now_unix_secs, 0))
            .then_with(|| catalog[*a].id.cmp(&catalog[*b].id))
    };
    official_pool.sort_by(cmp_desc);
    community_pool.sort_by(cmp_desc);

    let mut off_picked = featured
        .iter()
        .filter(|&&i| matches!(catalog[i].trust_tier, AppTrustTier::Official))
        .count();
    let mut comm_picked = featured.len() - off_picked;
    let mut off_iter = official_pool.into_iter();
    let mut comm_iter = community_pool.into_iter();

    while featured.len() < FEATURED_PICKS_LIMIT {
        let prefer_official = off_picked <= comm_picked;
        let next = if prefer_official {
            off_iter
                .next()
                .map(|i| (i, true))
                .or_else(|| comm_iter.next().map(|i| (i, false)))
        } else {
            comm_iter
                .next()
                .map(|i| (i, false))
                .or_else(|| off_iter.next().map(|i| (i, true)))
        };
        let Some((idx, is_off)) = next else {
            break;
        };
        featured.push(idx);
        picked[idx] = true;
        if is_off {
            off_picked += 1;
        } else {
            comm_picked += 1;
        }
    }

    // 3. Remaining apps ordered by compatibility -> freshness+popularity -> id
    let mut explore: Vec<usize> = (0..catalog.len()).filter(|&i| !picked[i]).collect();
    explore.sort_by(|&a, &b| {
        catalog[b]
            .is_supported_on_host()
            .cmp(&catalog[a].is_supported_on_host())
            .then_with(|| {
                curation_score(&catalog[b], now_unix_secs, 280).cmp(&curation_score(
                    &catalog[a],
                    now_unix_secs,
                    280,
                ))
            })
            .then_with(|| catalog[a].id.cmp(&catalog[b].id))
    });

    (featured, explore)
}

/// Orders category / search indices by host compatibility, editorial rank, and freshness+heat.
pub fn sort_catalog_indices(indices: &mut [usize], catalog: &[ManagedAppSpec], now_unix_secs: i64) {
    indices.sort_by(|&a, &b| {
        catalog[b]
            .is_supported_on_host()
            .cmp(&catalog[a].is_supported_on_host())
            .then_with(|| {
                catalog[a]
                    .featured_rank
                    .unwrap_or(u32::MAX)
                    .cmp(&catalog[b].featured_rank.unwrap_or(u32::MAX))
            })
            .then_with(|| {
                curation_score(&catalog[b], now_unix_secs, 280).cmp(&curation_score(
                    &catalog[a],
                    now_unix_secs,
                    280,
                ))
            })
            .then_with(|| catalog[a].id.cmp(&catalog[b].id))
    });
}

#[cfg(test)]
mod tests;

use std::path::PathBuf;

use serde_json::{Value, json};

use crate::core::Lang;
use crate::core::updater::{
    UpdateManifest, current_release_arch, detect_archive_format, hex_to_bytes, is_newer_version,
};

pub const WEBSITE_HOME_URL: &str = "https://qulangya.com";
pub const GITHUB_ORG_URL: &str = "https://github.com/MistRipple";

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
    pub post_install_prompt: bool,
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

/// A single architecture-specific verified archive resolved from upstream GitHub Releases.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedArchiveAsset {
    pub arch: String,
    pub version: String,
    pub download_url: String,
    pub sha256: String,
    pub size_bytes: Option<u64>,
    pub notes: Option<String>,
}

/// Platform compatibility state of a listed app on the user's current Mac.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlatformSupport {
    Supported,
    UnsupportedArch {
        host_arch: String,
        available_arches: Vec<String>,
    },
    UnsupportedOs {
        min_macos: String,
    },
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
    /// Per-architecture SHA-256-pinned archives (e.g. separate `arm64` and `x86_64` GitHub Release assets).
    MultiArchArchive { variants: Vec<VerifiedArchiveAsset> },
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
    pub accent_hex: String,
    pub icon_url: String,
    pub screenshots: Vec<String>,
    pub github_stars: Option<u64>,
    pub github_downloads: Option<u64>,
    pub latest_released_at: Option<String>,
    pub featured_rank: Option<u32>,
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

impl ManagedAppSpec {
    pub fn supports_verified_direct_install(&self) -> bool {
        !matches!(self.install_source, InstallSource::ExternalOnly)
    }

    /// Returns the distinct architectures actually available for installation.
    pub fn available_arches(&self) -> Vec<String> {
        match &self.install_source {
            InstallSource::MultiArchArchive { variants } => {
                let mut out = Vec::new();
                for v in variants {
                    if !out.iter().any(|a| a == &v.arch) {
                        out.push(v.arch.clone());
                    }
                }
                out
            }
            _ => vec![self.arch.clone()],
        }
    }

    /// Resolves the verified archive matching `host_arch` (exact match first, then `universal`).
    pub fn resolved_archive_for(&self, host_arch: &str) -> Option<VerifiedArchiveAsset> {
        match &self.install_source {
            InstallSource::MultiArchArchive { variants } => variants
                .iter()
                .find(|v| v.arch == host_arch)
                .or_else(|| variants.iter().find(|v| v.arch == "universal"))
                .cloned(),
            InstallSource::VerifiedArchive {
                version,
                download_url,
                sha256,
                size_bytes,
                notes,
            } => mistkit::bundle::macho::supports(&self.arch, host_arch).then(|| {
                VerifiedArchiveAsset {
                    arch: self.arch.clone(),
                    version: version.clone(),
                    download_url: download_url.clone(),
                    sha256: sha256.clone(),
                    size_bytes: *size_bytes,
                    notes: notes.clone(),
                }
            }),
            _ => None,
        }
    }

    /// Evaluates whether this app can be installed on `host_arch` given `os_supported`.
    pub fn check_platform_support_with_os(
        &self,
        host_arch: &str,
        os_supported: bool,
    ) -> PlatformSupport {
        let available = self.available_arches();
        let arch_ok = match &self.install_source {
            InstallSource::MultiArchArchive { .. } => {
                self.resolved_archive_for(host_arch).is_some()
            }
            _ => mistkit::bundle::macho::supports(&self.arch, host_arch),
        };
        if !arch_ok {
            return PlatformSupport::UnsupportedArch {
                host_arch: host_arch.to_string(),
                available_arches: available,
            };
        }
        if !os_supported {
            return PlatformSupport::UnsupportedOs {
                min_macos: self.min_macos.clone(),
            };
        }
        PlatformSupport::Supported
    }

    /// Evaluates whether this app is compatible with `host_arch` and the running macOS version.
    pub fn check_platform_support(&self, host_arch: &str) -> PlatformSupport {
        let os_ok = mistkit::bundle::platform(host_arch, &self.min_macos).is_ok();
        self.check_platform_support_with_os(host_arch, os_ok)
    }

    /// Convenience check for the current host Mac.
    pub fn is_supported_on_host(&self) -> bool {
        matches!(
            self.check_platform_support(current_release_arch()),
            PlatformSupport::Supported
        )
    }

    /// Human-readable architecture label for the Detail Spec Bar.
    pub fn arch_display_label(&self, lang: Lang) -> String {
        let arches = self.available_arches();
        let has_uni = arches.iter().any(|a| a == "universal");
        let has_arm = arches.iter().any(|a| a == "arm64");
        let has_x64 = arches.iter().any(|a| a == "x86_64");
        if has_uni {
            "Universal".to_string()
        } else if has_arm && has_x64 {
            "Apple + Intel".to_string()
        } else if has_arm {
            lang.pick("仅 Apple 芯片", "Apple Silicon").to_string()
        } else if has_x64 {
            lang.pick("仅 Intel 芯片", "Intel Only").to_string()
        } else {
            self.arch.clone()
        }
    }

    /// Concise disabled-button label when this app cannot be installed on the current Mac.
    pub fn unsupported_button_label(&self, lang: Lang) -> Option<String> {
        self.unsupported_button_label_for(current_release_arch(), lang)
    }

    pub fn unsupported_button_label_for(&self, host_arch: &str, lang: Lang) -> Option<String> {
        let os_ok = mistkit::bundle::platform(host_arch, &self.min_macos).is_ok();
        self.unsupported_button_label_from(
            &self.check_platform_support_with_os(host_arch, os_ok),
            lang,
        )
    }

    pub fn unsupported_button_label_from(
        &self,
        support: &PlatformSupport,
        lang: Lang,
    ) -> Option<String> {
        match support {
            PlatformSupport::Supported => None,
            PlatformSupport::UnsupportedArch {
                available_arches, ..
            } => {
                let only_arm = available_arches.len() == 1 && available_arches[0] == "arm64";
                let only_x64 = available_arches.len() == 1 && available_arches[0] == "x86_64";
                Some(if only_arm {
                    lang.pick("仅支持 M 芯片", "Apple Silicon").to_string()
                } else if only_x64 {
                    lang.pick("仅支持 Intel", "Intel Only").to_string()
                } else {
                    lang.pick("不支持当前芯片", "Unsupported").to_string()
                })
            }
            PlatformSupport::UnsupportedOs { min_macos } => Some(match lang {
                Lang::Zh => format!("需 macOS {min_macos}+"),
                Lang::En => format!("macOS {min_macos}+"),
            }),
        }
    }

    /// Detailed user-facing explanation shown in tooltips and detail banners when unsupported.
    pub fn unsupported_reason(&self, lang: Lang) -> Option<String> {
        let host = current_release_arch();
        let support = self.check_platform_support(host);
        self.unsupported_reason_from(&support, lang)
    }

    pub fn unsupported_reason_from(&self, support: &PlatformSupport, lang: Lang) -> Option<String> {
        match support {
            PlatformSupport::Supported => None,
            PlatformSupport::UnsupportedArch {
                host_arch,
                available_arches,
            } => {
                let host_label = if host_arch == "arm64" {
                    lang.pick("Apple 芯片", "Apple Silicon")
                } else {
                    lang.pick("Intel 芯片", "Intel")
                };
                let only_arm = available_arches.len() == 1 && available_arches[0] == "arm64";
                let only_x64 = available_arches.len() == 1 && available_arches[0] == "x86_64";
                Some(if only_arm {
                    match lang {
                        Lang::Zh => format!("仅提供 Apple 芯片版，当前为 {host_label} Mac"),
                        Lang::En => format!("Apple Silicon only; this Mac uses {host_label}"),
                    }
                } else if only_x64 {
                    match lang {
                        Lang::Zh => format!("仅提供 Intel 版，当前为 {host_label} Mac"),
                        Lang::En => format!("Intel only; this Mac uses {host_label}"),
                    }
                } else {
                    match lang {
                        Lang::Zh => format!("暂无适配当前 {host_label} Mac 的安装包"),
                        Lang::En => format!("No release available for this {host_label} Mac"),
                    }
                })
            }
            PlatformSupport::UnsupportedOs { min_macos } => Some(match lang {
                Lang::Zh => format!("需要 macOS {min_macos} 或更高版本"),
                Lang::En => format!("Requires macOS {min_macos} or later"),
            }),
        }
    }

    /// Compact release date (`YYYY-MM-DD`) extracted from `latest_released_at` (ISO-8601).
    pub fn release_date_ymd(&self) -> Option<&str> {
        let raw = self.latest_released_at.as_deref()?.trim();
        let date = raw.get(..10)?;
        let bytes = date.as_bytes();
        if bytes.len() == 10
            && bytes[4] == b'-'
            && bytes[7] == b'-'
            && bytes[0..4].iter().all(u8::is_ascii_digit)
            && bytes[5..7].iter().all(u8::is_ascii_digit)
            && bytes[8..10].iter().all(u8::is_ascii_digit)
        {
            Some(date)
        } else {
            None
        }
    }

    /// Formats `latest_released_at` with date + human-friendly age for the Detail Information table.
    pub fn release_date_detail_label(&self, lang: Lang) -> Option<String> {
        let ymd = self.release_date_ymd()?;
        let age_days = self
            .latest_released_at
            .as_deref()
            .and_then(iso8601_utc_to_unix_secs)
            .and_then(|ts| {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .ok()?
                    .as_secs() as i64;
                Some(((now - ts).max(0)) / 86_400)
            });
        Some(match age_days {
            Some(0) => match lang {
                Lang::Zh => format!("{ymd}（今天）"),
                Lang::En => format!("{ymd} (Today)"),
            },
            Some(1) => match lang {
                Lang::Zh => format!("{ymd}（昨天）"),
                Lang::En => format!("{ymd} (Yesterday)"),
            },
            Some(d) if d < 30 => match lang {
                Lang::Zh => format!("{ymd}（{d} 天前）"),
                Lang::En => format!("{ymd} ({d}d ago)"),
            },
            Some(d) if d < 365 => {
                let months = d / 30;
                match lang {
                    Lang::Zh => format!("{ymd}（{months} 个月前）"),
                    Lang::En => format!("{ymd} ({months}mo ago)"),
                }
            }
            _ => ymd.to_string(),
        })
    }

    /// Returns true if `github_handle` (with or without leading `@`) is the repository owner
    /// (or declared author when the project is not hosted on GitHub) of this app.
    pub fn is_authored_by(&self, github_handle: &str) -> bool {
        let clean = github_handle.trim().trim_start_matches('@');
        if clean.is_empty() {
            return false;
        }
        if let Some(owner_repo) = extract_github_owner_repo(&self.repo_url)
            && let Some((owner, _)) = owner_repo.split_once('/')
        {
            return owner.eq_ignore_ascii_case(clean);
        }
        self.author
            .trim()
            .trim_start_matches('@')
            .eq_ignore_ascii_case(clean)
    }

    /// Returns true if `github_handle` (with or without leading `@`) is authorized to maintain
    /// this app's registry manifest (`maintainers` list, or repo owner if list is empty).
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
        if self.maintainers.is_empty() {
            return self.is_authored_by(clean);
        }
        false
    }

    /// True if any of `handles` owns this app's source repository / authorship.
    pub fn is_owned_work_of(&self, handles: &[String]) -> bool {
        handles.iter().any(|h| self.is_authored_by(h))
    }

    /// True if the user maintains this community listing in the registry without being its author.
    pub fn is_curated_by_only(&self, handles: &[String]) -> bool {
        !self.is_owned_work_of(handles) && handles.iter().any(|h| self.is_maintained_by(h))
    }

    /// Resolves a crisp, visually balanced sRGB accent color for Spotlight ceramic washes.
    /// Falls back to a category-matched tint when `accent_hex` is missing or too low-saturation
    /// (e.g. near-black charcoal `#1F2937`).
    pub fn accent_rgb(&self) -> (f64, f64, f64) {
        if let Some((r, g, b)) = parse_hex_rgb(&self.accent_hex) {
            let max = r.max(g).max(b);
            let min = r.min(g).min(b);
            let lum = 0.2126 * r + 0.7152 * g + 0.0722 * b;
            if (max - min) >= 0.14 && (0.12..=0.88).contains(&lum) {
                return (r, g, b);
            }
        }
        match self.category {
            AppCategory::System => (0.0, 0.478, 1.0),
            AppCategory::Media => (0.055, 0.647, 0.914),
            AppCategory::Developer => (0.388, 0.400, 0.945),
        }
    }

    /// Up to 2 concise capability/highlight chip labels for Direction C Spotlight cards.
    pub fn spotlight_chips(&self, remote: Option<&RemoteReleaseInfo>, lang: Lang) -> Vec<String> {
        let mut chips: Vec<String> = Vec::new();
        let parts: Vec<&str> = self
            .rust_stack
            .split(['·', ',', '/'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();

        if matches!(self.trust_tier, AppTrustTier::Official) {
            chips.push("Pure Rust".to_string());
            if let Some(tech) = parts.iter().find(|&&p| !p.eq_ignore_ascii_case("Rust")) {
                let compact = if tech.to_ascii_lowercase().contains("finder") {
                    lang.pick("Finder 扩展", "Finder Sync").to_string()
                } else {
                    (*tech).to_string()
                };
                chips.push(compact);
            }
        } else {
            if parts.len() >= 2 && parts[0].eq_ignore_ascii_case("Rust") {
                let joined = format!("Rust · {}", parts[1]);
                if joined.chars().count() <= 16 {
                    chips.push(joined);
                } else {
                    chips.push(parts[1].to_string());
                }
            } else if let Some(&first) = parts.first() {
                chips.push(first.to_string());
            }

            let downloads = remote
                .and_then(|r| r.downloads)
                .or(self.github_downloads)
                .filter(|&d| d >= 10_000);
            if let Some(d) = downloads {
                let dl = crate::core::format_downloads_compact(d, lang);
                chips.push(match lang {
                    Lang::Zh => format!("{dl} 下载"),
                    Lang::En => format!("{dl} DL"),
                });
            } else if let Some(&extra) = parts.get(2)
                && chips.len() < 2
            {
                chips.push(extra.to_string());
            }
        }

        chips.truncate(2);
        chips
    }

    pub fn author_url(&self) -> String {
        if let Some(owner_repo) = extract_github_owner_repo(&self.repo_url)
            && let Some((owner, _)) = owner_repo.split_once('/')
        {
            return format!("https://github.com/{owner}");
        }
        if !self.website_url.is_empty() {
            self.website_url.clone()
        } else {
            self.repo_url.clone()
        }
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
    pub has_quarantine: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppStatus {
    NotInstalled,
    Unknown,
    UpToDate,
    UpdateAvailable { latest_version: String },
}

/// Parses an ISO-8601 UTC timestamp (`YYYY-MM-DDTHH:MM:SSZ` or `YYYY-MM-DD`) into Unix seconds.
pub fn iso8601_utc_to_unix_secs(raw: &str) -> Option<i64> {
    let s = raw.trim();
    let year: i64 = s.get(0..4)?.parse().ok()?;
    if s.as_bytes().get(4) != Some(&b'-') || s.as_bytes().get(7) != Some(&b'-') {
        return None;
    }
    let month: u32 = s.get(5..7)?.parse().ok()?;
    let day: u32 = s.get(8..10)?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let (hour, min, sec) = if s.len() >= 19
        && matches!(s.as_bytes()[10], b'T' | b' ')
        && s.as_bytes()[13] == b':'
        && s.as_bytes()[16] == b':'
    {
        (
            s.get(11..13)?.parse::<i64>().ok()?,
            s.get(14..16)?.parse::<i64>().ok()?,
            s.get(17..19)?.parse::<i64>().ok()?,
        )
    } else {
        (0, 0, 0)
    };
    // Howard Hinnant civil-from-days inverse algorithm (exact for Gregorian calendar)
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = month as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + (day as u64) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + (doe as i64) - 719_468;
    Some(days * 86_400 + hour * 3600 + min * 60 + sec)
}

pub fn evaluate_app_status(
    local: Option<&LocalAppInfo>,
    remote: Option<&RemoteReleaseInfo>,
) -> AppStatus {
    let Some(local) = local else {
        return AppStatus::NotInstalled;
    };

    let (latest_ver, latest_build) = match remote {
        Some(r) => (r.version.as_str(), r.build),
        None => return AppStatus::Unknown,
    };

    if is_newer_version(&local.version, local.build, latest_ver, latest_build) {
        AppStatus::UpdateAvailable {
            latest_version: latest_ver.to_string(),
        }
    } else {
        AppStatus::UpToDate
    }
}

pub const REGISTRY_AUDITED_SCRIPT_PREFIX: &str =
    "https://raw.githubusercontent.com/MistRipple/misthub-registry/main/app-scripts/";

fn parse_hex_rgb(raw: &str) -> Option<(f64, f64, f64)> {
    let hex = raw.trim().trim_start_matches('#');
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()? as f64 / 255.0;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()? as f64 / 255.0;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()? as f64 / 255.0;
    Some((r, g, b))
}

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
            post_install_prompt: obj
                .get("postInstallPrompt")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        });
    }
    out
}

pub const ALLOWED_RESIDUAL_LIBRARY_SUBDIRS: &[&str] = &[
    "Application Support",
    "Preferences",
    "Caches",
    "Saved Application State",
    "Containers",
    "Group Containers",
    "LaunchAgents",
    "Logs",
];

/// Validates that a residual uninstall path points strictly to an app-owned item inside
/// an allowlisted `~/Library/<subdir>/<item>` (never `Library/` itself, never sensitive
/// folders like `Keychains`/`Mail`/`Safari`, never traversal or empty segments).
pub fn is_safe_residual_path(raw: &str) -> bool {
    let p = raw.trim();
    if p.is_empty() || p.starts_with('/') || p.ends_with('/') || p.contains('\\') {
        return false;
    }
    let parts: Vec<&str> = p.split('/').collect();
    if parts.len() < 3 || parts[0] != "Library" {
        return false;
    }
    if !ALLOWED_RESIDUAL_LIBRARY_SUBDIRS.contains(&parts[1]) {
        return false;
    }
    !parts
        .iter()
        .any(|seg| seg.is_empty() || *seg == "." || *seg == "..")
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
                    .filter(|p| is_safe_residual_path(p))
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();

        let fallback_version =
            get_str("fallbackVersion").unwrap_or_else(|| match &install_source {
                InstallSource::VerifiedArchive { version, .. } => version.clone(),
                InstallSource::MultiArchArchive { variants } => variants
                    .first()
                    .map(|v| v.version.clone())
                    .unwrap_or_else(|| "0.1.0".to_string()),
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
        let latest_released_at = get_str("latestReleasedAt").or_else(|| {
            let inst = obj.get("install")?.as_object()?;
            let extract_ts = |m: &serde_json::Map<String, Value>| {
                m.get("publishedAt")
                    .or_else(|| m.get("syncedAt"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
            };
            if let Some(by_arch) = inst.get("resolvedByArch").and_then(Value::as_object) {
                for key in ["arm64", "x86_64", "universal"] {
                    if let Some(m) = by_arch.get(key).and_then(Value::as_object)
                        && let Some(ts) = extract_ts(m)
                    {
                        return Some(ts);
                    }
                }
            }
            inst.get("resolved")
                .and_then(Value::as_object)
                .and_then(extract_ts)
        });

        let featured_rank = obj
            .get("featuredRank")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .filter(|&v| (1..=999).contains(&v));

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
            accent_hex: get_str("accentHex").unwrap_or_default(),
            icon_url: get_str("iconUrl").unwrap_or_default(),
            screenshots,
            github_stars,
            github_downloads,
            latest_released_at,
            featured_rank,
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

fn parse_resolved_archive_entry(
    arch: &str,
    resolved: &serde_json::Map<String, Value>,
) -> Option<VerifiedArchiveAsset> {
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
        Some(VerifiedArchiveAsset {
            arch: arch.to_string(),
            version,
            download_url,
            sha256,
            size_bytes,
            notes,
        })
    } else {
        None
    }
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
            // Resolved periodically by misthub-registry CI into `install.resolvedByArch`
            // (for split arm64/x86_64 releases) or `install.resolved` (single/universal asset).
            if let Some(by_arch) = obj.get("resolvedByArch").and_then(Value::as_object) {
                let mut variants = Vec::new();
                for arch_key in ["arm64", "x86_64", "universal"] {
                    if let Some(entry_obj) = by_arch.get(arch_key).and_then(Value::as_object)
                        && let Some(asset) = parse_resolved_archive_entry(arch_key, entry_obj)
                    {
                        variants.push(asset);
                    }
                }
                if !variants.is_empty() {
                    return InstallSource::MultiArchArchive { variants };
                }
            }
            let Some(resolved) = obj.get("resolved").and_then(Value::as_object) else {
                return InstallSource::ExternalOnly;
            };
            if let Some(asset) = parse_resolved_archive_entry("", resolved) {
                InstallSource::VerifiedArchive {
                    version: asset.version,
                    download_url: asset.download_url,
                    sha256: asset.sha256,
                    size_bytes: asset.size_bytes,
                    notes: asset.notes,
                }
            } else {
                InstallSource::ExternalOnly
            }
        }
        _ => InstallSource::ExternalOnly,
    }
}

// ---------------------------------------------------------------------------
// Interactive Developer Submission Helpers (5-Way Dedupe + Zero-Maintenance Sync)
// ---------------------------------------------------------------------------

pub const DEFAULT_GITHUB_ASSET_REGEX: &str = r"(?i)(arm64|aarch64|x86_64|universal).*\.(dmg|zip)$";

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
                .pick(
                    "请填写应用名称（至少 2 个字符）",
                    "Please enter an app name",
                )
                .to_string());
        }
        if self.author.trim().is_empty() {
            return Err(lang
                .pick(
                    "请填写开发者或组织名称",
                    "Please enter the author or org name",
                )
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
                let gh_repo =
                    extract_github_owner_repo(&repo).unwrap_or_else(|| format!("{author}/{id}"));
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
                    format!("{repo}/releases/download/v0.1.0/{name}-v0.1.0-universal.dmg")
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
            "arch": ({ let name=self.download_url.to_ascii_lowercase(); if name.contains("x86_64") {"x86_64"}else if name.contains("arm64")||name.contains("aarch64"){"arm64"}else{"universal"} }),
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

    pub fn build_github_issue_title(&self) -> String {
        let id = self.normalized_id();
        format!("[Submit] {} ({})", self.name.trim(), id)
    }

    pub fn build_github_issue_body(&self) -> String {
        let id = self.normalized_id();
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
            SubmissionMode::GithubReleases => "（自动追踪模式，由注册表 CI 自动计算）",
            _ => self.sha256.trim(),
        };
        let maintainer = self.effective_maintainer_handle();
        let manifest_json = self.to_manifest_json();

        format!(
            "### 更新获取方式\n\n{mode_opt}\n\n### 应用名称\n\n{}\n\n### 应用 ID\n\n`{id}`\n\n### 商店分类\n\n{cat_opt}\n\n### 开发者 / 组织\n\n{}\n\n### 维护者 GitHub 账号\n\n@{maintainer}\n\n### 仓库或主页链接\n\n{}\n\n### Bundle ID\n\n`{}`\n\n### Rust 技术栈\n\n{}\n\n### 资产正则 / 安装包或清单链接\n\n`{dl_field}`\n\n### SHA-256 / Ed25519 公钥\n\n`{sha_field}`\n\n### 生成的注册表清单 (`apps/{id}.json`)\n\n```json\n{manifest_json}\n```\n\n---\n_Submitted directly from MistHub macOS client._",
            self.name.trim(),
            self.author.trim(),
            self.repo_url.trim(),
            self.bundle_id.trim(),
            self.rust_stack.trim(),
        )
    }

    pub fn build_github_pr_title(&self) -> String {
        let id = self.normalized_id();
        format!("feat(registry): add {} ({})", self.name.trim(), id)
    }

    pub fn build_github_pr_body(&self) -> String {
        let id = self.normalized_id();
        let maintainer = self.effective_maintainer_handle();
        format!(
            "Add **{}** (`{id}`) to the MistHub registry.\n\n- **Author**: {}\n- **Maintainer**: @{maintainer}\n- **Bundle ID**: `{}`\n- **Repository**: {}\n- **Rust Stack**: {}\n- **Manifest**: `apps/{id}.json`\n\n---\n_Created directly from MistHub macOS client._",
            self.name.trim(),
            self.author.trim(),
            self.bundle_id.trim(),
            self.repo_url.trim(),
            self.rust_stack.trim(),
        )
    }

    pub fn build_github_issue_url(&self) -> String {
        let id = self.normalized_id();
        let title = self.build_github_issue_title();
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
