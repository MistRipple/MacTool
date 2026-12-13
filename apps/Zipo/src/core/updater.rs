mistkit::product_channel!("dev.zipo.app", "");
pub use mistkit::updater::manifest::is_newer_version;

#[cfg(test)]
mod tests {
    use super::*;

    use ed25519_dalek::{Signer, SigningKey};
    use mistkit::updater::manifest::{bytes_to_hex, is_newer_version, sha256_hex};

    #[test]
    fn signs_and_verifies_manifest() {
        let sk = SigningKey::from_bytes(&[7u8; 32]);
        let pk_hex = bytes_to_hex(sk.verifying_key().as_bytes());
        let sha = sha256_hex(b"zipo-archive-bytes");
        let url = format!("{ALLOWED_DOWNLOAD_PREFIX}v0.2.0/Zipo-v0.2.0-arm64.zip");
        let mut m = UpdateManifest {
            version: "0.2.0".to_string(),
            build: 2,
            arch: "arm64".to_string(),
            min_macos: "13.0".to_string(),
            url,
            sha256: sha,
            size: 1024,
            notes: "test".to_string(),
            ed25519_sig: String::new(),
        };
        m.ed25519_sig = bytes_to_hex(
            &sk.sign(m.record().payload(CHANNEL.prefix).as_bytes())
                .to_bytes(),
        );
        assert!(CHANNEL.verify(&m, &pk_hex, "arm64").is_ok());
        assert!(is_newer_version("0.1.0", 1, "0.2.0", 2));
        assert!(is_newer_version("0.2.0", 1, "0.2.0", 2));
        assert!(!is_newer_version("0.2.0", 2, "0.2.0", 2));
    }
}
