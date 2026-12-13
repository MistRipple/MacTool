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
    assert!(!apps[0].is_maintained_by("random-user"));
    assert!(!apps[0].is_maintained_by(""));

    assert_eq!(
        apps[0].github_edit_manifest_url(),
        "https://github.com/MistRipple/misthub-registry/edit/main/apps/demo-dock.json"
    );
    let delist = apps[0].github_delist_issue_url();
    assert!(delist.starts_with(REGISTRY_DELIST_ISSUE_URL));
    assert!(delist.contains("app-id=demo-dock"));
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
