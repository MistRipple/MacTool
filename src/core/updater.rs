use std::cmp::Ordering;
use std::path::Path;

use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Permanent CDN-backed GitHub Releases manifest URL (no REST API rate limits).
pub const LATEST_MANIFEST_URL: &str =
    "https://github.com/MistRipple/pano-releases/releases/latest/download/latest.json";

/// Public Releases page opened as fallback or for manual download.
pub const RELEASES_PAGE_URL: &str = "https://github.com/MistRipple/pano-releases/releases/latest";

/// Public Issue tracker URL for user bug reports & feedback.
pub const ISSUES_PAGE_URL: &str = "https://github.com/MistRipple/pano-releases/issues";

/// Strict URL prefix allowlist for verified update downloads.
pub const ALLOWED_DOWNLOAD_PREFIX: &str =
    "https://github.com/MistRipple/pano-releases/releases/download/";

/// Expected macOS bundle identifier of any extracted update bundle.
pub const EXPECTED_BUNDLE_ID: &str = "dev.pano.launcher";

/// Hard upper bound for downloaded update archive bytes (50 MiB).
pub const MAX_UPDATE_ARCHIVE_BYTES: usize = 50 * 1024 * 1024;

/// Homebrew upgrade command shown/copied for Homebrew Cask users.
pub const HOMEBREW_UPGRADE_CMD: &str =
    "brew upgrade --cask pano && xattr -dr com.apple.quarantine /Applications/Pano.app";

/// Embedded Ed25519 public key (32 bytes, lowercase hex) corresponding to
/// the offline release signing key (`~/.config/pano/update_signing.key`).
pub const UPDATE_PUBLIC_KEY_HEX: &str =
    "d84223bcc28431385fad1c1f972be048f150e8a2033591b09515a7b9fcdada92";

/// Signed JSON manifest published alongside each GitHub Release as `latest.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateManifest {
    pub version: String,
    pub build: u32,
    pub min_macos: String,
    pub arch: String,
    pub url: String,
    pub sha256: String,
    pub size: u64,
    pub notes: String,
    pub ed25519_sig: String,
}

impl UpdateManifest {
    pub fn from_json_bytes(raw: &[u8]) -> Result<Self, String> {
        let v: Value =
            serde_json::from_slice(raw).map_err(|e| format!("解析更新清单失败: {e}"))?;
        let obj = v
            .as_object()
            .ok_or_else(|| "更新清单格式无效：根节点必须为 JSON 对象".to_string())?;

        let req_str = |k: &str| -> Result<String, String> {
            obj.get(k)
                .and_then(Value::as_str)
                .map(ToString::to_string)
                .ok_or_else(|| format!("更新清单缺少必需字段: {k}"))
        };
        let req_u64 = |k: &str| -> Result<u64, String> {
            obj.get(k)
                .and_then(Value::as_u64)
                .ok_or_else(|| format!("更新清单缺少或无效的数值字段: {k}"))
        };

        let build_u64 = req_u64("build")?;
        let build =
            u32::try_from(build_u64).map_err(|_| "更新清单 build 字段超出范围".to_string())?;

        Ok(Self {
            version: req_str("version")?,
            build,
            min_macos: req_str("min_macos")?,
            arch: req_str("arch")?,
            url: req_str("url")?,
            sha256: req_str("sha256")?,
            size: req_u64("size")?,
            notes: obj
                .get("notes")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            ed25519_sig: req_str("ed25519_sig")?,
        })
    }

