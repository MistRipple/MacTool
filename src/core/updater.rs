use std::path::Path;

use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub const UPDATE_MANIFEST_URL: &str = if cfg!(target_arch = "x86_64") {
    "https://github.com/MistRipple/zipo-releases/releases/latest/download/latest-x86_64.json"
} else {
    "https://github.com/MistRipple/zipo-releases/releases/latest/download/latest.json"
};
pub const OFFICIAL_DOWNLOAD_PREFIX: &str =
    "https://github.com/MistRipple/zipo-releases/releases/download/";
pub const RELEASES_PAGE_URL: &str = "https://github.com/MistRipple/zipo-releases/releases/latest";
pub const MAX_UPDATE_ARCHIVE_BYTES: u64 = 50 * 1024 * 1024;
pub const EXPECTED_BUNDLE_ID: &str = "dev.zipo.app";

/// Embedded 32-byte Ed25519 public key (lowercase hex).
pub const UPDATE_PUBLIC_KEY_HEX: &str =
    "5cfae6473dcf8c2749368df4bac1671d25bd5dc713369a0d8993106eec270e01";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateManifest {
    pub version: String,
    pub build: u64,
    pub arch: String,
    pub min_macos: String,
    pub url: String,
    pub sha256: String,
    pub size: u64,
    pub notes: String,
    pub signature: String,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum InstallOrigin {
    HomebrewCask,
    StandaloneWritable,
    ReadOnlyOrDev,
}

pub fn detect_install_origin(bundle_path: &Path) -> InstallOrigin {
    let s = bundle_path.to_string_lossy();
    if s.contains("/AppTranslocation/") || s.contains("/target/") || s.contains("/dist/") {
        return InstallOrigin::ReadOnlyOrDev;
    }
    if Path::new("/opt/homebrew/Caskroom/zipo").exists()
        || Path::new("/usr/local/Caskroom/zipo").exists()
    {
        return InstallOrigin::HomebrewCask;
    }
    if let Some(parent) = bundle_path.parent()
        && let Ok(meta) = std::fs::metadata(parent)
        && !meta.permissions().readonly()
    {
        return InstallOrigin::StandaloneWritable;
    }
    InstallOrigin::ReadOnlyOrDev
}

pub fn canonical_payload(
    version: &str,
    build: u64,
    arch: &str,
    min_macos: &str,
    url: &str,
    sha256: &str,
    size: u64,
) -> String {
    format!(
        "zipo-update-v1\nversion={version}\nbuild={build}\narch={arch}\nmin_macos={min_macos}\nurl={url}\nsha256={sha256}\nsize={size}\n"
    )
}

pub fn parse_manifest(raw: &[u8]) -> Result<UpdateManifest, String> {
    let v: Value = serde_json::from_slice(raw).map_err(|e| format!("更新清单 JSON 无效: {e}"))?;
    let req_str = |k: &str| -> Result<String, String> {
        v.get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .ok_or_else(|| format!("缺少字段: {k}"))
    };
    let build = v
        .get("build")
        .and_then(Value::as_u64)
        .ok_or_else(|| "缺少 build 字段".to_string())?;
    let size = v
        .get("size")
        .and_then(Value::as_u64)
        .ok_or_else(|| "缺少 size 字段".to_string())?;
    let notes = v
        .get("notes")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    Ok(UpdateManifest {
        version: req_str("version")?,
        build,
        arch: req_str("arch")?,
        min_macos: req_str("min_macos")?,
        url: req_str("url")?,
        sha256: req_str("sha256")?.to_ascii_lowercase(),
        size,
        notes,
        signature: req_str("signature")?.to_ascii_lowercase(),
    })
}

pub fn verify_manifest_with_pubkey(
    manifest: &UpdateManifest,
    pubkey_hex: &str,
    expected_arch: &str,
) -> Result<(), String> {
    if !manifest.url.starts_with(OFFICIAL_DOWNLOAD_PREFIX) {
        return Err("更新包地址不在官方白名单内".to_string());
    }
    if manifest.arch != expected_arch {
        return Err(format!(
            "架构不匹配（清单 {} vs 当前 {}）",
            manifest.arch, expected_arch
        ));
    }
    if manifest.size == 0 || manifest.size > MAX_UPDATE_ARCHIVE_BYTES {
        return Err("更新包体积超出允许范围".to_string());
    }
    if manifest.sha256.len() != 64 || !manifest.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("更新清单 SHA-256 格式无效".to_string());
    }

    let key_bytes = hex_decode_32(pubkey_hex)?;
    if key_bytes.iter().all(|&b| b == 0) {
        return Err("尚未配置发布公钥".to_string());
    }
    let verifying_key =
        VerifyingKey::from_bytes(&key_bytes).map_err(|_| "内置 Ed25519 公钥无效".to_string())?;
    let sig_bytes = hex_decode_64(&manifest.signature)?;
    let sig = Signature::from_bytes(&sig_bytes);

    let payload = canonical_payload(
        &manifest.version,
        manifest.build,
        &manifest.arch,
        &manifest.min_macos,
        &manifest.url,
        &manifest.sha256,
        manifest.size,
    );
    verifying_key
        .verify(payload.as_bytes(), &sig)
        .map_err(|_| "Ed25519 签名校验失败".to_string())
}

