use crate::core::i18n::Lang;
use std::cmp::Ordering;
use std::path::Path;

use ed25519_dalek::{Signature, VerifyingKey};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Permanent CDN-backed GitHub Releases manifest URL (no REST API rate limits).
pub const LATEST_MANIFEST_URL: &str =
    "https://github.com/MistRipple/tido-releases/releases/latest/download/latest.json";

/// Public Releases page opened as fallback or for manual download.
pub const RELEASES_PAGE_URL: &str = "https://github.com/MistRipple/tido-releases/releases/latest";

/// Public Issue tracker chooser URL for quick bug reports.
pub const ISSUES_PAGE_URL: &str = "https://github.com/MistRipple/tido-releases/issues/new/choose";

/// Strict URL prefix allowlist for verified update downloads.
pub const ALLOWED_DOWNLOAD_PREFIX: &str =
    "https://github.com/MistRipple/tido-releases/releases/download/";

/// Expected macOS bundle identifier of any extracted update bundle.
pub const EXPECTED_BUNDLE_ID: &str = "dev.tido.app";

/// Hard upper bound for downloaded update archive bytes (50 MiB).
pub const MAX_UPDATE_ARCHIVE_BYTES: usize = 50 * 1024 * 1024;

/// Homebrew upgrade command shown/copied for Homebrew Cask users.
pub const HOMEBREW_UPGRADE_CMD: &str =
    "brew upgrade --cask tido && xattr -dr com.apple.quarantine /Applications/Tido.app";

