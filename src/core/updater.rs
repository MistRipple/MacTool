use std::cmp::Ordering;

use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// MistHub self-update constants (Scheme A: MistRipple/misthub-releases).
pub const MISTHUB_SIGNING_PREFIX: &str = "misthub-update-v1";
pub const MISTHUB_LATEST_MANIFEST_URL: &str =
    "https://github.com/MistRipple/misthub-releases/releases/latest/download/latest.json";
pub const MISTHUB_RELEASES_PAGE_URL: &str =
    "https://github.com/MistRipple/misthub-releases/releases/latest";
pub const MISTHUB_ALLOWED_PREFIXES: &[&str] = &[
    "https://github.com/MistRipple/misthub-releases/releases/download/",
    "https://dl.qulangya.com/misthub/",
];
pub const MISTHUB_BUNDLE_ID: &str = "dev.misthub.app";

/// Embedded Ed25519 public key (32 bytes, lowercase hex) corresponding to
/// the offline release signing key (`~/.config/misthub/update_signing.key`).
pub const MISTHUB_PUBLIC_KEY_HEX: &str =
    "d2ab233a70e240f6b090ec7d1ead00458f45da27361aa19de74f3aa2f21b78dd";

/// Hard upper bound for downloaded `.zip` or `.dmg` archive bytes (120 MiB).
pub const MAX_ARCHIVE_BYTES: usize = 120 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveFormat {
    Zip,
    Dmg,
}

pub fn detect_archive_format(url: &str) -> Option<ArchiveFormat> {
    let clean = url.trim().split(['?', '#']).next().unwrap_or("");
    let lower = clean.to_ascii_lowercase();
    if lower.ends_with(".zip") {
        Some(ArchiveFormat::Zip)
    } else if lower.ends_with(".dmg") {
        Some(ArchiveFormat::Dmg)
    } else {
        None
    }
}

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
            ed25519_sig: req_str("ed25519_sig").or_else(|_| req_str("signature"))?,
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

/// Canonical payload signed by Ed25519 for MistHub and compatible pure-Rust apps.
pub fn canonical_signing_payload(prefix: &str, manifest: &UpdateManifest) -> String {
    format!(
        "{prefix}\nversion={}\nbuild={}\narch={}\nurl={}\nsha256={}\nsize={}\n",
        manifest.version.trim(),
        manifest.build,
        manifest.arch.trim(),
        manifest.url.trim(),
        manifest.sha256.trim().to_ascii_lowercase(),
        manifest.size
    )
}

