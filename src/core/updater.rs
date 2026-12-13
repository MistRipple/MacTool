use std::path::Path;

/// Permanent CDN-backed GitHub Releases manifest URL (no REST API rate limits).
pub const LATEST_MANIFEST_URL: &str =
    "https://github.com/MistRipple/pano-releases/releases/latest/download/latest.json";

/// Public Releases page opened as fallback or for manual download.
pub const RELEASES_PAGE_URL: &str = "https://github.com/MistRipple/pano-releases/releases/latest";

/// Public Issue tracker URL for user bug reports & feedback.
pub const ISSUES_PAGE_URL: &str = "https://github.com/MistRipple/pano-releases/issues";

/// Strict URL prefix allowlist for verified update downloads.
pub const ALLOWED_DOWNLOAD_PREFIX: &str =
    "https://github.com/MistRipple/pano-releases/releases/download/";

/// Expected macOS bundle identifier of any extracted update bundle.
pub const EXPECTED_BUNDLE_ID: &str = "dev.pano.launcher";

/// Homebrew upgrade command shown/copied for Homebrew Cask users.
pub const HOMEBREW_UPGRADE_CMD: &str =
    "brew upgrade --cask pano && xattr -dr com.apple.quarantine /Applications/Pano.app";

/// Embedded Ed25519 public key (32 bytes, lowercase hex) corresponding to
/// the offline release signing key (`~/.config/pano/update_signing.key`).
pub const UPDATE_PUBLIC_KEY_HEX: &str = include_str!("../../assets/update-public-key.hex");

pub use mistkit::manifest::{
    MAX_UPDATE_ARCHIVE_BYTES, UpdateCheckOutcome, UpdateManifest, current_release_arch,
};
pub const CHANNEL: mistkit::manifest::Channel = mistkit::manifest::Channel {
    prefix: "pano-update-v1",
    origin: ALLOWED_DOWNLOAD_PREFIX,
};
pub use mistkit::origin::InstallOrigin;

pub fn detect_install_origin(bundle_path: &Path) -> InstallOrigin {
    mistkit::origin::detect(bundle_path, env!("CARGO_PKG_NAME"))
}