    pub fn to_pretty_json(&self) -> String {
        let val = json!({
            "version": self.version,
            "build": self.build,
            "min_macos": self.min_macos,
            "arch": self.arch,
            "url": self.url,
            "sha256": self.sha256,
            "size": self.size,
            "notes": self.notes,
            "ed25519_sig": self.ed25519_sig,
        });
        serde_json::to_string_pretty(&val).expect("serialize update manifest json")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallOrigin {
    /// Installed via Homebrew Cask (Caskroom metadata present for `pano`).
    Homebrew,
    /// Installed as a standalone writable `.app` bundle (e.g. DMG drag to `/Applications`).
    StandaloneWritable,
    /// Running from a read-only mount (e.g. `/Volumes/...`), App Translocation, or non-writable folder.
    ReadOnly,
    /// Running directly from `cargo run` / `target/` rather than a `.app` bundle.
    Development,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCheckOutcome {
    UpToDate {
        current_version: String,
    },
    UpdateAvailable {
        current_version: String,
        manifest: UpdateManifest,
    },
}

/// Canonical payload signed by Ed25519. Binds version, build, arch, download URL,
/// archive SHA-256, and exact byte length to prevent downgrade/swap/tampering attacks.
pub fn canonical_signing_payload(manifest: &UpdateManifest) -> String {
    format!(
        "pano-update-v1\nversion={}\nbuild={}\narch={}\nurl={}\nsha256={}\nsize={}\n",
        manifest.version.trim(),
        manifest.build,
        manifest.arch.trim(),
        manifest.url.trim(),
        manifest.sha256.trim().to_ascii_lowercase(),
        manifest.size
    )
}

/// Normalize Rust's `std::env::consts::ARCH` into macOS release naming (`arm64` / `x86_64`).
pub fn current_release_arch() -> &'static str {
    match std::env::consts::ARCH {
        "aarch64" => "arm64",
        other => other,
    }
}

/// Parse a dotted numeric version string such as `"0.1.4"` or `"v0.1.5"`.
pub fn parse_semver(raw: &str) -> Option<(u32, u32, u32)> {
    let clean = raw.trim().trim_start_matches('v').trim_start_matches('V');
    // Strip optional pre-release/build suffix for core comparison
    let core = clean.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major: u32 = parts.next()?.parse().ok()?;
    let minor: u32 = parts.next().unwrap_or("0").parse().ok()?;
    let patch: u32 = parts.next().unwrap_or("0").parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// Returns `true` if `candidate` is strictly newer than `current` (comparing semver first,
/// then falling back to `CFBundleVersion` build number if semvers match).
pub fn is_newer_version(
    current_version: &str,
    current_build: u32,
    candidate_version: &str,
    candidate_build: u32,
) -> bool {
    let Some(cur) = parse_semver(current_version) else {
        return false;
    };
    let Some(cand) = parse_semver(candidate_version) else {
        return false;
    };
    match cand.cmp(&cur) {
        Ordering::Greater => true,
        Ordering::Less => false,
        Ordering::Equal => candidate_build > current_build,
    }
}

/// Compute lowercase hex SHA-256 digest of a byte slice.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    bytes_to_hex(&digest)
}

pub fn bytes_to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn hex_to_bytes(hex: &str) -> Result<Vec<u8>, String> {
    let s = hex.trim();
    if !s.len().is_multiple_of(2) {
        return Err("无效的十六进制字符串长度".to_string());
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    let bytes = s.as_bytes();
    for pair in bytes.chunks_exact(2) {
        let hi = decode_hex_nibble(pair[0])?;
        let lo = decode_hex_nibble(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn decode_hex_nibble(b: u8) -> Result<u8, String> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err("十六进制字符串包含非法字符".to_string()),
    }
}

/// Validate manifest schema, URL allowlist, architecture match, and Ed25519 signature.
pub fn verify_manifest_with_pubkey(
    manifest: &UpdateManifest,
    public_key_hex: &str,
    expected_arch: &str,
) -> Result<(), String> {
    if parse_semver(&manifest.version).is_none() {
        return Err(format!("无效的版本号格式: {}", manifest.version));
    }
    if manifest.arch.trim() != expected_arch {
        return Err(format!(
            "更新包架构不匹配（需要 {expected_arch}，远端为 {}）",
            manifest.arch
        ));
    }
    if !manifest.url.starts_with(ALLOWED_DOWNLOAD_PREFIX) || !manifest.url.ends_with(".zip") {
        return Err("更新下载地址不在受信任的官方发布源范围内".to_string());
    }
    if manifest.size == 0 || manifest.size as usize > MAX_UPDATE_ARCHIVE_BYTES {
        return Err(format!("更新包大小异常（{} bytes）", manifest.size));
    }
    let sha_bytes = hex_to_bytes(&manifest.sha256)?;
    if sha_bytes.len() != 32 {
        return Err("更新清单中的 SHA-256 摘要长度无效".to_string());
    }

    let pk_bytes = hex_to_bytes(public_key_hex)?;
    let pk_arr: [u8; 32] = pk_bytes
        .try_into()
        .map_err(|_| "内置更新公钥长度无效".to_string())?;
    let verifying_key =
        VerifyingKey::from_bytes(&pk_arr).map_err(|e| format!("内置更新公钥无效: {e}"))?;

    let sig_bytes = hex_to_bytes(&manifest.ed25519_sig)?;
    let sig_arr: [u8; 64] = sig_bytes
        .try_into()
        .map_err(|_| "更新清单中的 Ed25519 签名长度无效".to_string())?;
    let signature = Signature::from_bytes(&sig_arr);

    let payload = canonical_signing_payload(manifest);
    verifying_key
        .verify(payload.as_bytes(), &signature)
        .map_err(|_| "更新清单数字签名校验失败，已中止更新".to_string())
}

/// Parse raw JSON bytes, verify Ed25519 signature & constraints, and compare against current version.
pub fn evaluate_manifest_json(
    raw_json: &[u8],
    current_version: &str,
    current_build: u32,
    public_key_hex: &str,
    expected_arch: &str,
) -> Result<UpdateCheckOutcome, String> {
    let manifest = UpdateManifest::from_json_bytes(raw_json)?;
    verify_manifest_with_pubkey(&manifest, public_key_hex, expected_arch)?;

    if is_newer_version(
        current_version,
        current_build,
        &manifest.version,
        manifest.build,
    ) {
        Ok(UpdateCheckOutcome::UpdateAvailable {
            current_version: current_version.to_string(),
            manifest,
        })
    } else {
        Ok(UpdateCheckOutcome::UpToDate {
            current_version: current_version.to_string(),
        })
    }
}

/// Verify downloaded archive bytes against the already-verified manifest.
pub fn verify_archive_bytes(bytes: &[u8], manifest: &UpdateManifest) -> Result<(), String> {
    if bytes.len() > MAX_UPDATE_ARCHIVE_BYTES {
        return Err("下载的更新包超出安全大小限制".to_string());
    }
    if bytes.len() as u64 != manifest.size {
        return Err(format!(
            "下载文件大小不匹配（预期 {} 字节，实际 {} 字节）",
            manifest.size,
            bytes.len()
        ));
    }
    let actual_sha = sha256_hex(bytes);
    if !actual_sha.eq_ignore_ascii_case(manifest.sha256.trim()) {
        return Err("更新包 SHA-256 校验失败，文件可能已损坏".to_string());
    }
    Ok(())
}

/// Classify how the running bundle was installed so the UI chooses the safest upgrade UX.
pub fn detect_install_origin(bundle_path: &Path) -> InstallOrigin {
    let is_app_bundle = bundle_path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
        && bundle_path.join("Contents/MacOS/pano").exists();
    if !is_app_bundle {
        return InstallOrigin::Development;
    }

    let path_str = bundle_path.to_string_lossy();
    // macOS Gatekeeper App Translocation or mounted read-only DMG volumes cannot be replaced in-place
    if path_str.contains("/AppTranslocation/") || path_str.starts_with("/Volumes/") {
        return InstallOrigin::ReadOnly;
    }

    // Check Homebrew Caskroom presence when running from /Applications/Pano.app or Caskroom
    let in_applications = bundle_path == Path::new("/Applications/Pano.app")
        || path_str.contains("/Caskroom/pano/");
    if in_applications
        && (Path::new("/opt/homebrew/Caskroom/pano").exists()
            || Path::new("/usr/local/Caskroom/pano").exists())
    {
        return InstallOrigin::Homebrew;
    }

    // Probe real filesystem writability of the parent directory
    if let Some(parent) = bundle_path.parent() {
        let probe = parent.join(format!(".pano-update-probe-{}", std::process::id()));
        if std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe)
            .is_ok()
        {
            let _ = std::fs::remove_file(&probe);
            return InstallOrigin::StandaloneWritable;
        }
    }

    InstallOrigin::ReadOnly
}

/// Formats download progress bytes into a clean localized status string (e.g. `"正在下载更新包… 1.2 MB / 2.0 MB (60%)"`).
pub fn format_download_progress(received: u64, total: u64) -> (f64, String) {
    let mb = 1024.0 * 1024.0;
    let recv_mb = received as f64 / mb;
    if total == 0 {
        return (0.0, format!("正在下载更新包… {recv_mb:.2} MB"));
    }
    let total_mb = total as f64 / mb;
    let pct = ((received as f64 / total as f64) * 100.0).clamp(0.0, 100.0);
    (
        pct,
        format!("正在下载更新包… {recv_mb:.2} MB / {total_mb:.2} MB ({pct:.0}%)"),
    )
}

/// Removes orphaned staging directories left behind by a prior crashed/power-lost update
/// (e.g. `.Pano.app.update-*`, leftover temp `pano-update-*`, and orphaned `.pano-backup.*`
/// when `target_app` itself is intact). Safe to call at the start of any update check.
pub fn cleanup_orphaned_staged_updates(target_app: &Path) {
    let is_app_bundle = target_app
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("app"));
    if is_app_bundle && let Some(parent) = target_app.parent() {
        let target_intact = target_app.join("Contents/MacOS/pano").is_file();
        if let Ok(entries) = std::fs::read_dir(parent) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let lower = name.to_string_lossy().to_ascii_lowercase();
                let is_orphan_stage = lower.starts_with(".pano.app.update-");
                let is_orphan_backup =
                    target_intact && lower.starts_with("pano.app.pano-backup.");
                if is_orphan_stage || is_orphan_backup {
                    let _ = std::fs::remove_dir_all(entry.path());
                }
            }
        }
    }

