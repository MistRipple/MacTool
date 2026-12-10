use std::cmp::Ordering;
use std::path::Path;

use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Permanent CDN-backed GitHub Releases manifest URL for this binary's architecture.
#[cfg(target_arch = "x86_64")]
pub const LATEST_MANIFEST_URL: &str =
    "https://github.com/MistRipple/meno-releases/releases/latest/download/latest-x86_64.json";

/// Permanent CDN-backed GitHub Releases manifest URL for this binary's architecture.
#[cfg(not(target_arch = "x86_64"))]
pub const LATEST_MANIFEST_URL: &str =
    "https://github.com/MistRipple/meno-releases/releases/latest/download/latest.json";

/// Public Releases page opened as fallback or for manual download.
pub const RELEASES_PAGE_URL: &str = "https://github.com/MistRipple/meno-releases/releases/latest";

/// Public Issue tracker chooser URL for quick bug reports.
pub const ISSUES_PAGE_URL: &str = "https://github.com/MistRipple/meno-releases/issues/new/choose";

/// Strict URL prefix allowlist for verified update downloads.
pub const ALLOWED_DOWNLOAD_PREFIX: &str =
    "https://github.com/MistRipple/meno-releases/releases/download/";

/// Expected macOS bundle identifier of any extracted update bundle.
pub const EXPECTED_BUNDLE_ID: &str = "dev.meno.app";

/// Hard upper bound for downloaded update archive bytes (50 MiB).
pub const MAX_UPDATE_ARCHIVE_BYTES: usize = 50 * 1024 * 1024;

/// Homebrew upgrade command shown/copied for Homebrew Cask users.
pub const HOMEBREW_UPGRADE_CMD: &str =
    "brew upgrade --cask meno && xattr -dr com.apple.quarantine /Applications/Meno.app";

/// Embedded Ed25519 public key (32 bytes, lowercase hex) corresponding to
/// the offline release signing key (`~/.config/meno/update_signing.key`).
pub const UPDATE_PUBLIC_KEY_HEX: &str =
    "346d532255134971cfeb029dff5635aa0b4bd296fff818027d9f0bb21cd1fdd6";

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
    /// Installed via Homebrew Cask (Caskroom metadata present for `meno`).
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
        "meno-update-v1\nversion={}\nbuild={}\narch={}\nurl={}\nsha256={}\nsize={}\n",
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

/// Parse a dotted numeric version string such as `"0.1.0"` or `"v0.1.2"`.
pub fn parse_semver(raw: &str) -> Option<(u32, u32, u32)> {
    let clean = raw.trim().trim_start_matches('v').trim_start_matches('V');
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

pub fn detect_install_origin(bundle_path: &Path) -> InstallOrigin {
    let is_app_bundle = bundle_path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
        && bundle_path.join("Contents/MacOS/meno").exists();
    if !is_app_bundle {
        return InstallOrigin::Development;
    }

    let path_str = bundle_path.to_string_lossy();
    if path_str.contains("/AppTranslocation/") || path_str.starts_with("/Volumes/") {
        return InstallOrigin::ReadOnly;
    }

    let in_applications = bundle_path == Path::new("/Applications/Meno.app")
        || path_str.contains("/Caskroom/meno/");
    if in_applications
        && (Path::new("/opt/homebrew/Caskroom/meno").exists()
            || Path::new("/usr/local/Caskroom/meno").exists())
    {
        return InstallOrigin::Homebrew;
    }

    if let Some(parent) = bundle_path.parent() {
        let probe = parent.join(format!(".meno-update-probe-{}", std::process::id()));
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
        let secret = [7u8; 32];
        let signing_key = SigningKey::from_bytes(&secret);
        let pubkey_hex = bytes_to_hex(signing_key.verifying_key().as_bytes());
        let mut manifest = UpdateManifest {
            version: version.to_string(),
            build,
            min_macos: "13.0".to_string(),
            arch: "arm64".to_string(),
            url: format!(
                "https://github.com/MistRipple/meno-releases/releases/download/v{version}/Meno-v{version}-arm64.zip"
            ),
            sha256: sha256_hex(payload),
            size: payload.len() as u64,
            notes: "首版发布".to_string(),
            ed25519_sig: String::new(),
        };
        let msg = canonical_signing_payload(&manifest);
        let sig = signing_key.sign(msg.as_bytes());
        manifest.ed25519_sig = bytes_to_hex(&sig.to_bytes());
        (manifest, pubkey_hex)
    }

    #[test]
    fn verifies_valid_signed_manifest_and_rejects_tampering() {
        let payload = b"fake-meno-zip-bytes";
        let (manifest, pubkey) = sample_signed_manifest("0.1.1", 2, payload);
        let raw = manifest.to_pretty_json();

        let outcome =
            evaluate_manifest_json(raw.as_bytes(), "0.1.0", 1, &pubkey, "arm64").unwrap();
        assert!(matches!(outcome, UpdateCheckOutcome::UpdateAvailable { .. }));
        assert!(verify_archive_bytes(payload, &manifest).is_ok());

        let mut tampered = manifest;
        tampered.size += 1;
        assert!(verify_manifest_with_pubkey(&tampered, &pubkey, "arm64").is_err());
    }
}
