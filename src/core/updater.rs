use std::cmp::Ordering;
use std::fmt;
use std::path::Path;

use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Permanent CDN-backed GitHub Releases manifest URL (no REST API rate limits).
pub const LATEST_MANIFEST_URL: &str =
    "https://github.com/MistRipple/velo-releases/releases/latest/download/latest.json";

/// Public Releases page opened as fallback or for manual download.
pub const RELEASES_PAGE_URL: &str = "https://github.com/MistRipple/velo-releases/releases/latest";

/// Public Issue tracker chooser URL for quick bug reports.
pub const ISSUES_PAGE_URL: &str = "https://github.com/MistRipple/velo-releases/issues/new/choose";

/// Strict URL prefix allowlist for verified update downloads.
pub const ALLOWED_DOWNLOAD_PREFIX: &str =
    "https://github.com/MistRipple/velo-releases/releases/download/";

/// Expected macOS bundle identifier of any extracted update bundle.
pub const EXPECTED_BUNDLE_ID: &str = "dev.velo.viewer";

/// Hard upper bound for downloaded update archive bytes (50 MiB).
pub const MAX_UPDATE_ARCHIVE_BYTES: usize = 50 * 1024 * 1024;

/// Homebrew upgrade command shown/copied for Homebrew Cask users.
pub const HOMEBREW_UPGRADE_CMD: &str =
    "brew upgrade --cask velo && xattr -dr com.apple.quarantine /Applications/Velo.app";

/// Embedded Ed25519 public key (32 bytes, lowercase hex) corresponding to
/// the offline release signing key (`~/.config/velo/update_signing.key`).
pub const UPDATE_PUBLIC_KEY_HEX: &str =
    "b1686d7d4e141115fc9670b5276a2d751e71f2829a80cdf1a1b381ba7d59e272";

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

/// Typed manifest/archive verification errors with native bilingual formatting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdaterError {
    JsonParse(String),
    InvalidRoot,
    MissingField(&'static str),
    InvalidNumber(&'static str),
    BuildOverflow,
    InvalidHexLength,
    InvalidHexChar,
    InvalidVersion(String),
    ArchMismatch { expected: String, actual: String },
    UntrustedUrl,
    InvalidSize(u64),
    InvalidSha256Length,
    InvalidPubKey(String),
    InvalidSignatureLength,
    InvalidSignature,
    ArchiveTooLarge,
    ArchiveSizeMismatch { expected: u64, actual: usize },
    Sha256Mismatch,
}

impl UpdaterError {
    pub fn localized(&self, en: bool) -> String {
        match self {
            Self::JsonParse(e) if en => format!("Failed to parse update manifest: {e}"),
            Self::JsonParse(e) => format!("解析更新清单失败: {e}"),
            Self::InvalidRoot if en => "Invalid manifest: root must be a JSON object".to_string(),
            Self::InvalidRoot => "更新清单格式无效：根节点必须为 JSON 对象".to_string(),
            Self::MissingField(k) if en => format!("Manifest missing required field: {k}"),
            Self::MissingField(k) => format!("更新清单缺少必需字段: {k}"),
            Self::InvalidNumber(k) if en => format!("Manifest invalid numeric field: {k}"),
            Self::InvalidNumber(k) => format!("更新清单缺少或无效的数值字段: {k}"),
            Self::BuildOverflow if en => "Manifest build number out of range".to_string(),
            Self::BuildOverflow => "更新清单 build 字段超出范围".to_string(),
            Self::InvalidHexLength if en => "Invalid hexadecimal string length".to_string(),
            Self::InvalidHexLength => "无效的十六进制字符串长度".to_string(),
            Self::InvalidHexChar if en => "Hexadecimal string contains invalid characters".to_string(),
            Self::InvalidHexChar => "十六进制字符串包含非法字符".to_string(),
            Self::InvalidVersion(v) if en => format!("Invalid version format: {v}"),
            Self::InvalidVersion(v) => format!("无效的版本号格式: {v}"),
            Self::ArchMismatch { expected, actual } if en => {
                format!("Architecture mismatch (expected {expected}, got {actual})")
            }
            Self::ArchMismatch { expected, actual } => {
                format!("更新包架构不匹配（需要 {expected}，远端为 {actual}）")
            }
            Self::UntrustedUrl if en => {
                "Update download URL is outside the trusted official release origin".to_string()
            }
            Self::UntrustedUrl => "更新下载地址不在受信任的官方发布源范围内".to_string(),
            Self::InvalidSize(sz) if en => format!("Invalid update archive size ({sz} bytes)"),
            Self::InvalidSize(sz) => format!("更新包大小异常（{sz} bytes）"),
            Self::InvalidSha256Length if en => "Invalid SHA-256 digest length in manifest".to_string(),
            Self::InvalidSha256Length => "更新清单中的 SHA-256 摘要长度无效".to_string(),
            Self::InvalidPubKey(e) if en => format!("Invalid embedded public key: {e}"),
            Self::InvalidPubKey(e) => format!("内置更新公钥无效: {e}"),
            Self::InvalidSignatureLength if en => "Invalid Ed25519 signature length in manifest".to_string(),
            Self::InvalidSignatureLength => "更新清单中的 Ed25519 签名长度无效".to_string(),
            Self::InvalidSignature if en => {
                "Ed25519 digital signature verification failed; update aborted".to_string()
            }
            Self::InvalidSignature => "更新清单数字签名校验失败，已中止更新".to_string(),
            Self::ArchiveTooLarge if en => "Downloaded update exceeds safety size limit".to_string(),
            Self::ArchiveTooLarge => "下载的更新包超出安全大小限制".to_string(),
            Self::ArchiveSizeMismatch { expected, actual } if en => {
                format!("Downloaded size mismatch (expected {expected} bytes, got {actual} bytes)")
            }
            Self::ArchiveSizeMismatch { expected, actual } => {
                format!("下载文件大小不匹配（预期 {expected} 字节，实际 {actual} 字节）")
            }
            Self::Sha256Mismatch if en => {
                "SHA-256 checksum mismatch; downloaded archive may be corrupted".to_string()
            }
            Self::Sha256Mismatch => "更新包 SHA-256 校验失败，文件可能已损坏".to_string(),
        }
    }
}

impl fmt::Display for UpdaterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.localized(true))
    }
}

