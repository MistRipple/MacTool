use crate::core::i18n::Lang;
use std::path::Path;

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

/// Homebrew upgrade command shown/copied for Homebrew Cask users.
pub const HOMEBREW_UPGRADE_CMD: &str =
    "brew upgrade --cask tido && xattr -dr com.apple.quarantine /Applications/Tido.app";

/// Ed25519 public key for Tido's offline release signing key.
pub const UPDATE_PUBLIC_KEY_HEX: &str = include_str!("../../assets/update-public-key.hex");

pub use mistkit::manifest::{
    MAX_UPDATE_ARCHIVE_BYTES, UpdateCheckOutcome, UpdateManifest, current_release_arch,
};
pub const CHANNEL: mistkit::manifest::Channel = mistkit::manifest::Channel {
    prefix: "tido-update-v1",
    origin: ALLOWED_DOWNLOAD_PREFIX,
};
pub use mistkit::origin::InstallOrigin;

pub fn detect_install_origin(bundle_path: &Path) -> InstallOrigin {
    mistkit::origin::detect(bundle_path, env!("CARGO_PKG_NAME"))
}

pub fn evaluate_manifest_json_in(
    raw: &[u8],
    version: &str,
    build: u32,
    pk: &str,
    arch: &str,
    lang: Lang,
) -> Result<UpdateCheckOutcome, String> {
    CHANNEL
        .evaluate(raw, version, build, pk, arch)
        .map_err(|e| e.localized(lang == Lang::En))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::VerifyingKey;
    use ed25519_dalek::{Signer, SigningKey};
    use mistkit::manifest::{
        MAX_UPDATE_ARCHIVE_BYTES, bytes_to_hex, hex_to_bytes, is_newer_version,
        parse_release_version, sha256_hex,
    };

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
        let msg = manifest.record().payload(CHANNEL.prefix);
        let sig = signing_key.sign(msg.as_bytes());
        manifest.ed25519_sig = bytes_to_hex(&sig.to_bytes());
        (manifest, pubkey_hex)
    }

    #[test]
    fn valid_manifest_verifies() {
        let zip_bytes = b"PK\x03\x04dummy-tido-zip";
        let (manifest, pubkey_hex) = sample_signed_manifest("0.1.1", 2, zip_bytes);
        let json = manifest.to_pretty_json().into_bytes();
        let outcome = CHANNEL
            .evaluate(&json, "0.1.0", 1, &pubkey_hex, "arm64")
            .unwrap();
        assert!(matches!(
            outcome,
            UpdateCheckOutcome::UpdateAvailable { .. }
        ));
        manifest
            .verify_archive(zip_bytes, MAX_UPDATE_ARCHIVE_BYTES)
            .unwrap();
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
        assert!(
            manifest
                .verify_archive(b"changed", MAX_UPDATE_ARCHIVE_BYTES)
                .is_err()
        );
        assert!(
            manifest
                .verify_archive(b"short", MAX_UPDATE_ARCHIVE_BYTES)
                .is_err()
        );
        assert!(CHANNEL.verify(&manifest, &pk, "x86_64").is_err());
        manifest.build += 1;
        assert!(CHANNEL.verify(&manifest, &pk, "arm64").is_err());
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
                manifest
                    .verify_archive(b"changed", MAX_UPDATE_ARCHIVE_BYTES)
                    .map_err(|e| e.localized(lang == Lang::En))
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