/// Alternate canonical payload that also binds `min_macos` (used by apps such as Zipo).
pub fn canonical_signing_payload_with_min_macos(prefix: &str, manifest: &UpdateManifest) -> String {
    format!(
        "{prefix}\nversion={}\nbuild={}\narch={}\nmin_macos={}\nurl={}\nsha256={}\nsize={}\n",
        manifest.version.trim(),
        manifest.build,
        manifest.arch.trim(),
        manifest.min_macos.trim(),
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
    let clean = raw.trim().trim_start_matches(['v', 'V']);
    let core = clean.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major: u32 = parts.next()?.parse().ok()?;
    let minor: u32 = parts.next().unwrap_or("0").parse().ok()?;
    let patch: u32 = parts.next().unwrap_or("0").parse().ok()?;
    Some((major, minor, patch))
}

pub fn compare_versions(
    current_ver: &str,
    current_build: u32,
    remote_ver: &str,
    remote_build: Option<u32>,
) -> Ordering {
    let cur_sem = parse_semver(current_ver).unwrap_or((0, 0, 0));
    let rem_sem = parse_semver(remote_ver).unwrap_or((0, 0, 0));
    match rem_sem.cmp(&cur_sem) {
        Ordering::Equal => match remote_build {
            Some(rb) => rb.cmp(&current_build),
            None => Ordering::Equal,
        },
        other => other,
    }
}

pub fn is_newer_version(
    current_ver: &str,
    current_build: u32,
    remote_ver: &str,
    remote_build: Option<u32>,
) -> bool {
    compare_versions(current_ver, current_build, remote_ver, remote_build) == Ordering::Greater
}

pub fn hex_to_bytes(hex: &str) -> Result<Vec<u8>, String> {
    let s = hex.trim();
    if !s.len().is_multiple_of(2) {
        return Err("十六进制字符串长度必须为偶数".to_string());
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
        _ => Err(format!("无效的十六进制字符: 0x{b:02x}")),
    }
}

pub fn bytes_to_hex(bytes: &[u8]) -> String {
    const LUT: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(LUT[(b >> 4) as usize] as char);
        out.push(LUT[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn sha256_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    bytes_to_hex(&digest)
}

/// Strictly verifies a manifest's Ed25519 signature, architecture, URL allowlist, and size bounds.
pub fn verify_manifest_with_pubkey(
    manifest: &UpdateManifest,
    signing_prefix: &str,
    pubkey_hex: &str,
    allowed_download_prefixes: &[&str],
    expected_arch: &str,
) -> Result<(), String> {
    if parse_semver(&manifest.version).is_none() {
        return Err(format!("无效的版本号: {}", manifest.version));
    }
    let m_arch = manifest.arch.trim();
    if m_arch != expected_arch && !m_arch.eq_ignore_ascii_case("universal") {
        return Err(format!(
            "安装包架构不匹配（本机 {expected_arch}，清单为 {}）",
            manifest.arch
        ));
    }
    if manifest.size == 0 || manifest.size as usize > MAX_ARCHIVE_BYTES {
        return Err(format!("安装包体积异常: {} bytes", manifest.size));
    }
    let url = manifest.url.trim();
    if !allowed_download_prefixes
        .iter()
        .any(|prefix| url.starts_with(prefix))
    {
        return Err(format!("下载地址不在安全白名单中: {url}"));
    }
    if detect_archive_format(url).is_none() {
        return Err("仅支持经过校验的 .zip 或 .dmg 安装包".to_string());
    }

    let pk_bytes = hex_to_bytes(pubkey_hex).map_err(|e| format!("公钥格式无效: {e}"))?;
    let pk_arr: [u8; 32] = pk_bytes
        .try_into()
        .map_err(|_| "Ed25519 公钥长度必须为 32 字节".to_string())?;
    if pk_arr.iter().all(|&b| b == 0) {
        return Err("尚未配置正式 Ed25519 发布公钥".to_string());
    }
    let verifying_key =
        VerifyingKey::from_bytes(&pk_arr).map_err(|e| format!("无法解析 Ed25519 公钥: {e}"))?;

    let sig_bytes = hex_to_bytes(&manifest.ed25519_sig)
        .map_err(|e| format!("签名十六进制无效: {e}"))?;
    let sig_arr: [u8; 64] = sig_bytes
        .try_into()
        .map_err(|_| "Ed25519 签名长度必须为 64 字节".to_string())?;
    let signature = Signature::from_bytes(&sig_arr);

    let payload = canonical_signing_payload(signing_prefix, manifest);
    let payload_with_min_macos = canonical_signing_payload_with_min_macos(signing_prefix, manifest);
    verifying_key
        .verify(payload.as_bytes(), &signature)
        .or_else(|_| verifying_key.verify(payload_with_min_macos.as_bytes(), &signature))
        .map_err(|_| "Ed25519 签名校验失败：清单可能被篡改或密钥不匹配".to_string())?;

    let sha_bytes = hex_to_bytes(&manifest.sha256)
        .map_err(|e| format!("清单 SHA-256 格式无效: {e}"))?;
    if sha_bytes.len() != 32 {
        return Err("清单 SHA-256 必须为 32 字节".to_string());
    }

    Ok(())
}

/// Verifies downloaded `.zip` bytes against the signed manifest's exact byte size and SHA-256.
pub fn verify_archive_bytes(bytes: &[u8], manifest: &UpdateManifest) -> Result<(), String> {
    if bytes.len() as u64 != manifest.size {
        return Err(format!(
            "安装包体积不匹配（预期 {} 字节，实际 {} 字节）",
            manifest.size,
            bytes.len()
        ));
    }
    let actual_sha = sha256_hex(bytes);
    let expected_sha = manifest.sha256.trim().to_ascii_lowercase();
    if actual_sha != expected_sha {
        return Err(format!(
            "安装包 SHA-256 校验失败（预期 {expected_sha}，实际 {actual_sha}）"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    fn make_signed_manifest(prefix: &str, sk: &SigningKey, archive: &[u8]) -> UpdateManifest {
        let mut m = UpdateManifest {
            version: "0.2.0".to_string(),
            build: 5,
            min_macos: "13.0".to_string(),
            arch: "arm64".to_string(),
            url: "https://github.com/example/demo-releases/releases/download/v0.2.0/Demo-v0.2.0-arm64.zip"
                .to_string(),
            sha256: sha256_hex(archive),
            size: archive.len() as u64,
            notes: "Bug fixes".to_string(),
            ed25519_sig: String::new(),
        };
        let payload = canonical_signing_payload(prefix, &m);
        let sig = sk.sign(payload.as_bytes());
        m.ed25519_sig = bytes_to_hex(&sig.to_bytes());
        m
    }

    #[test]
    fn test_manifest_roundtrip_and_ed25519_verification() {
        let sk = SigningKey::from_bytes(&[7u8; 32]);
        let pk_hex = bytes_to_hex(sk.verifying_key().as_bytes());
        let archive = b"PK\x03\x04fake-zip-archive-bytes";
        let manifest = make_signed_manifest("demo-update-v1", &sk, archive);

        let json = manifest.to_pretty_json();
        let parsed = UpdateManifest::from_json_bytes(json.as_bytes()).unwrap();
        assert_eq!(parsed, manifest);

        verify_manifest_with_pubkey(
            &parsed,
            "demo-update-v1",
            &pk_hex,
            &["https://github.com/example/demo-releases/releases/download/"],
            "arm64",
        )
        .unwrap();

        verify_archive_bytes(archive, &parsed).unwrap();

        // Tampered version fails verification
        let mut tampered = parsed.clone();
        tampered.version = "0.2.1".to_string();
        assert!(
            verify_manifest_with_pubkey(
                &tampered,
                "demo-update-v1",
                &pk_hex,
                &["https://github.com/example/demo-releases/releases/download/"],
                "arm64",
            )
            .is_err()
        );

        // Wrong signing prefix fails verification
        assert!(
            verify_manifest_with_pubkey(
                &parsed,
                "other-update-v1",
                &pk_hex,
                &["https://github.com/example/demo-releases/releases/download/"],
                "arm64",
            )
            .is_err()
        );
    }

    #[test]
    fn test_archive_format_detection_and_dmg_manifest() {
        assert_eq!(
            detect_archive_format("https://example.com/App-v1.0.0-arm64.zip"),
            Some(ArchiveFormat::Zip)
        );
        assert_eq!(
            detect_archive_format("https://example.com/App-v1.0.0-arm64.dmg?download=1"),
            Some(ArchiveFormat::Dmg)
        );
        assert_eq!(detect_archive_format("https://example.com/App.pkg"), None);

        let sk = SigningKey::from_bytes(&[9u8; 32]);
        let pk_hex = bytes_to_hex(sk.verifying_key().as_bytes());
        let dmg_bytes = b"fake-dmg-image-bytes";
        let mut m = UpdateManifest {
            version: "0.3.0".to_string(),
            build: 12,
            min_macos: "13.0".to_string(),
            arch: "arm64".to_string(),
            url: "https://github.com/example/demo-releases/releases/download/v0.3.0/Demo-v0.3.0-arm64.dmg"
                .to_string(),
            sha256: sha256_hex(dmg_bytes),
            size: dmg_bytes.len() as u64,
            notes: "DMG release".to_string(),
            ed25519_sig: String::new(),
        };
        let payload = canonical_signing_payload("demo-update-v1", &m);
        m.ed25519_sig = bytes_to_hex(&sk.sign(payload.as_bytes()).to_bytes());

        verify_manifest_with_pubkey(
            &m,
            "demo-update-v1",
            &pk_hex,
            &["https://github.com/example/demo-releases/releases/download/"],
            "arm64",
        )
        .unwrap();
        verify_archive_bytes(dmg_bytes, &m).unwrap();
    }

    #[test]
    fn test_semver_comparison() {
        assert!(is_newer_version("0.1.7", 8, "0.1.8", Some(9)));
        assert!(is_newer_version("0.1.7", 8, "0.1.7", Some(9)));
        assert!(!is_newer_version("0.1.7", 8, "0.1.7", Some(8)));
        assert!(!is_newer_version("0.2.0", 1, "0.1.9", Some(99)));
        assert!(!is_newer_version("0.1.7", 8, "0.1.7", None));
    }

    #[test]
    fn test_verify_signature_alias_and_min_macos_payload() {
        let zipo_manifest_json = br#"{
          "arch": "arm64",
          "build": 1,
          "min_macos": "13.0",
          "notes": "Zipo v0.1.0",
          "sha256": "dc64a6b7d6938941a34381ef9de8d04f815d36bc68e68ac0831a5e3d8f937488",
          "signature": "153e1ea0fab1be100a7e919e8c4a33f79ac068b3ad596d7cdbad0b9ec188cd1ba206b0075fcc5a0c9996c2d510122eec4650b534b39351aa2becf606d7b04703",
          "size": 3198147,
          "url": "https://github.com/MistRipple/zipo-releases/releases/download/v0.1.0/Zipo-v0.1.0-arm64.zip",
          "version": "0.1.0"
        }"#;
        let parsed = UpdateManifest::from_json_bytes(zipo_manifest_json).unwrap();
        verify_manifest_with_pubkey(
            &parsed,
            "zipo-update-v1",
            "5cfae6473dcf8c2749368df4bac1671d25bd5dc713369a0d8993106eec270e01",
            &["https://github.com/MistRipple/zipo-releases/releases/download/"],
            "arm64",
        )
        .unwrap();

        let mut tampered = parsed.clone();
        tampered.min_macos = "14.0".to_string();
        assert!(
            verify_manifest_with_pubkey(
                &tampered,
                "zipo-update-v1",
                "5cfae6473dcf8c2749368df4bac1671d25bd5dc713369a0d8993106eec270e01",
                &["https://github.com/MistRipple/zipo-releases/releases/download/"],
                "arm64",
            )
            .is_err()
        );
    }
}