    if let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.to_string_lossy().starts_with("pano-update-") {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    fn sample_signed_manifest(version: &str, build: u32, payload: &[u8]) -> (UpdateManifest, String) {
        let secret = [42u8; 32];
        let signing_key = SigningKey::from_bytes(&secret);
        let pubkey_hex = bytes_to_hex(signing_key.verifying_key().as_bytes());
        let mut manifest = UpdateManifest {
            version: version.to_string(),
            build,
            min_macos: "13.0".to_string(),
            arch: "arm64".to_string(),
            url: format!(
                "https://github.com/MistRipple/pano-releases/releases/download/v{version}/Pano-v{version}-arm64.zip"
            ),
            sha256: sha256_hex(payload),
            size: payload.len() as u64,
            notes: "动效优化与问题修复".to_string(),
            ed25519_sig: String::new(),
        };
        let msg = canonical_signing_payload(&manifest);
        let sig = signing_key.sign(msg.as_bytes());
        manifest.ed25519_sig = bytes_to_hex(&sig.to_bytes());
        (manifest, pubkey_hex)
    }

    #[test]
    fn semver_and_build_comparison() {
        assert!(is_newer_version("0.1.4", 5, "0.1.5", 6));
        assert!(is_newer_version("0.1.4", 5, "0.2.0", 1));
        assert!(is_newer_version("0.1.4", 5, "1.0.0", 1));
        assert!(is_newer_version("0.1.4", 5, "0.1.4", 6));
        assert!(!is_newer_version("0.1.4", 5, "0.1.4", 5));
        assert!(!is_newer_version("0.1.4", 5, "0.1.3", 9));
        assert_eq!(parse_semver("v1.2.3"), Some((1, 2, 3)));
    }

    #[test]
    fn valid_manifest_verifies_and_detects_update() {
        let zip_bytes = b"PK\x03\x04dummy-pano-zip-payload";
        let (manifest, pubkey_hex) = sample_signed_manifest("0.1.5", 6, zip_bytes);
        let json = manifest.to_pretty_json().into_bytes();

        let outcome = evaluate_manifest_json(&json, "0.1.4", 5, &pubkey_hex, "arm64").unwrap();
        assert_eq!(
            outcome,
            UpdateCheckOutcome::UpdateAvailable {
                current_version: "0.1.4".to_string(),
                manifest: manifest.clone(),
            }
        );
        verify_archive_bytes(zip_bytes, &manifest).unwrap();
    }

    #[test]
    fn tampered_manifest_or_archive_is_rejected() {
        let zip_bytes = b"PK\x03\x04real-payload";
        let (mut manifest, pubkey_hex) = sample_signed_manifest("0.1.5", 6, zip_bytes);

        // Tamper URL after signing
        manifest.url =
            "https://github.com/MistRipple/pano-releases/releases/download/v0.1.5/evil.zip"
                .to_string();
        let err = verify_manifest_with_pubkey(&manifest, &pubkey_hex, "arm64").unwrap_err();
        assert!(err.contains("数字签名校验失败"));

        // Tamper archive bytes against valid manifest
        let (valid_manifest, _) = sample_signed_manifest("0.1.5", 6, zip_bytes);
        let bad_bytes = b"PK\x03\x04fake-payload";
        let err = verify_archive_bytes(bad_bytes, &valid_manifest).unwrap_err();
        assert!(err.contains("SHA-256"));
    }

    #[test]
    fn embedded_public_key_is_valid_non_zero_ed25519_key() {
        let bytes = hex_to_bytes(UPDATE_PUBLIC_KEY_HEX).expect("valid hex pubkey");
        let arr: [u8; 32] = bytes.try_into().expect("32-byte pubkey");
        assert_ne!(
            arr, [0u8; 32],
            "embedded public key must not be placeholder zeros"
        );
        VerifyingKey::from_bytes(&arr).expect("valid Ed25519 verifying key");
    }

    #[test]
    fn untrusted_download_domain_is_rejected() {
        let zip_bytes = b"PK\x03\x04test";
        let (mut manifest, pubkey_hex) = sample_signed_manifest("0.1.5", 6, zip_bytes);
        manifest.url = "https://evil.example.com/Pano-v0.1.5-arm64.zip".to_string();
        let err = verify_manifest_with_pubkey(&manifest, &pubkey_hex, "arm64").unwrap_err();
        assert!(err.contains("受信任"));
    }

    #[test]
    fn cleanup_removes_only_orphaned_update_artifacts() {
        let root = std::env::temp_dir().join(format!(
            "pano-cleanup-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let app = root.join("Pano.app");
        let other_app = root.join("Other.app");
        let orphan_stage_upper = root.join(".Pano.app.update-123-456");
        let orphan_stage_lower = root.join(".pano.app.update-789-012");
        let orphan_backup = root.join("Pano.app.pano-backup.999");

        std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        std::fs::write(app.join("Contents/MacOS/pano"), b"bin").unwrap();
        std::fs::create_dir_all(&other_app).unwrap();
        std::fs::create_dir_all(&orphan_stage_upper).unwrap();
        std::fs::create_dir_all(&orphan_stage_lower).unwrap();
        std::fs::create_dir_all(&orphan_backup).unwrap();

        cleanup_orphaned_staged_updates(&app);

        assert!(app.exists(), "active Pano.app must remain untouched");
        assert!(other_app.exists(), "unrelated apps must remain untouched");
        assert!(!orphan_stage_upper.exists(), "orphan .Pano.app.update-* must be removed");
        assert!(!orphan_stage_lower.exists(), "orphan .pano.app.update-* must be removed");
        assert!(!orphan_backup.exists(), "orphan backup must be removed when Pano.app is intact");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn download_progress_formatting_clamps_and_formats_mb() {
        let (pct0, text0) = format_download_progress(0, 2 * 1024 * 1024);
        assert_eq!(pct0, 0.0);
        assert!(text0.contains("0.00 MB / 2.00 MB (0%)"));

        let (pct50, text50) = format_download_progress(1024 * 1024, 2 * 1024 * 1024);
        assert!((pct50 - 50.0).abs() < 0.01);
        assert!(text50.contains("1.00 MB / 2.00 MB (50%)"));

        let (pct_over, text_over) = format_download_progress(3 * 1024 * 1024, 2 * 1024 * 1024);
        assert_eq!(pct_over, 100.0);
        assert!(text_over.contains("(100%)"));

        let (pct_unknown, text_unknown) = format_download_progress(512 * 1024, 0);
        assert_eq!(pct_unknown, 0.0);
        assert!(text_unknown.contains("0.50 MB"));
    }
}
