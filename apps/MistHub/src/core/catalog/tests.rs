use super::*;

fn sample_registry_catalog() -> Vec<ManagedAppSpec> {
    let sample = r##"{
          "schemaVersion": 1,
          "apps": [
            {
              "id": "demo-dock",
              "name": "DemoDock",
              "author": "AcmeOrg",
              "maintainers": ["AcmeOrg"],
              "category": "system",
              "trustTier": "official",
              "license": "Free",
              "rustStack": "Rust · objc2",
              "bundleId": "dev.acme.demodock",
              "appBundleName": "DemoDock.app",
              "taglineZh": "演示启动器",
              "taglineEn": "Demo Launcher",
              "summaryZh": "简介",
              "summaryEn": "Summary",
              "residencyZh": "轻量",
              "residencyEn": "Light",
              "homepageUrl": "https://example.com/demodock",
              "repoUrl": "https://github.com/AcmeOrg/demo-dock",
              "releasesUrl": "https://github.com/AcmeOrg/demo-dock/releases/latest",
              "fallbackVersion": "0.1.7",
              "install": {
                "mode": "ed25519-manifest",
                "manifestUrl": "https://github.com/AcmeOrg/demo-dock/releases/latest/download/latest.json",
                "signingPrefix": "demodock-update-v1",
                "ed25519PublicKey": "1111111111111111111111111111111111111111111111111111111111111111",
                "allowedDownloadPrefixes": ["https://github.com/AcmeOrg/demo-dock/releases/download/"]
              },
              "residualPaths": ["Library/Application Support/DemoDock", "../escape-ignored"]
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
            },
            {
              "id": "swift-note",
              "name": "SwiftNote",
              "author": "Bob",
              "category": "media",
              "trustTier": "community",
              "license": "MIT",
              "rustStack": "Rust · ImageIO",
              "bundleId": "dev.bob.swiftnote",
              "appBundleName": "SwiftNote.app",
              "repoUrl": "https://github.com/bob/swift-note",
              "releasesUrl": "https://github.com/bob/swift-note/releases/latest",
              "fallbackVersion": "0.2.0",
              "install": {
                "mode": "verified-archive",
                "version": "0.2.0",
                "downloadUrl": "https://github.com/bob/swift-note/releases/download/v0.2.0/SwiftNote-arm64.zip",
                "sha256": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
              }
            }
          ]
        }"##;
    parse_registry_json(sample.as_bytes()).unwrap()
}

