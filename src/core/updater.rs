use std::cmp::Ordering;
use std::path::Path;

use ed25519_dalek::{Signature, VerifyingKey};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Permanent CDN-backed GitHub Releases manifest URL (no REST API rate limits).
pub const LATEST_MANIFEST_URL: &str =
    "https://github.com/MistRipple/capo-releases/releases/latest/download/latest.json";

/// Public Releases page opened as fallback or for manual download.
pub const RELEASES_PAGE_URL: &str = "https://github.com/MistRipple/capo-releases/releases/latest";

/// Public Issue tracker chooser URL for quick bug reports.
pub const ISSUES_PAGE_URL: &str = "https://github.com/MistRipple/capo-releases/issues/new/choose";

/// Strict URL prefix allowlist for verified update downloads.
pub const ALLOWED_DOWNLOAD_PREFIX: &str =
    "https://github.com/MistRipple/capo-releases/releases/download/";

/// Expected macOS bundle identifier of any extracted update bundle.
pub const EXPECTED_BUNDLE_ID: &str = "dev.capo.app";

/// Upper bound for the signed metadata, including release notes.
pub const MAX_MANIFEST_BYTES: usize = 256 * 1024;

/// Hard upper bound for downloaded update archive bytes (50 MiB).
pub const MAX_UPDATE_ARCHIVE_BYTES: usize = 50 * 1024 * 1024;

/// Homebrew upgrade command shown/copied for Homebrew Cask users.
pub const HOMEBREW_UPGRADE_CMD: &str =
    "brew upgrade --cask capo && xattr -dr com.apple.quarantine /Applications/Capo.app";

/// Embedded Ed25519 public key (32 bytes, lowercase hex) corresponding to
/// the offline release signing key (`~/.config/capo/update_signing.key`).
pub const UPDATE_PUBLIC_KEY_HEX: &str =
    "afdaaeb948800d57a83d91ef39b9b0dce06693a150e9fe57d9bb42b755742e8b";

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
        if raw.len() > MAX_MANIFEST_BYTES {
            return Err("更新清单超过大小限制".into());
        }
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
    Homebrew,
    StandaloneWritable,
    ReadOnly,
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

pub fn canonical_signing_payload(manifest: &UpdateManifest) -> String {
    format!(
        "capo-update-v1\nversion={}\nbuild={}\narch={}\nurl={}\nsha256={}\nsize={}\n",
        manifest.version.trim(),
        manifest.build,
        manifest.arch.trim(),
        manifest.url.trim(),
        manifest.sha256.trim().to_ascii_lowercase(),
        manifest.size
    )
}

pub fn current_release_arch() -> &'static str {
    match std::env::consts::ARCH {
        "aarch64" => "arm64",
        other => other,
    }
}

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
    if parse_macos_version(&manifest.min_macos).is_none() {
        return Err(format!("无效的最低 macOS 版本：{}", manifest.min_macos));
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
        .verify_strict(payload.as_bytes(), &signature)
        .map_err(|_| "更新清单数字签名校验失败，已中止更新".to_string())
}

pub fn parse_macos_version(value: &str) -> Option<[u32; 3]> {
    let mut version = [0; 3];
    for (i, component) in value.split('.').enumerate() {
        if component.is_empty() || !component.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *version.get_mut(i)? = component.parse().ok()?;
    }
    (version[0] > 0).then_some(version)
}

pub fn verify_release_manifest(manifest: &UpdateManifest) -> Result<(), String> {
    verify_manifest_with_pubkey(manifest, UPDATE_PUBLIC_KEY_HEX, current_release_arch())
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
        && bundle_path.join("Contents/MacOS/capo").exists();
    if !is_app_bundle {
        return InstallOrigin::Development;
    }

    let Ok(target) = bundle_path.canonicalize() else {
        return InstallOrigin::ReadOnly;
    };
    let Some(parent) = target.parent() else {
        return InstallOrigin::ReadOnly;
    };
    use std::os::unix::ffi::OsStrExt;
    let Ok(parent_c) = std::ffi::CString::new(parent.as_os_str().as_bytes()) else {
        return InstallOrigin::ReadOnly;
    };
    let parent_writable = unsafe { libc::access(parent_c.as_ptr(), libc::W_OK | libc::X_OK) == 0 };
    classify_bundle(&target, volume_flags(&target), parent_writable)
}

fn volume_flags(target: &Path) -> Option<u32> {
    use std::os::unix::ffi::OsStrExt;
    let target = std::ffi::CString::new(target.as_os_str().as_bytes()).ok()?;
    let mut volume = std::mem::MaybeUninit::<libc::statfs>::uninit();
    if unsafe { libc::statfs(target.as_ptr(), volume.as_mut_ptr()) } == 0 {
        // statfs initialized the buffer on success.
        Some(unsafe { volume.assume_init() }.f_flags)
    } else {
        None
    }
}

