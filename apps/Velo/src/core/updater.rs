mistkit::product_channel!("dev.velo.viewer", "/new/choose");

pub use mistkit::updater::manifest::UpdaterError;

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::VerifyingKey;
    use ed25519_dalek::{Signer, SigningKey};
    use mistkit::updater::manifest::{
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
                "https://github.com/MistRipple/velo-releases/releases/download/v{version}/Velo-v{version}-arm64.zip"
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
    fn semver_and_build_comparison() {
        assert!(is_newer_version("0.1.2", 3, "0.1.3", 4));
        assert!(is_newer_version("0.1.2", 3, "0.2.0", 1));
        assert!(is_newer_version("0.1.2", 3, "1.0.0", 1));
        assert!(is_newer_version("0.1.2", 3, "0.1.2", 4));
        assert!(!is_newer_version("0.1.2", 3, "0.1.2", 3));
        assert!(!is_newer_version("0.1.2", 3, "0.1.1", 9));
        assert_eq!(parse_semver("v1.2.3"), Some((1, 2, 3)));
    }

    #[test]
    fn valid_manifest_verifies_and_detects_update() {
        let zip_bytes = b"PK\x03\x04dummy-velo-zip-payload";
        let (manifest, pubkey_hex) = sample_signed_manifest("0.1.3", 4, zip_bytes);
        let json = manifest.to_pretty_json().into_bytes();

        let outcome = CHANNEL
            .evaluate(&json, "0.1.2", 3, &pubkey_hex, "arm64")
            .unwrap();
        assert_eq!(
            outcome,
            UpdateCheckOutcome::UpdateAvailable {
                current_version: "0.1.2".to_string(),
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
        let (mut manifest, pubkey_hex) = sample_signed_manifest("0.1.3", 4, zip_bytes);

        // Tamper URL after signing
        manifest.url =
            "https://github.com/MistRipple/velo-releases/releases/download/v0.1.3/evil.zip"
                .to_string();
        let err = CHANNEL.verify(&manifest, &pubkey_hex, "arm64").unwrap_err();
        assert_eq!(err, UpdaterError::InvalidSignature);
        assert!(err.localized(false).contains("数字签名"));
        assert!(err.localized(true).contains("signature"));

        // Tamper archive bytes against valid manifest
        let (valid_manifest, _) = sample_signed_manifest("0.1.3", 4, zip_bytes);
        let bad_bytes = b"PK\x03\x04fake-payload";
        let err = valid_manifest
            .verify_archive(bad_bytes, MAX_UPDATE_ARCHIVE_BYTES)
            .unwrap_err();
        assert_eq!(err, UpdaterError::Sha256Mismatch);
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
        let (mut manifest, pubkey_hex) = sample_signed_manifest("0.1.3", 4, zip_bytes);
        manifest.url = "https://evil.example.com/Velo-v0.1.3-arm64.zip".to_string();
        let err = CHANNEL.verify(&manifest, &pubkey_hex, "arm64").unwrap_err();
        assert_eq!(err, UpdaterError::UntrustedUrl);
    }
}