#[test]
fn test_parse_registry_json_both_install_modes() {
    let apps = sample_registry_catalog();
    assert_eq!(apps.len(), 3);
    assert_eq!(
        apps[0].residual_paths,
        vec!["Library/Application Support/DemoDock"]
    );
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
        download_url: "https://github.com/alice/ferro-term/releases/download/v0.1.0/FerroTerm.dmg"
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
fn test_parse_multi_arch_and_platform_support_gating() {
    let sample = r##"{
          "schemaVersion": 1,
          "apps": [
            {
              "id": "zed-demo",
              "name": "ZedDemo",
              "author": "Zed",
              "category": "developer",
              "trustTier": "community",
              "bundleId": "dev.zed.Zed",
              "appBundleName": "Zed.app",
              "minMacOS": "13.0",
              "arch": "multi",
              "install": {
                "mode": "github-releases",
                "githubRepo": "zed-industries/zed",
                "assetRegex": "(?i)^Zed-(aarch64|x86_64)\\.dmg$",
                "resolvedByArch": {
                  "arm64": {
                    "version": "1.33.0",
                    "downloadUrl": "https://github.com/zed-industries/zed/releases/download/v1.33.0/Zed-aarch64.dmg",
                    "sha256": "1111111111111111111111111111111111111111111111111111111111111111",
                    "sizeBytes": 96000000
                  },
                  "x86_64": {
                    "version": "1.33.0",
                    "downloadUrl": "https://github.com/zed-industries/zed/releases/download/v1.33.0/Zed-x86_64.dmg",
                    "sha256": "2222222222222222222222222222222222222222222222222222222222222222",
                    "sizeBytes": 105000000
                  }
                }
              }
            },
            {
              "id": "arm-only",
              "name": "ArmOnly",
              "author": "Dev",
              "category": "developer",
              "trustTier": "community",
              "bundleId": "dev.example.armonly",
              "appBundleName": "ArmOnly.app",
              "minMacOS": "14.0",
              "arch": "multi",
              "install": {
                "mode": "github-releases",
                "githubRepo": "example/arm-only",
                "assetRegex": "(?i)aarch64\\.dmg$",
                "resolvedByArch": {
                  "arm64": {
                    "version": "0.9.0",
                    "downloadUrl": "https://github.com/example/arm-only/releases/download/v0.9.0/ArmOnly-aarch64.dmg",
                    "sha256": "3333333333333333333333333333333333333333333333333333333333333333",
                    "sizeBytes": 12000000
                  }
                }
              }
            },
            {
              "id": "intel-only",
              "name": "IntelOnly",
              "author": "Dev",
              "category": "system",
              "trustTier": "community",
              "bundleId": "dev.example.intelonly",
              "appBundleName": "IntelOnly.app",
              "minMacOS": "13.0",
              "arch": "x86_64",
              "install": {
                "mode": "verified-archive",
                "version": "1.0.0",
                "downloadUrl": "https://github.com/example/intel-only/releases/download/v1.0.0/IntelOnly-x86_64.dmg",
                "sha256": "4444444444444444444444444444444444444444444444444444444444444444"
              }
            }
          ]
        }"##;
    let apps = parse_registry_json(sample.as_bytes()).unwrap();
    assert_eq!(apps.len(), 3);

    // 1. Dual split-arch resolves distinct packages for arm64 and x86_64
    let zed = &apps[0];
    assert_eq!(zed.arch_display_label(Lang::Zh), "Apple + Intel");
    assert_eq!(
        zed.resolved_archive_for("arm64").unwrap().sha256,
        "1".repeat(64)
    );
    assert_eq!(
        zed.resolved_archive_for("x86_64").unwrap().sha256,
        "2".repeat(64)
    );
    assert_eq!(
        zed.check_platform_support_with_os("arm64", true),
        PlatformSupport::Supported
    );
    assert_eq!(
        zed.check_platform_support_with_os("x86_64", true),
        PlatformSupport::Supported
    );

    // 2. arm64-only multi-arch app is supported on arm64, disabled on Intel, and blocks old macOS
    let arm_only = &apps[1];
    assert_eq!(arm_only.arch_display_label(Lang::Zh), "仅 Apple 芯片");
    assert!(arm_only.resolved_archive_for("arm64").is_some());
    assert!(arm_only.resolved_archive_for("x86_64").is_none());
    let intel_res = arm_only.check_platform_support_with_os("x86_64", true);
    assert!(matches!(intel_res, PlatformSupport::UnsupportedArch { .. }));
    assert_eq!(
        arm_only
            .unsupported_button_label_from(&intel_res, Lang::Zh)
            .as_deref(),
        Some("仅支持 M 芯片")
    );
    let old_os = arm_only.check_platform_support_with_os("arm64", false);
    assert!(matches!(old_os, PlatformSupport::UnsupportedOs { .. }));
    assert_eq!(
        arm_only
            .unsupported_button_label_from(&old_os, Lang::Zh)
            .as_deref(),
        Some("需 macOS 14.0+")
    );

    // 3. Intel-only single-arch app is strictly disabled on Apple Silicon (no Rosetta fallback)
    let intel_only = &apps[2];
    assert_eq!(intel_only.arch_display_label(Lang::Zh), "仅 Intel 芯片");
    let arm_res = intel_only.check_platform_support_with_os("arm64", true);
    assert!(matches!(arm_res, PlatformSupport::UnsupportedArch { .. }));
    assert_eq!(
        intel_only
            .unsupported_button_label_from(&arm_res, Lang::Zh)
            .as_deref(),
        Some("仅支持 Intel")
    );
    assert!(intel_only.resolved_archive_for("arm64").is_none());
    assert!(intel_only.resolved_archive_for("x86_64").is_some());
}