fn classify_bundle(target: &Path, volume_flags: Option<u32>, parent_writable: bool) -> InstallOrigin {
    if !parent_writable
        || volume_flags.is_none_or(|flags| flags & libc::MNT_RDONLY as u32 != 0)
        || target.iter().any(|part| part == "AppTranslocation")
    {
        return InstallOrigin::ReadOnly;
    }
    let in_applications = target == Path::new("/Applications/Capo.app")
        || target.to_string_lossy().contains("/Caskroom/capo/");
    if in_applications
        && (Path::new("/opt/homebrew/Caskroom/capo").exists()
            || Path::new("/usr/local/Caskroom/capo").exists())
    {
        InstallOrigin::Homebrew
    } else {
        InstallOrigin::StandaloneWritable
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
                "https://github.com/MistRipple/capo-releases/releases/download/v{version}/Capo-v{version}-arm64.zip"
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
    fn mounted_bundles_use_volume_flags_and_permissions() {
        let external = Path::new("/Volumes/External SSD/Apps/Capo.app");
        assert_eq!(classify_bundle(external, Some(0), true), InstallOrigin::StandaloneWritable);
        for (path, flags, writable) in [
            (external, Some(libc::MNT_RDONLY as u32), true),
            (external, Some(0), false),
            (external, None, true),
            (Path::new("/private/var/folders/AppTranslocation/xyz/d/Capo.app"), Some(0), true),
            (Path::new("/Applications/Capo.app"), Some(libc::MNT_RDONLY as u32), true),
        ] {
            assert_eq!(classify_bundle(path, flags, writable), InstallOrigin::ReadOnly);
        }
    }

    #[test]
    fn valid_manifest_verifies_and_detects_update() {
        let zip_bytes = b"PK\x03\x04dummy-capo-zip-payload";
        let (manifest, pubkey_hex) = sample_signed_manifest("0.2.0", 2, zip_bytes);
        let json = manifest.to_pretty_json().into_bytes();

        let outcome = evaluate_manifest_json(&json, "0.1.0", 1, &pubkey_hex, "arm64").unwrap();
        assert_eq!(
            outcome,
            UpdateCheckOutcome::UpdateAvailable {
                current_version: "0.1.0".to_string(),
                manifest: manifest.clone(),
            }
        );
        verify_archive_bytes(zip_bytes, &manifest).unwrap();
    }

    #[test]
    fn signing_checks_reject_untrusted_keys_and_changed_release_files() {
        let archive = b"release archive";
        let (manifest, pubkey) = sample_signed_manifest("0.2.0", 2, archive);
        assert!(verify_release_manifest(&manifest).is_err());
        let original: Value = serde_json::from_str(&manifest.to_pretty_json()).unwrap();
        for (field, replacement) in [
            ("version", json!("0.3.0")),
            ("build", json!(3)),
            ("arch", json!("x86_64")),
            ("url", json!(format!("{ALLOWED_DOWNLOAD_PREFIX}other/build.zip"))),
            ("sha256", json!(sha256_hex(b"another archive"))),
            ("size", json!(5)),
        ] {
            let mut document = original.clone();
            document[field] = replacement;
            let changed = UpdateManifest::from_json_bytes(document.to_string().as_bytes()).unwrap();
            assert!(verify_manifest_with_pubkey(&changed, &pubkey, &changed.arch).is_err(), "{field}");
        }
        assert!(verify_archive_bytes(b"Release archive", &manifest).is_err());
        assert!(verify_archive_bytes(&archive[..3], &manifest).is_err());
    }

    #[test]
    fn macos_versions_compare_numerically_and_reject_malformed_values() {
        assert_eq!(parse_macos_version("13"), parse_macos_version("13.0.0"));
        assert!(parse_macos_version("13.10") > parse_macos_version("13.9.9"));
        for bad in ["", "0.3", "v13", "13..2", "13.0.0.1", "13-beta", "-5", "+5"] {
            assert_eq!(parse_macos_version(bad), None);
        }
    }

    #[test]
    fn embedded_public_key_is_valid_non_zero_ed25519_key() {
        let bytes = hex_to_bytes(UPDATE_PUBLIC_KEY_HEX).expect("valid hex pubkey");
        let arr: [u8; 32] = bytes.try_into().expect("32-byte pubkey");
        assert_ne!(UPDATE_PUBLIC_KEY_HEX, "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a");
        assert!(!VerifyingKey::from_bytes(&arr).expect("valid Ed25519 verifying key").is_weak());
    }
}