pub fn is_newer_version(
    current_ver: &str,
    current_build: u64,
    remote_ver: &str,
    remote_build: u64,
) -> bool {
    let cur = parse_semver_tuple(current_ver);
    let rem = parse_semver_tuple(remote_ver);
    match rem.cmp(&cur) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Equal => remote_build > current_build,
        std::cmp::Ordering::Less => false,
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    hex_encode(&digest)
}

pub fn manifest_to_json(manifest: &UpdateManifest) -> Value {
    json!({
        "version": manifest.version,
        "build": manifest.build,
        "arch": manifest.arch,
        "min_macos": manifest.min_macos,
        "url": manifest.url,
        "sha256": manifest.sha256,
        "size": manifest.size,
        "notes": manifest.notes,
        "signature": manifest.signature,
    })
}

fn parse_semver_tuple(v: &str) -> (u64, u64, u64) {
    let mut parts = v.trim().trim_start_matches('v').split('.');
    let major = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let minor = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let patch = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    (major, minor, patch)
}

pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn hex_decode_32(hex: &str) -> Result<[u8; 32], String> {
    let raw = hex_decode_vec(hex)?;
    raw.try_into()
        .map_err(|_| "期望 32 字节（64 位十六进制）密钥".to_string())
}

pub fn hex_decode_64(hex: &str) -> Result<[u8; 64], String> {
    let raw = hex_decode_vec(hex)?;
    raw.try_into()
        .map_err(|_| "期望 64 字节（128 位十六进制）签名".to_string())
}

fn hex_decode_vec(hex: &str) -> Result<Vec<u8>, String> {
    let s = hex.trim();
    if !s.len().is_multiple_of(2) {
        return Err("十六进制长度不是偶数".to_string());
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    let bytes = s.as_bytes();
    for pair in bytes.chunks_exact(2) {
        let hi = from_hex_digit(pair[0]).ok_or_else(|| "包含非法十六进制字符".to_string())?;
        let lo = from_hex_digit(pair[1]).ok_or_else(|| "包含非法十六进制字符".to_string())?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn from_hex_digit(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    #[test]
    fn signs_and_verifies_manifest() {
        let sk = SigningKey::from_bytes(&[7u8; 32]);
        let pk_hex = hex_encode(sk.verifying_key().as_bytes());
        let sha = sha256_hex(b"zipo-archive-bytes");
        let url = format!("{OFFICIAL_DOWNLOAD_PREFIX}v0.2.0/Zipo-v0.2.0-arm64.zip");
        let payload = canonical_payload("0.2.0", 2, "arm64", "13.0", &url, &sha, 1024);
        let sig = sk.sign(payload.as_bytes());
        let m = UpdateManifest {
            version: "0.2.0".to_string(),
            build: 2,
            arch: "arm64".to_string(),
            min_macos: "13.0".to_string(),
            url,
            sha256: sha,
            size: 1024,
            notes: "test".to_string(),
            signature: hex_encode(&sig.to_bytes()),
        };
        assert!(verify_manifest_with_pubkey(&m, &pk_hex, "arm64").is_ok());
        assert!(is_newer_version("0.1.0", 1, "0.2.0", 2));
        assert!(is_newer_version("0.2.0", 1, "0.2.0", 2));
        assert!(!is_newer_version("0.2.0", 2, "0.2.0", 2));
    }
}