impl UpdateManifest {
    pub fn from_json_bytes(raw: &[u8]) -> Result<Self, UpdaterError> {
        let v: Value =
            serde_json::from_slice(raw).map_err(|e| UpdaterError::JsonParse(e.to_string()))?;
        let obj = v.as_object().ok_or(UpdaterError::InvalidRoot)?;

        let req_str = |k: &'static str| -> Result<String, UpdaterError> {
            obj.get(k)
                .and_then(Value::as_str)
                .map(ToString::to_string)
                .ok_or(UpdaterError::MissingField(k))
        };
        let req_u64 = |k: &'static str| -> Result<u64, UpdaterError> {
            obj.get(k)
                .and_then(Value::as_u64)
                .ok_or(UpdaterError::InvalidNumber(k))
        };

        let build_u64 = req_u64("build")?;
        let build = u32::try_from(build_u64).map_err(|_| UpdaterError::BuildOverflow)?;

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
    /// Installed via Homebrew Cask (Caskroom metadata present for `velo`).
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
        "velo-update-v1\nversion={}\nbuild={}\narch={}\nurl={}\nsha256={}\nsize={}\n",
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

/// Parse a dotted numeric version string such as `"0.1.2"` or `"v0.1.3"`.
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

pub fn hex_to_bytes(hex: &str) -> Result<Vec<u8>, UpdaterError> {
    let s = hex.trim();
    if !s.len().is_multiple_of(2) {
        return Err(UpdaterError::InvalidHexLength);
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

fn decode_hex_nibble(b: u8) -> Result<u8, UpdaterError> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(UpdaterError::InvalidHexChar),
    }
}

