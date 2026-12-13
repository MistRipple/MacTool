use std::path::Path;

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

/// Homebrew upgrade command shown/copied for Homebrew Cask users.
pub const HOMEBREW_UPGRADE_CMD: &str =
    "brew upgrade --cask capo && xattr -dr com.apple.quarantine /Applications/Capo.app";

/// Embedded Ed25519 public key (32 bytes, lowercase hex) corresponding to
/// the offline release signing key (`~/.config/capo/update_signing.key`).
pub const UPDATE_PUBLIC_KEY_HEX: &str = include_str!("../../assets/update-public-key.hex");

pub use mistkit::manifest::{
    MAX_UPDATE_ARCHIVE_BYTES, UpdateCheckOutcome, UpdateManifest, current_release_arch,
};
pub const CHANNEL: mistkit::manifest::Channel = mistkit::manifest::Channel {
    prefix: "capo-update-v1",
    origin: ALLOWED_DOWNLOAD_PREFIX,
};
pub use mistkit::origin::InstallOrigin;

pub fn detect_install_origin(bundle_path: &Path) -> InstallOrigin {
    mistkit::origin::detect(bundle_path, env!("CARGO_PKG_NAME"))
}

pub use mistkit::manifest::parse_macos_version;

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::VerifyingKey;
    use ed25519_dalek::{Signer, SigningKey};
    use mistkit::manifest::{MAX_UPDATE_ARCHIVE_BYTES, bytes_to_hex, hex_to_bytes, sha256_hex};
    use serde_json::{Value, json};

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
                "https://github.com/MistRipple/capo-releases/releases/download/v{version}/Capo-v{version}-arm64.zip"
            ),
            sha256: sha256_hex(payload),
            size: payload.len() as u64,
            notes: "性能优化与错误修复".to_string(),
            ed25519_sig: String::new(),
        };
        let msg = manifest.record().payload(CHANNEL.prefix);
        let sig = signing_key.sign(msg.as_bytes());
        manifest.ed25519_sig = bytes_to_hex(&sig.to_bytes());
        (manifest, pubkey_hex)
    }

    #[test]
    fn valid_manifest_verifies_and_detects_update() {
        let zip_bytes = b"PK\x03\x04dummy-capo-zip-payload";
        let (manifest, pubkey_hex) = sample_signed_manifest("0.2.0", 2, zip_bytes);
        let json = manifest.to_pretty_json().into_bytes();

        let outcome = CHANNEL
            .evaluate(&json, "0.1.0", 1, &pubkey_hex, "arm64")
            .unwrap();
        assert_eq!(
            outcome,
            UpdateCheckOutcome::UpdateAvailable {
                current_version: "0.1.0".to_string(),
                manifest: manifest.clone(),
            }
        );
        manifest
            .verify_archive(zip_bytes, MAX_UPDATE_ARCHIVE_BYTES)
            .unwrap();
    }

    #[test]
    fn signing_checks_reject_untrusted_keys_and_changed_release_files() {
        let archive = b"release archive";
        let (manifest, pubkey) = sample_signed_manifest("0.2.0", 2, archive);
        assert!(
            CHANNEL
                .verify(&manifest, UPDATE_PUBLIC_KEY_HEX, current_release_arch())
                .is_err()
        );
        let original: Value = serde_json::from_str(&manifest.to_pretty_json()).unwrap();
        for (field, replacement) in [
            ("version", json!("0.3.0")),
            ("build", json!(3)),
            ("arch", json!("x86_64")),
            (
                "url",
                json!(format!("{ALLOWED_DOWNLOAD_PREFIX}other/build.zip")),
            ),
            ("sha256", json!(sha256_hex(b"another archive"))),
            ("size", json!(5)),
        ] {
            let mut document = original.clone();
            document[field] = replacement;
            let changed = UpdateManifest::from_json_bytes(document.to_string().as_bytes()).unwrap();
            assert!(
                CHANNEL.verify(&changed, &pubkey, &changed.arch).is_err(),
                "{field}"
            );
        }
        assert!(
            manifest
                .verify_archive(b"Release archive", MAX_UPDATE_ARCHIVE_BYTES)
                .is_err()
        );
        assert!(
            manifest
                .verify_archive(&archive[..3], MAX_UPDATE_ARCHIVE_BYTES)
                .is_err()
        );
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
        assert_ne!(
            UPDATE_PUBLIC_KEY_HEX,
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"
        );
        assert!(
            !VerifyingKey::from_bytes(&arr)
                .expect("valid Ed25519 verifying key")
                .is_weak()
        );
    }
}