#[test]
fn test_release_date_parsing_and_formatting() {
    assert_eq!(iso8601_utc_to_unix_secs("1970-01-01T00:00:00Z"), Some(0));
    assert_eq!(
        iso8601_utc_to_unix_secs("2026-12-29T00:00:00Z"),
        Some(1_798_502_400)
    );
    assert_eq!(iso8601_utc_to_unix_secs("not-a-date"), None);

    let sample = r##"{
          "schemaVersion": 1,
          "apps": [
            {
              "id": "dated-app",
              "name": "DatedApp",
              "author": "Dev",
              "category": "developer",
              "trustTier": "community",
              "bundleId": "dev.example.dated",
              "appBundleName": "DatedApp.app",
              "latestReleasedAt": "2026-12-16T15:35:35Z",
              "install": {
                "mode": "verified-archive",
                "version": "1.0.0",
                "downloadUrl": "https://github.com/example/dated/releases/download/v1.0.0/Dated-universal.dmg",
                "sha256": "5555555555555555555555555555555555555555555555555555555555555555"
              }
            }
          ]
        }"##;
    let apps = parse_registry_json(sample.as_bytes()).unwrap();
    assert_eq!(apps[0].release_date_ymd(), Some("2026-12-16"));
    let detail = apps[0].release_date_detail_label(Lang::Zh).unwrap();
    assert!(detail.starts_with("2026-12-16"));
}

#[test]
fn test_submission_5way_duplicate_detection() {
    let catalog = sample_registry_catalog();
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
    d1.id = "demo-dock".to_string();
    assert!(d1.check_duplicates(&catalog, Lang::Zh).is_err());

    // 2. Case-insensitive Bundle ID collision
    let mut d2 = base.clone();
    d2.bundle_id = "DEV.ALICE.FERROTERM".to_string();
    assert!(d2.check_duplicates(&catalog, Lang::Zh).is_err());

    // 3. Normalized repoUrl collision (.git + trailing slash + www.)
    let mut d3 = base.clone();
    d3.repo_url = "https://www.github.com/bob/swift-note.git/".to_string();
    assert!(d3.check_duplicates(&catalog, Lang::Zh).is_err());

    // 4. Case-insensitive .app bundle name collision
    let mut d4 = base.clone();
    d4.name = "FERROTERM".to_string();
    d4.id = "ferroterm-alt".to_string();
    assert!(d4.check_duplicates(&catalog, Lang::Zh).is_err());

    // 5. Normalized name spoofing collision (spaces / hyphens / underscores)
    let mut d5 = base.clone();
    d5.name = "D e-m_o D o c k".to_string();
    d5.id = "totally-different".to_string();
    assert!(d5.check_duplicates(&catalog, Lang::Zh).is_err());
}

#[test]
fn test_maintainers_ownership_matching_and_management_urls() {
    let apps = sample_registry_catalog();
    assert!(apps[0].is_maintained_by("AcmeOrg"));
    assert!(apps[0].is_maintained_by("@acmeorg"));
    assert!(apps[0].is_authored_by("AcmeOrg"));
    assert!(apps[0].is_owned_work_of(&["acmeorg".to_string()]));
    assert!(!apps[0].is_curated_by_only(&["acmeorg".to_string()]));
    assert!(!apps[0].is_maintained_by("random-user"));
    assert!(!apps[0].is_maintained_by(""));

    // Community app maintained by registry org must NOT be classified as the org's own work.
    let mut curated = apps[0].clone();
    curated.author = "l0ng-ai".to_string();
    curated.repo_url = "https://github.com/l0ng-ai/openidea".to_string();
    curated.maintainers = vec!["mistripple".to_string()];
    let org_handles = vec!["MistRipple".to_string()];
    let author_handles = vec!["l0ng-ai".to_string()];
    assert!(!curated.is_owned_work_of(&org_handles));
    assert!(curated.is_curated_by_only(&org_handles));
    assert!(curated.is_owned_work_of(&author_handles));
    assert!(!curated.is_curated_by_only(&author_handles));

    assert_eq!(
        apps[0].github_edit_manifest_url(),
        "https://github.com/MistRipple/misthub-registry/edit/main/apps/demo-dock.json"
    );
    let delist = apps[0].github_delist_issue_url();
    assert!(delist.starts_with(REGISTRY_DELIST_ISSUE_URL));
    assert!(delist.contains("app-id=demo-dock"));
}

