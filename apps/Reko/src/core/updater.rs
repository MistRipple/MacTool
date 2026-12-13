mistkit::product_channel!("dev.reko.app", "/new/choose");

#[cfg(test)]
mod tests {
    use super::UPDATE_PUBLIC_KEY_HEX;
    use ed25519_dalek::VerifyingKey;
    use mistkit::updater::manifest::hex_to_bytes;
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