/// Validate manifest schema, URL allowlist, architecture match, and Ed25519 signature.
pub fn verify_manifest_with_pubkey(
    manifest: &UpdateManifest,
    public_key_hex: &str,
    expected_arch: &str,
) -> Result<(), UpdaterError> {
    if parse_semver(&manifest.version).is_none() {
        return Err(UpdaterError::InvalidVersion(manifest.version.clone()));
    }
    if manifest.arch.trim() != expected_arch {
        return Err(UpdaterError::ArchMismatch {
            expected: expected_arch.to_string(),
            actual: manifest.arch.clone(),
        });
    }
    if !manifest.url.starts_with(ALLOWED_DOWNLOAD_PREFIX) || !manifest.url.ends_with(".zip") {
        return Err(UpdaterError::UntrustedUrl);
    }
    if manifest.size == 0 || manifest.size as usize > MAX_UPDATE_ARCHIVE_BYTES {
        return Err(UpdaterError::InvalidSize(manifest.size));
    }
    let sha_bytes = hex_to_bytes(&manifest.sha256)?;
    if sha_bytes.len() != 32 {
        return Err(UpdaterError::InvalidSha256Length);
    }

    let pk_bytes = hex_to_bytes(public_key_hex)?;
    let pk_arr: [u8; 32] = pk_bytes
        .try_into()
        .map_err(|_| UpdaterError::InvalidPubKey("length != 32".to_string()))?;
    let verifying_key = VerifyingKey::from_bytes(&pk_arr)
        .map_err(|e| UpdaterError::InvalidPubKey(e.to_string()))?;

    let sig_bytes = hex_to_bytes(&manifest.ed25519_sig)?;
    let sig_arr: [u8; 64] = sig_bytes
        .try_into()
        .map_err(|_| UpdaterError::InvalidSignatureLength)?;
    let signature = Signature::from_bytes(&sig_arr);

    let payload = canonical_signing_payload(manifest);
    verifying_key
        .verify(payload.as_bytes(), &signature)
        .map_err(|_| UpdaterError::InvalidSignature)
}