#[test]
fn test_accent_rgb_and_spotlight_chips() {
    let mut app = sample_registry_catalog().remove(0);
    app.accent_hex = "#0EA5E9".to_string();
    let (r, g, b) = app.accent_rgb();
    assert!((r - 14.0 / 255.0).abs() < 1e-3);
    assert!((g - 165.0 / 255.0).abs() < 1e-3);
    assert!((b - 233.0 / 255.0).abs() < 1e-3);

    // Charcoal/low-saturation hex falls back to a crisp category accent.
    app.accent_hex = "#1F2937".to_string();
    app.category = AppCategory::Developer;
    let (dr, _, db) = app.accent_rgb();
    assert!(db > dr);

    app.trust_tier = AppTrustTier::Official;
    app.rust_stack = "Rust · ScreenCaptureKit · Vision".to_string();
    assert_eq!(
        app.spotlight_chips(None, Lang::Zh),
        vec!["Pure Rust".to_string(), "ScreenCaptureKit".to_string()]
    );

    app.trust_tier = AppTrustTier::Community;
    app.rust_stack = "Rust · Tauri".to_string();
    app.github_downloads = Some(1_487_000);
    assert_eq!(
        app.spotlight_chips(None, Lang::Zh),
        vec!["Rust · Tauri".to_string(), "148.7万+ 下载".to_string()]
    );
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
                  "sha256": "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd",
                  "postInstallPrompt": true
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
    assert!(apps[0].audited_scripts[0].post_install_prompt);
    assert_eq!(apps[0].arch, "universal");
    assert_eq!(apps[0].min_macos, "14.0");
    assert_eq!(apps[0].screenshots.len(), 1);
    assert_eq!(apps[0].github_stars, Some(128));
    assert_eq!(apps[0].github_downloads, Some(420));
}

#[test]
fn test_residual_path_strict_allowlist() {
    assert!(is_safe_residual_path("Library/Application Support/DemoApp"));
    assert!(is_safe_residual_path(
        "Library/Preferences/dev.demo.app.plist"
    ));
    assert!(is_safe_residual_path("Library/Caches/dev.demo.app"));
    assert!(is_safe_residual_path("Library/Containers/dev.demo.ext"));
    assert!(is_safe_residual_path("Library/LaunchAgents/dev.demo.plist"));
    assert!(is_safe_residual_path(
        "Library/Saved Application State/dev.demo.savedState"
    ));

    // Must reject top-level directories, sensitive folders, and traversal
    assert!(!is_safe_residual_path("Library/"));
    assert!(!is_safe_residual_path("Library/Application Support"));
    assert!(!is_safe_residual_path("Library/Application Support/"));
    assert!(!is_safe_residual_path(
        "Library/Keychains/login.keychain-db"
    ));
    assert!(!is_safe_residual_path("Library/Mail/V10"));
    assert!(!is_safe_residual_path("Library/Safari/Bookmarks.plist"));
    assert!(!is_safe_residual_path("Library/Caches/../Keychains"));
    assert!(!is_safe_residual_path("/Library/Caches/demo"));
}

