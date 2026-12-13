use super::*;
use ed25519_dalek::{Signer, SigningKey};
const CHANNEL: Channel = Channel {
    prefix: "fixture-update-v1",
    origin: "https://github.com/MistRipple/fixture-releases/releases/download/",
};
fn sample_signed_manifest(version: &str, build: u32, payload: &[u8]) -> (UpdateManifest, String) {
    let secret = [42u8; 32];
    let signing_key = SigningKey::from_bytes(&secret);
    let pubkey_hex = bytes_to_hex(signing_key.verifying_key().as_bytes());
    let mut manifest = UpdateManifest {
        version: version.to_string(),
        build,
        min_macos: "13.0".to_string(),
        arch: "arm64".to_string(),
        url: format!(
            "https://github.com/MistRipple/fixture-releases/releases/download/v{version}/Fixture-v{version}-arm64.zip"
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
    let zip_bytes = b"PK\x03\x04dummy-fixture-zip";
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
            true,
            "Incompatible update architecture",
            "SHA-256 verification",
        ),
        (false, "不兼容的更新包架构", "SHA-256 校验失败"),
    ] {
        assert!(
            CHANNEL
                .evaluate(json.as_bytes(), "0.9", 1, &pk, "x86_64")
                .map_err(|e| e.localized(lang))
                .unwrap_err()
                .contains(architecture)
        );
        assert!(
            manifest
                .verify_archive(b"changed", MAX_UPDATE_ARCHIVE_BYTES)
                .map_err(|e| e.localized(lang))
                .unwrap_err()
                .contains(digest)
        );
    }
}
