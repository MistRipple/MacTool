//! Signed release metadata and error reporting for the native updater.
use crate::signing::Record;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{cmp::Ordering, fmt};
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
    InvalidVersion(String),
    System(String),
    ArchMismatch { expected: String, actual: String },
    UntrustedUrl,
    InvalidSize(u64),
    InvalidSha256Length,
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
            Self::System(v) if en => format!("Requires macOS {v}"),
            Self::System(v) => format!("系统版本要求为 macOS {v}"),
            Self::InvalidVersion(v) if en => format!("Invalid version format: {v}"),
            Self::InvalidVersion(v) => format!("无效的版本号格式: {v}"),
            Self::ArchMismatch { expected, actual } if en => {
                format!("Incompatible update architecture (expected {expected}, got {actual})")
            }
            Self::ArchMismatch { expected, actual } => {
                format!("不兼容的更新包架构（需要 {expected}，远端为 {actual}）")
            }
            Self::UntrustedUrl if en => {
                "Update download URL is outside the trusted official release origin".to_string()
            }
            Self::UntrustedUrl => "更新下载地址不在受信任的官方发布源范围内".to_string(),
            Self::InvalidSize(sz) if en => format!("Invalid update archive size ({sz} bytes)"),
            Self::InvalidSize(sz) => format!("更新包大小异常（{sz} bytes）"),
            Self::InvalidSha256Length if en => {
                "Invalid SHA-256 digest length in manifest".to_string()
            }
            Self::InvalidSha256Length => "更新清单中的 SHA-256 摘要长度无效".to_string(),
            Self::InvalidSignature if en => {
                "Ed25519 digital signature verification failed; update aborted".to_string()
            }
            Self::InvalidSignature => "更新清单数字签名校验失败，已中止更新".to_string(),
            Self::ArchiveTooLarge if en => {
                "Downloaded update exceeds safety size limit".to_string()
            }
            Self::ArchiveTooLarge => "下载的更新包超出安全大小限制".to_string(),
            Self::ArchiveSizeMismatch { expected, actual } if en => {
                format!("Downloaded size mismatch (expected {expected} bytes, got {actual} bytes)")
            }
            Self::ArchiveSizeMismatch { expected, actual } => {
                format!("下载文件大小不匹配（预期 {expected} 字节，实际 {actual} 字节）")
            }
            Self::Sha256Mismatch if en => {
                "SHA-256 verification failed. The archive may be corrupt.".to_string()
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
    pub fn from_json_bytes(raw: &[u8]) -> Result<Self, String> {
        Self::parse(raw).map_err(|e| e.localized(false))
    }

    fn parse(raw: &[u8]) -> Result<Self, UpdaterError> {
        if raw.len() > 256 * 1024 {
            return Err(UpdaterError::InvalidSize(raw.len() as u64));
        }
        let v: Value =
            serde_json::from_slice(raw).map_err(|e| UpdaterError::JsonParse(e.to_string()))?;
        let obj = v.as_object().ok_or(UpdaterError::InvalidRoot)?;

        let req_str = |k: &'static str| -> Result<String, UpdaterError> {
            obj.get(k)
                .and_then(Value::as_str)
                .filter(|field| {
                    !field.is_empty() && field.trim() == *field && !field.contains(['\r', '\n'])
                })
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

pub fn current_release_arch() -> &'static str {
    crate::bundle::macho::HOST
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

pub fn compare_versions(
    current: &str,
    build: u32,
    remote: &str,
    new_build: Option<u32>,
) -> Ordering {
    let (Some(left), Some(right)) = (
        parse_release_version(remote),
        parse_release_version(current),
    ) else {
        return Ordering::Equal;
    };
    left.cmp_precedence(&right)
        .then_with(|| new_build.unwrap_or(build).cmp(&build))
}
pub fn is_newer_version(
    current_version: &str,
    current_build: u32,
    candidate_version: &str,
    candidate_build: u32,
) -> bool {
    compare_versions(
        current_version,
        current_build,
        candidate_version,
        Some(candidate_build),
    )
    .is_gt()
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

pub const MAX_UPDATE_ARCHIVE_BYTES: usize = 50 * 1024 * 1024;

impl UpdateManifest {
    pub fn record(&self) -> Record<'_> {
        Record {
            version: &self.version,
            build: self.build,
            arch: &self.arch,
            minimum: &self.min_macos,
            url: &self.url,
            sha256: &self.sha256,
            size: self.size,
        }
    }
    pub fn verify(
        &self,
        prefix: &str,
        public: &str,
        host: &str,
        allowed: &[&str],
        max: usize,
    ) -> Result<(), UpdaterError> {
        if parse_release_version(&self.version).is_none() {
            return Err(UpdaterError::InvalidVersion(self.version.clone()));
        }
        if !crate::bundle::macho::supports(&self.arch, host) {
            return Err(UpdaterError::ArchMismatch {
                expected: host.to_string(),
                actual: self.arch.clone(),
            });
        }
        if parse_macos_version(&self.min_macos).is_none()
            || crate::bundle::platform(crate::bundle::macho::HOST, &self.min_macos).is_err()
        {
            return Err(UpdaterError::System(self.min_macos.clone()));
        }
        if !allowed.iter().any(|trusted| self.url.starts_with(trusted)) {
            return Err(UpdaterError::UntrustedUrl);
        }
        if self.size == 0 || self.size > max as u64 {
            return Err(UpdaterError::InvalidSize(self.size));
        }
        if crate::signing::decode::<32>(&self.sha256).is_err() {
            return Err(UpdaterError::InvalidSha256Length);
        }
        self.record()
            .verify(prefix, public, &self.ed25519_sig)
            .map_err(|_| UpdaterError::InvalidSignature)
    }
    /// First-party distribution has exactly one signed channel and asset format.
    pub(crate) fn verify_product(&self, product: &str, key: &str) -> Result<(), String> {
        let prefix = format!("{product}-update-v1");
        let origin = format!(
            "https://github.com/MistRipple/{product}-releases/releases/download/v{}/",
            self.version
        );
        let filename = self
            .url
            .strip_prefix(&origin)
            .ok_or("Unexpected release location")?;
        if self.build == 0 || !filename.ends_with("-universal.zip") || filename.contains('/') {
            return Err("Invalid release metadata".into());
        }
        self.verify(
            &prefix,
            key,
            "universal",
            &[&origin],
            MAX_UPDATE_ARCHIVE_BYTES,
        )
        .map_err(|e| e.to_string())
    }

    pub fn verify_archive(&self, bytes: &[u8], max: usize) -> Result<(), UpdaterError> {
        if bytes.len() > max {
            return Err(UpdaterError::ArchiveTooLarge);
        }
        if bytes.len() as u64 != self.size {
            return Err(UpdaterError::ArchiveSizeMismatch {
                expected: self.size,
                actual: bytes.len(),
            });
        }
        self.record()
            .archive(bytes)
            .map_err(|_| UpdaterError::Sha256Mismatch)
    }
}
/// Immutable product policy. Per-product keys and prefixes stay with the app.
pub struct Channel {
    pub prefix: &'static str,
    pub origin: &'static str,
}
impl Channel {
    pub fn verify(&self, m: &UpdateManifest, pk: &str, arch: &str) -> Result<(), UpdaterError> {
        if !m.url.ends_with(".zip") {
            return Err(UpdaterError::UntrustedUrl);
        }
        m.verify(
            self.prefix,
            pk,
            arch,
            &[self.origin],
            MAX_UPDATE_ARCHIVE_BYTES,
        )
    }
    pub fn evaluate(
        &self,
        raw: &[u8],
        version: &str,
        build: u32,
        pk: &str,
        arch: &str,
    ) -> Result<UpdateCheckOutcome, UpdaterError> {
        if parse_release_version(version).is_none() {
            return Err(UpdaterError::InvalidVersion(version.to_owned()));
        }
        let manifest = UpdateManifest::parse(raw)?;
        self.verify(&manifest, pk, arch)?;
        let current_version = version.to_string();
        if is_newer_version(version, build, &manifest.version, manifest.build) {
            Ok(UpdateCheckOutcome::UpdateAvailable {
                current_version,
                manifest,
            })
        } else {
            Ok(UpdateCheckOutcome::UpToDate { current_version })
        }
    }
}

#[cfg(test)]
mod tests;