/// Formats download progress bytes into a clean localized status string (e.g. `"正在下载更新包… 1.2 MB / 2.0 MB (60%)"`).
pub fn format_download_progress(received: u64, total: u64) -> (f64, String) {
    let mb = 1024.0 * 1024.0;
    let recv_mb = received as f64 / mb;
    if total == 0 {
        return (0.0, format!("正在下载更新包… {recv_mb:.2} MB"));
    }
    let total_mb = total as f64 / mb;
    let pct = ((received as f64 / total as f64) * 100.0).clamp(0.0, 100.0);
    (
        pct,
        format!("正在下载更新包… {recv_mb:.2} MB / {total_mb:.2} MB ({pct:.0}%)"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::VerifyingKey;
    use ed25519_dalek::{Signer, SigningKey};
    use mistkit::manifest::{
        MAX_UPDATE_ARCHIVE_BYTES, bytes_to_hex, hex_to_bytes, is_newer_version, parse_semver,
        sha256_hex,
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
                "https://github.com/MistRipple/pano-releases/releases/download/v{version}/Pano-v{version}-arm64.zip"
            ),
            sha256: sha256_hex(payload),
            size: payload.len() as u64,
            notes: "动效优化与问题修复".to_string(),
            ed25519_sig: String::new(),
        };
        let msg = manifest.record().payload(CHANNEL.prefix);
        let sig = signing_key.sign(msg.as_bytes());
        manifest.ed25519_sig = bytes_to_hex(&sig.to_bytes());
        (manifest, pubkey_hex)
    }

    #[test]
    fn semver_and_build_comparison() {
        assert!(is_newer_version("0.1.4", 5, "0.1.5", 6));
        assert!(is_newer_version("0.1.4", 5, "0.2.0", 1));
        assert!(is_newer_version("0.1.4", 5, "1.0.0", 1));
        assert!(is_newer_version("0.1.4", 5, "0.1.4", 6));
        assert!(!is_newer_version("0.1.4", 5, "0.1.4", 5));
        assert!(!is_newer_version("0.1.4", 5, "0.1.3", 9));
        assert_eq!(parse_semver("v1.2.3"), Some((1, 2, 3)));
    }

    #[test]
    fn valid_manifest_verifies_and_detects_update() {
        let zip_bytes = b"PK\x03\x04dummy-pano-zip-payload";
        let (manifest, pubkey_hex) = sample_signed_manifest("0.1.5", 6, zip_bytes);
        let json = manifest.to_pretty_json().into_bytes();

        let outcome = CHANNEL
            .evaluate(&json, "0.1.4", 5, &pubkey_hex, "arm64")
            .unwrap();
        assert_eq!(
            outcome,
            UpdateCheckOutcome::UpdateAvailable {
                current_version: "0.1.4".to_string(),
                manifest: manifest.clone(),
            }
        );
        manifest
            .verify_archive(zip_bytes, MAX_UPDATE_ARCHIVE_BYTES)
            .unwrap();
    }

    #[test]
    fn tampered_manifest_or_archive_is_rejected() {
        let zip_bytes = b"PK\x03\x04real-payload";
        let (mut manifest, pubkey_hex) = sample_signed_manifest("0.1.5", 6, zip_bytes);

        // Tamper URL after signing
        manifest.url =
            "https://github.com/MistRipple/pano-releases/releases/download/v0.1.5/evil.zip"
                .to_string();
        let err = CHANNEL.verify(&manifest, &pubkey_hex, "arm64").unwrap_err();
        assert!(err.localized(false).contains("数字签名校验失败"));

        // Tamper archive bytes against valid manifest
        let (valid_manifest, _) = sample_signed_manifest("0.1.5", 6, zip_bytes);
        let bad_bytes = b"PK\x03\x04fake-payload";
        let err = valid_manifest
            .verify_archive(bad_bytes, MAX_UPDATE_ARCHIVE_BYTES)
            .unwrap_err();
        assert!(err.localized(false).contains("SHA-256"));
    }

    #[test]
    fn embedded_public_key_is_valid_non_zero_ed25519_key() {
        let bytes = hex_to_bytes(UPDATE_PUBLIC_KEY_HEX).expect("valid hex pubkey");
        let arr: [u8; 32] = bytes.try_into().expect("32-byte pubkey");
        assert_ne!(
            arr, [0u8; 32],
            "embedded public key must not be placeholder zeros"
        );
        VerifyingKey::from_bytes(&arr).expect("valid Ed25519 verifying key");
    }

    #[test]
    fn untrusted_download_domain_is_rejected() {
        let zip_bytes = b"PK\x03\x04test";
        let (mut manifest, pubkey_hex) = sample_signed_manifest("0.1.5", 6, zip_bytes);
        manifest.url = "https://evil.example.com/Pano-v0.1.5-arm64.zip".to_string();
        let err = CHANNEL.verify(&manifest, &pubkey_hex, "arm64").unwrap_err();
        assert!(err.localized(false).contains("受信任"));
    }

    #[test]
    fn download_progress_formatting_clamps_and_formats_mb() {
        let (pct0, text0) = format_download_progress(0, 2 * 1024 * 1024);
        assert_eq!(pct0, 0.0);
        assert!(text0.contains("0.00 MB / 2.00 MB (0%)"));

        let (pct50, text50) = format_download_progress(1024 * 1024, 2 * 1024 * 1024);
        assert!((pct50 - 50.0).abs() < 0.01);
        assert!(text50.contains("1.00 MB / 2.00 MB (50%)"));

        let (pct_over, text_over) = format_download_progress(3 * 1024 * 1024, 2 * 1024 * 1024);
        assert_eq!(pct_over, 100.0);
        assert!(text_over.contains("(100%)"));

        let (pct_unknown, text_unknown) = format_download_progress(512 * 1024, 0);
        assert_eq!(pct_unknown, 0.0);
        assert!(text_unknown.contains("0.50 MB"));
    }
}