/// Parse raw JSON bytes, verify Ed25519 signature & constraints, and compare against current version.
pub fn evaluate_manifest_json(
    raw_json: &[u8],
    current_version: &str,
    current_build: u32,
    public_key_hex: &str,
    expected_arch: &str,
) -> Result<UpdateCheckOutcome, UpdaterError> {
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
pub fn verify_archive_bytes(bytes: &[u8], manifest: &UpdateManifest) -> Result<(), UpdaterError> {
    if bytes.len() > MAX_UPDATE_ARCHIVE_BYTES {
        return Err(UpdaterError::ArchiveTooLarge);
    }
    if bytes.len() as u64 != manifest.size {
        return Err(UpdaterError::ArchiveSizeMismatch {
            expected: manifest.size,
            actual: bytes.len(),
        });
    }
    let actual_sha = sha256_hex(bytes);
    if !actual_sha.eq_ignore_ascii_case(manifest.sha256.trim()) {
        return Err(UpdaterError::Sha256Mismatch);
    }
    Ok(())
}

/// Classify how the running bundle was installed so the UI chooses the safest upgrade UX.
pub fn detect_install_origin(bundle_path: &Path) -> InstallOrigin {
    let is_app_bundle = bundle_path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
        && bundle_path.join("Contents/MacOS/velo").exists();
    if !is_app_bundle {
        return InstallOrigin::Development;
    }

    let path_str = bundle_path.to_string_lossy();
    // macOS Gatekeeper App Translocation or mounted read-only DMG volumes cannot be replaced in-place
    if path_str.contains("/AppTranslocation/") || path_str.starts_with("/Volumes/") {
        return InstallOrigin::ReadOnly;
    }

    // Check Homebrew Caskroom presence when running from /Applications/Velo.app or Caskroom
    let in_applications = bundle_path == Path::new("/Applications/Velo.app")
        || path_str.contains("/Caskroom/velo/");
    if in_applications
        && (Path::new("/opt/homebrew/Caskroom/velo").exists()
            || Path::new("/usr/local/Caskroom/velo").exists())
    {
        return InstallOrigin::Homebrew;
    }

    // Probe real filesystem writability of the parent directory
    if let Some(parent) = bundle_path.parent() {
        let probe = parent.join(format!(".velo-update-probe-{}", std::process::id()));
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
                "https://github.com/MistRipple/velo-releases/releases/download/v{version}/Velo-v{version}-arm64.zip"
            ),
            sha256: sha256_hex(payload),
            size: payload.len() as u64,
            notes: "性能优化与错误修复".to_string(),
            ed25519_sig: String::new(),
        };
        let msg = canonical_signing_payload(&manifest);
        let sig = signing_key.sign(msg.as_bytes());
        manifest.ed25519_sig = bytes_to_hex(&sig.to_bytes());
        (manifest, pubkey_hex)
    }

    #[test]
    fn semver_and_build_comparison() {
        assert!(is_newer_version("0.1.2", 3, "0.1.3", 4));
        assert!(is_newer_version("0.1.2", 3, "0.2.0", 1));
        assert!(is_newer_version("0.1.2", 3, "1.0.0", 1));
        assert!(is_newer_version("0.1.2", 3, "0.1.2", 4));
        assert!(!is_newer_version("0.1.2", 3, "0.1.2", 3));
        assert!(!is_newer_version("0.1.2", 3, "0.1.1", 9));
        assert_eq!(parse_semver("v1.2.3"), Some((1, 2, 3)));
    }

    #[test]
    fn valid_manifest_verifies_and_detects_update() {
        let zip_bytes = b"PK\x03\x04dummy-velo-zip-payload";
        let (manifest, pubkey_hex) = sample_signed_manifest("0.1.3", 4, zip_bytes);
        let json = manifest.to_pretty_json().into_bytes();

        let outcome = evaluate_manifest_json(&json, "0.1.2", 3, &pubkey_hex, "arm64").unwrap();
        assert_eq!(
            outcome,
            UpdateCheckOutcome::UpdateAvailable {
                current_version: "0.1.2".to_string(),
                manifest: manifest.clone(),
            }
        );
        verify_archive_bytes(zip_bytes, &manifest).unwrap();
    }

    #[test]
    fn tampered_manifest_or_archive_is_rejected() {
        let zip_bytes = b"PK\x03\x04real-payload";
        let (mut manifest, pubkey_hex) = sample_signed_manifest("0.1.3", 4, zip_bytes);

        // Tamper URL after signing
        manifest.url = "https://github.com/MistRipple/velo-releases/releases/download/v0.1.3/evil.zip".to_string();
        let err = verify_manifest_with_pubkey(&manifest, &pubkey_hex, "arm64").unwrap_err();
        assert_eq!(err, UpdaterError::InvalidSignature);
        assert!(err.localized(false).contains("数字签名"));
        assert!(err.localized(true).contains("signature"));

        // Tamper archive bytes against valid manifest
        let (valid_manifest, _) = sample_signed_manifest("0.1.3", 4, zip_bytes);
        let bad_bytes = b"PK\x03\x04fake-payload";
        let err = verify_archive_bytes(bad_bytes, &valid_manifest).unwrap_err();
        assert_eq!(err, UpdaterError::Sha256Mismatch);
    }

    #[test]
    fn embedded_public_key_is_valid_non_zero_ed25519_key() {
        let bytes = hex_to_bytes(UPDATE_PUBLIC_KEY_HEX).expect("valid hex pubkey");
        let arr: [u8; 32] = bytes.try_into().expect("32-byte pubkey");
        assert_ne!(arr, [0u8; 32], "embedded public key must not be placeholder zeros");
        VerifyingKey::from_bytes(&arr).expect("valid Ed25519 verifying key");
    }

    #[test]
    fn untrusted_download_domain_is_rejected() {
        let zip_bytes = b"PK\x03\x04test";
        let (mut manifest, pubkey_hex) = sample_signed_manifest("0.1.3", 4, zip_bytes);
        manifest.url = "https://evil.example.com/Velo-v0.1.3-arm64.zip".to_string();
        let err = verify_manifest_with_pubkey(&manifest, &pubkey_hex, "arm64").unwrap_err();
        assert_eq!(err, UpdaterError::UntrustedUrl);
    }
}
