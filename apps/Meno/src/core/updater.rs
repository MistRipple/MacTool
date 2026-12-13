mistkit::product_channel!("dev.meno.app", "/new/choose");

#[cfg(test)]
mod tests {
    use super::*;

    use ed25519_dalek::{Signer, SigningKey};
    use mistkit::updater::manifest::{MAX_UPDATE_ARCHIVE_BYTES, bytes_to_hex, sha256_hex};

    fn sample_signed_manifest(
        version: &str,
        build: u32,
        payload: &[u8],
    ) -> (UpdateManifest, String) {
        let secret = [7u8; 32];
        let signing_key = SigningKey::from_bytes(&secret);
        let pubkey_hex = bytes_to_hex(signing_key.verifying_key().as_bytes());
        let mut manifest = UpdateManifest {
            version: version.to_string(),
            build,
            min_macos: "13.0".to_string(),
            arch: "arm64".to_string(),
            url: format!(
                "https://github.com/MistRipple/meno-releases/releases/download/v{version}/Meno-v{version}-arm64.zip"
            ),
            sha256: sha256_hex(payload),
            size: payload.len() as u64,
            notes: "首版发布".to_string(),
            ed25519_sig: String::new(),
        };
        let msg = manifest.record().payload(CHANNEL.prefix);
        let sig = signing_key.sign(msg.as_bytes());
        manifest.ed25519_sig = bytes_to_hex(&sig.to_bytes());
        (manifest, pubkey_hex)
    }

    #[test]
    fn verifies_valid_signed_manifest_and_rejects_tampering() {
        let payload = b"fake-meno-zip-bytes";
        let (manifest, pubkey) = sample_signed_manifest("0.1.1", 2, payload);
        let raw = manifest.to_pretty_json();

        let outcome = CHANNEL
            .evaluate(raw.as_bytes(), "0.1.0", 1, &pubkey, "arm64")
            .unwrap();
        assert!(matches!(
            outcome,
            UpdateCheckOutcome::UpdateAvailable { .. }
        ));
        assert!(
            manifest
                .verify_archive(payload, MAX_UPDATE_ARCHIVE_BYTES)
                .is_ok()
        );

        let mut tampered = manifest;
        tampered.size += 1;
        assert!(CHANNEL.verify(&tampered, &pubkey, "arm64").is_err());
    }
}