/// Ed25519 public key for Tido's offline release signing key.
pub const UPDATE_PUBLIC_KEY_HEX: &str =
    "2eec6372d83620797b3f36b6237c9695c9eb5f81ce9766c0d16d6476221aa4b9";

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
        Self::from_json_in(raw, Lang::Zh)
    }

    fn from_json_in(raw: &[u8], lang: Lang) -> Result<Self, String> {
        let v: Value = serde_json::from_slice(raw).map_err(|e| {
            format!(
                "{}: {e}",
                lang.t("解析更新清单失败", "Couldn’t parse the manifest")
            )
        })?;
        let obj = v.as_object().ok_or_else(|| {
            lang.t(
                "更新清单格式无效：根节点必须为 JSON 对象",
                "The manifest must be a JSON object.",
            )
            .to_string()
        })?;

        let req_str = |k: &str| -> Result<String, String> {
            obj.get(k)
                .and_then(Value::as_str)
                .map(ToString::to_string)
                .ok_or_else(|| {
                    format!(
                        "{}: {k}",
                        lang.t("更新清单缺少必需字段", "Missing manifest field")
                    )
                })
        };
        let req_u64 = |k: &str| -> Result<u64, String> {
            obj.get(k).and_then(Value::as_u64).ok_or_else(|| {
                format!(
                    "{}: {k}",
                    lang.t(
                        "更新清单缺少或无效的数值字段",
                        "Missing or invalid numeric field"
                    )
                )
            })
        };

        let build_u64 = req_u64("build")?;
        let build = u32::try_from(build_u64).map_err(|_| {
            lang.t(
                "更新清单 build 字段超出范围",
                "The build number is out of range.",
            )
            .to_string()
        })?;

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

/// Canonical payload signed by Ed25519.
pub fn canonical_signing_payload(manifest: &UpdateManifest) -> String {
    format!(
        "tido-update-v1\nversion={}\nbuild={}\narch={}\nurl={}\nsha256={}\nsize={}\n",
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

pub fn parse_release_version(raw: &str) -> Option<semver::Version> {
    let raw = raw.trim();
    let clean = raw.strip_prefix(['v', 'V']).unwrap_or(raw);
    let suffix_at = clean.find(['-', '+']).unwrap_or(clean.len());
    let (core, suffix) = clean.split_at(suffix_at);
    // Preserve existing short bundle versions such as 1 and 1.2.
    let padding = match core.bytes().filter(|b| *b == b'.').count() {
        0 => ".0.0",
        1 => ".0",
        _ => "",
    };
    semver::Version::parse(&format!("{core}{padding}{suffix}")).ok()
}

pub fn parse_semver(raw: &str) -> Option<(u32, u32, u32)> {
    let version = parse_release_version(raw)?;
    Some((
        version.major.try_into().ok()?,
        version.minor.try_into().ok()?,
        version.patch.try_into().ok()?,
    ))
}

pub fn is_newer_version(
    current_version: &str,
    current_build: u32,
    candidate_version: &str,
    candidate_build: u32,
) -> bool {
    let Some(cur) = parse_release_version(current_version) else {
        return false;
    };
    let Some(cand) = parse_release_version(candidate_version) else {
        return false;
    };
    match cand.cmp_precedence(&cur) {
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
    verify_manifest_in(manifest, public_key_hex, expected_arch, Lang::Zh)
}

fn verify_manifest_in(
    manifest: &UpdateManifest,
    public_key_hex: &str,
    expected_arch: &str,
    lang: Lang,
) -> Result<(), String> {
    if parse_release_version(&manifest.version).is_none() {
        return Err(format!(
            "{}: {}",
            lang.t("无效的版本号", "Invalid release version"),
            manifest.version
        ));
    }
    if manifest.arch.trim() != expected_arch {
        return Err(format!(
            "{}: {} ({expected_arch})",
            lang.t("不兼容的更新包架构", "Incompatible update architecture"),
            manifest.arch
        ));
    }
    if !manifest.url.starts_with(ALLOWED_DOWNLOAD_PREFIX) || !manifest.url.ends_with(".zip") {
        return Err(lang
            .t(
                "更新下载地址不在受信任的官方发布源范围内",
                "The download URL is outside Tido’s official releases.",
            )
            .to_string());
    }
    if manifest.size == 0 || manifest.size > MAX_UPDATE_ARCHIVE_BYTES as u64 {
        return Err(format!(
            "{}: {} bytes",
            lang.t("无效的更新包大小", "Invalid archive size"),
            manifest.size
        ));
    }
    let decode_hex = |raw: &str| {
        hex_to_bytes(raw).map_err(|_| {
            lang.t(
                "更新清单或公钥中的十六进制数据无效",
                "Invalid hexadecimal data in the manifest or public key.",
            )
        })
    };
    let sha_bytes = decode_hex(&manifest.sha256)?;
    if sha_bytes.len() != 32 {
        return Err(lang
            .t(
                "更新清单中的 SHA-256 摘要长度无效",
                "The manifest has an invalid SHA-256 digest length.",
            )
            .to_string());
    }

    let pk_bytes = decode_hex(public_key_hex)?;
    let pk_arr: [u8; 32] = pk_bytes.try_into().map_err(|_| {
        lang.t(
            "内置更新公钥长度无效",
            "The embedded update public key has the wrong length.",
        )
        .to_string()
    })?;
    let verifying_key = VerifyingKey::from_bytes(&pk_arr).map_err(|e| {
        format!(
            "{}: {e}",
            lang.t("内置更新公钥无效", "Invalid embedded public key")
        )
    })?;

    let sig_bytes = decode_hex(&manifest.ed25519_sig)?;
    let sig_arr: [u8; 64] = sig_bytes.try_into().map_err(|_| {
        lang.t(
            "更新清单中的 Ed25519 签名长度无效",
            "The Ed25519 signature has the wrong length.",
        )
        .to_string()
    })?;
    let signature = Signature::from_bytes(&sig_arr);

    let payload = canonical_signing_payload(manifest);
    verifying_key
        .verify_strict(payload.as_bytes(), &signature)
        .map_err(|_| {
            lang.t(
                "更新清单数字签名校验失败，已中止更新",
                "The manifest failed signature verification.",
            )
            .to_string()
        })
}

pub fn evaluate_manifest_json(
    raw_json: &[u8],
    current_version: &str,
    current_build: u32,
    public_key_hex: &str,
    expected_arch: &str,
) -> Result<UpdateCheckOutcome, String> {
    evaluate_manifest_json_in(
        raw_json,
        current_version,
        current_build,
        public_key_hex,
        expected_arch,
        Lang::Zh,
    )
}

pub fn evaluate_manifest_json_in(
    raw_json: &[u8],
    current_version: &str,
    current_build: u32,
    public_key_hex: &str,
    expected_arch: &str,
    lang: Lang,
) -> Result<UpdateCheckOutcome, String> {
    if parse_release_version(current_version).is_none() {
        return Err(lang
            .t(
                "本地版本号无效，无法比较更新版本",
                "The installed version is invalid.",
            )
            .to_string());
    }
    let manifest = UpdateManifest::from_json_in(raw_json, lang)?;
    verify_manifest_in(&manifest, public_key_hex, expected_arch, lang)?;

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
    verify_archive_bytes_in(bytes, manifest, Lang::Zh)
}

pub fn verify_archive_bytes_in(
    bytes: &[u8],
    manifest: &UpdateManifest,
    lang: Lang,
) -> Result<(), String> {
    if bytes.len() > MAX_UPDATE_ARCHIVE_BYTES {
        return Err(lang
            .t(
                "下载的更新包超出安全大小限制",
                "The archive exceeds the download size limit.",
            )
            .to_string());
    }
    if bytes.len() as u64 != manifest.size {
        return Err(format!(
            "{}: {} / {} bytes",
            lang.t(
                "下载大小不匹配（预期 / 实际）",
                "Size mismatch (expected / received)"
            ),
            manifest.size,
            bytes.len()
        ));
    }
    let actual_sha = sha256_hex(bytes);
    if !actual_sha.eq_ignore_ascii_case(manifest.sha256.trim()) {
        return Err(lang
            .t(
                "更新包 SHA-256 校验失败，文件可能已损坏",
                "The archive failed SHA-256 verification.",
            )
            .to_string());
    }
    Ok(())
}

pub fn detect_install_origin(bundle_path: &Path) -> InstallOrigin {
    let is_app_bundle = bundle_path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
        && bundle_path.join("Contents/MacOS/tido").exists();
    if !is_app_bundle {
        return InstallOrigin::Development;
    }

    let path_str = bundle_path.to_string_lossy();
    if path_str.contains("/AppTranslocation/") || path_str.starts_with("/Volumes/") {
        return InstallOrigin::ReadOnly;
    }

    let in_applications =
        bundle_path == Path::new("/Applications/Tido.app") || path_str.contains("/Caskroom/tido/");
    if in_applications
        && (Path::new("/opt/homebrew/Caskroom/tido").exists()
            || Path::new("/usr/local/Caskroom/tido").exists())
    {
        return InstallOrigin::Homebrew;
    }

    if let Some(parent) = bundle_path.parent() {
        let probe = parent.join(format!(".tido-update-probe-{}", std::process::id()));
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

    fn sample_signed_manifest(
        version: &str,
        build: u32,
        payload: &[u8],
    ) -> (UpdateManifest, String) {
        let secret = [42u8; 32];
        let signing_key = SigningKey::from_bytes(&secret);
        let pubkey_hex = bytes_to_hex(signing_key.verifying_key().as_bytes());
        let mut manifest = UpdateManifest {
            version: version.to_string(),
            build,
            min_macos: "13.0".to_string(),
            arch: "arm64".to_string(),
            url: format!(
                "https://github.com/MistRipple/tido-releases/releases/download/v{version}/Tido-v{version}-arm64.zip"
            ),
            sha256: sha256_hex(payload),
            size: payload.len() as u64,
            notes: "初始版本".to_string(),
            ed25519_sig: String::new(),
        };
        let msg = canonical_signing_payload(&manifest);
        let sig = signing_key.sign(msg.as_bytes());
        manifest.ed25519_sig = bytes_to_hex(&sig.to_bytes());
        (manifest, pubkey_hex)
    }

    #[test]
    fn valid_manifest_verifies() {
        let zip_bytes = b"PK\x03\x04dummy-tido-zip";
        let (manifest, pubkey_hex) = sample_signed_manifest("0.1.1", 2, zip_bytes);
        let json = manifest.to_pretty_json().into_bytes();
        let outcome = evaluate_manifest_json(&json, "0.1.0", 1, &pubkey_hex, "arm64").unwrap();
        assert!(matches!(
            outcome,
            UpdateCheckOutcome::UpdateAvailable { .. }
        ));
        verify_archive_bytes(zip_bytes, &manifest).unwrap();
    }

    #[test]
    fn version_progression_uses_semver_and_then_bundle_build() {
        assert!(!is_newer_version("1.2.0", 1, "1.2.0-beta.2", 99));
        assert!(is_newer_version("v1.2.0-beta.2", 1, "1.2.0-beta.10", 1));
        assert!(is_newer_version("1.2.0-beta", 4, "1.2", 1));
        assert!(!is_newer_version("1.2.0+a", 4, "1.2.0+z", 4));
        assert!(is_newer_version("1.2.0+z", 4, "1.2.0+a", 5));
        assert!(parse_release_version("1.0.0-").is_none());
    }

    #[test]
    fn signed_manifest_and_archive_must_agree() {
        let (mut manifest, pk) = sample_signed_manifest("1.0", 1, b"package");
        assert!(verify_archive_bytes(b"changed", &manifest).is_err());
        assert!(verify_archive_bytes(b"short", &manifest).is_err());
        assert!(verify_manifest_with_pubkey(&manifest, &pk, "x86_64").is_err());
        manifest.build += 1;
        assert!(verify_manifest_with_pubkey(&manifest, &pk, "arm64").is_err());
    }

    #[test]
    fn manifest_and_archive_feedback_use_the_selected_language() {
        let (manifest, pk) = sample_signed_manifest("1.0", 1, b"package");
        let json = manifest.to_pretty_json();
        for (lang, architecture, digest) in [
            (
                Lang::En,
                "Incompatible update architecture",
                "SHA-256 verification",
            ),
            (Lang::Zh, "不兼容的更新包架构", "SHA-256 校验失败"),
        ] {
            assert!(
                evaluate_manifest_json_in(json.as_bytes(), "0.9", 1, &pk, "x86_64", lang)
                    .unwrap_err()
                    .contains(architecture)
            );
            assert!(
                verify_archive_bytes_in(b"changed", &manifest, lang)
                    .unwrap_err()
                    .contains(digest)
            );
        }
    }

    #[test]
    fn embedded_public_key_is_valid() {
        // RFC 8032 section 7.1 publishes the private seed for this test key.
        assert_ne!(
            UPDATE_PUBLIC_KEY_HEX,
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"
        );
        let bytes = hex_to_bytes(UPDATE_PUBLIC_KEY_HEX).expect("valid hex pubkey");
        let arr: [u8; 32] = bytes.try_into().expect("32-byte pubkey");
        VerifyingKey::from_bytes(&arr).expect("valid Ed25519 verifying key");
    }
}