#[test]
fn test_featured_curation_balances_official_community_respects_rank_and_chip_support() {
    let other_arch = if cfg!(target_arch = "aarch64") {
        "x86_64"
    } else {
        "arm64"
    };
    let sample = format!(
        r#"{{
          "schemaVersion": 1,
          "apps": [
            {{
              "id": "alpha-off", "name": "Alpha", "author": "MistRipple", "category": "system",
              "trustTier": "official", "bundleId": "dev.a.app", "appBundleName": "A.app",
              "arch": "universal", "latestReleasedAt": "2026-12-20T00:00:00Z",
              "githubStats": {{ "stars": 2, "downloads": 120 }},
              "install": {{ "mode": "verified-archive", "downloadUrl": "https://example.com/a.zip", "sha256": "1111111111111111111111111111111111111111111111111111111111111111", "version": "1.0.0" }}
            }},
            {{
              "id": "zeta-off", "name": "Zeta", "author": "MistRipple", "category": "system",
              "trustTier": "official", "bundleId": "dev.z.app", "appBundleName": "Z.app",
              "arch": "universal", "latestReleasedAt": "2026-12-29T00:00:00Z",
              "githubStats": {{ "stars": 5, "downloads": 300 }},
              "install": {{ "mode": "verified-archive", "downloadUrl": "https://example.com/z.zip", "sha256": "2222222222222222222222222222222222222222222222222222222222222222", "version": "1.1.0" }}
            }},
            {{
              "id": "old-comm", "name": "OldComm", "author": "Old", "category": "developer",
              "trustTier": "community", "bundleId": "org.old.app", "appBundleName": "Old.app",
              "arch": "universal", "latestReleasedAt": "2025-01-01T00:00:00Z",
              "githubStats": {{ "stars": 1000, "downloads": 5000 }},
              "install": {{ "mode": "verified-archive", "downloadUrl": "https://example.com/o.zip", "sha256": "3333333333333333333333333333333333333333333333333333333333333333", "version": "1.0.0" }}
            }},
            {{
              "id": "zed-hot", "name": "ZedHot", "author": "Zed", "category": "developer",
              "trustTier": "community", "bundleId": "dev.zed.hot", "appBundleName": "Zed.app",
              "arch": "universal", "latestReleasedAt": "2026-12-28T00:00:00Z",
              "githubStats": {{ "stars": 90000, "downloads": 2000000 }},
              "install": {{ "mode": "verified-archive", "downloadUrl": "https://example.com/zh.zip", "sha256": "4444444444444444444444444444444444444444444444444444444444444444", "version": "1.0.0" }}
            }},
            {{
              "id": "pinned-pick", "name": "Pinned", "author": "Indie", "category": "developer",
              "trustTier": "community", "bundleId": "org.pin.app", "appBundleName": "Pin.app",
              "arch": "universal", "featuredRank": 1, "latestReleasedAt": "2026-12-24T00:00:00Z",
              "githubStats": {{ "stars": 500, "downloads": 1000 }},
              "install": {{ "mode": "verified-archive", "downloadUrl": "https://example.com/p.zip", "sha256": "5555555555555555555555555555555555555555555555555555555555555555", "version": "1.0.0" }}
            }},
            {{
              "id": "wrong-arch", "name": "WrongArch", "author": "Other", "category": "developer",
              "trustTier": "community", "bundleId": "org.wrong.app", "appBundleName": "Wrong.app",
              "arch": "{other_arch}", "featuredRank": 1, "latestReleasedAt": "2026-12-29T00:00:00Z",
              "githubStats": {{ "stars": 999999, "downloads": 9999999 }},
              "install": {{ "mode": "verified-archive", "downloadUrl": "https://example.com/w.zip", "sha256": "6666666666666666666666666666666666666666666666666666666666666666", "version": "1.0.0" }}
            }}
          ]
        }}"#
    );
    let apps = parse_registry_json(sample.as_bytes()).unwrap();
    let now = iso8601_utc_to_unix_secs("2026-12-29T12:00:00Z").unwrap();
    let (featured, explore) = curate_featured_sections(&apps, now);
    let feat_ids: Vec<&str> = featured.iter().map(|&i| apps[i].id.as_str()).collect();
    let exp_ids: Vec<&str> = explore.iter().map(|&i| apps[i].id.as_str()).collect();

    // 1. Editorial `featuredRank: 1` (pinned-pick) leads Featured & Hero Top 3
    assert_eq!(feat_ids[0], "pinned-pick");
    // 2. Host-incompatible app is NEVER placed in Featured Picks, even with featuredRank=1 & 999k stars
    assert!(!feat_ids.contains(&"wrong-arch"));
    assert_eq!(exp_ids.last(), Some(&"wrong-arch"));
    // 3. Fresher/higher-scoring Official (`zeta-off`) beats alphabetical `alpha-off`,
    //    and hot community (`zed-hot`) beats stale `old-comm`
    let pos_zeta = feat_ids.iter().position(|&id| id == "zeta-off").unwrap();
    let pos_alpha = feat_ids.iter().position(|&id| id == "alpha-off").unwrap();
    assert!(pos_zeta < pos_alpha);
    let pos_zed = feat_ids.iter().position(|&id| id == "zed-hot").unwrap();
    let pos_old = feat_ids.iter().position(|&id| id == "old-comm").unwrap();
    assert!(pos_zed < pos_old);
}
