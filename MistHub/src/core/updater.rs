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
pub const MISTHUB_PUBLIC_KEY_HEX: &str = include_str!("../../assets/update-public-key.hex");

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

use mistkit::manifest::parse_release_version;
pub use mistkit::manifest::{UpdateManifest, current_release_arch, hex_to_bytes, sha256_hex};
pub fn compare_versions(
    current: &str,
    build: u32,
    remote: &str,
    new_build: Option<u32>,
) -> std::cmp::Ordering {
    let (Some(left), Some(right)) = (
        parse_release_version(remote),
        parse_release_version(current),
    ) else {
        return std::cmp::Ordering::Equal;
    };
    left.cmp_precedence(&right)
        .then_with(|| new_build.unwrap_or(build).cmp(&build))
}
pub fn is_newer_version(current: &str, build: u32, remote: &str, new_build: Option<u32>) -> bool {
    compare_versions(current, build, remote, new_build).is_gt()
}
pub fn verify_manifest_with_pubkey(
    manifest: &UpdateManifest,
    signing_prefix: &str,
    pubkey_hex: &str,
    allowed_download_prefixes: &[&str],
    expected_arch: &str,
) -> Result<(), String> {
    if detect_archive_format(&manifest.url).is_none() {
        return Err("仅支持经过校验的 ZIP 或 DMG 安装包".into());
    }
    manifest
        .verify(
            signing_prefix,
            pubkey_hex,
            expected_arch,
            allowed_download_prefixes,
            MAX_ARCHIVE_BYTES,
        )
        .map_err(|e| e.localized(false))
}
pub fn verify_archive_bytes(bytes: &[u8], manifest: &UpdateManifest) -> Result<(), String> {
    manifest
        .verify_archive(bytes, MAX_ARCHIVE_BYTES)
        .map_err(|e| e.localized(false))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use mistkit::manifest::bytes_to_hex;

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
        let payload = m.record().payload(prefix);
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
        let payload = m.record().payload("demo-update-v1");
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
    fn test_signed_minimum_macos_cannot_be_changed() {
        let zipo_manifest_json = br#"{
          "arch": "arm64",
          "build": 1,
          "min_macos": "13.0",
          "notes": "Zipo v0.1.0",
          "sha256": "dc64a6b7d6938941a34381ef9de8d04f815d36bc68e68ac0831a5e3d8f937488",
          "ed25519_sig": "153e1ea0fab1be100a7e919e8c4a33f79ac068b3ad596d7cdbad0b9ec188cd1ba206b0075fcc5a0c9996c2d510122eec4650b534b39351aa2becf606d7b04703",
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
