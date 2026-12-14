//! Offline, per-product signing entry point. Only the separate CLI calls it.
use crate::{
    signing::decode,
    updater::manifest::{UpdateManifest, bytes_to_hex, sha256_hex},
};
use ed25519_dalek::{Signer, SigningKey};
use std::{
    fs,
    io::{Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};

fn key(path: &Path) -> Result<SigningKey, String> {
    let raw = fs::read_to_string(path).map_err(|e| e.to_string())?;
    Ok(SigningKey::from_bytes(&decode(raw.trim())?))
}
pub fn verify(product: &str, id: &str, pk: &str, raw: &[u8], archive: &[u8]) -> Result<(), String> {
    let manifest = UpdateManifest::from_json_bytes(raw)?;
    manifest.verify_product(product, pk)?;
    let record = manifest.record();
    if record.minimum != "13.0" {
        return Err("Unexpected deployment target".into());
    }
    semver::Version::parse(record.version).map_err(|e| e.to_string())?;
    record.archive(archive)?;
    let stage = crate::filesystem::Stage::new(&std::env::temp_dir()).map_err(|e| e.to_string())?;
    let path = stage.path().join("release.zip");
    fs::write(&path, archive).map_err(|e| e.to_string())?;
    let app = crate::bundle::unpack_zip(&stage, &path)?;
    record.check_bundle(&app, id)?;
    Ok(())
}
pub fn generate(path: &Path) -> std::io::Result<String> {
    let mut seed = [0; 32];
    fs::File::open("/dev/urandom")?.read_exact(&mut seed)?;
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    writeln!(f, "{}", bytes_to_hex(&seed))?;
    f.sync_all()?;
    Ok(bytes_to_hex(
        SigningKey::from_bytes(&seed).verifying_key().as_bytes(),
    ))
}

pub fn public_key(path: &Path) -> Result<String, String> {
    Ok(bytes_to_hex(key(path)?.verifying_key().as_bytes()))
}

/// Derive all archive fields from the exact bytes that will be distributed.
pub fn sign(
    path: &Path,
    product: &str,
    id: &str,
    pk: &str,
    mut doc: UpdateManifest,
    archive: &[u8],
) -> Result<String, String> {
    let sk = key(path)?;
    if bytes_to_hex(sk.verifying_key().as_bytes()) != pk.trim() {
        return Err("Signing key mismatch".into());
    }
    doc.sha256 = sha256_hex(archive);
    doc.size = archive.len() as u64;
    let payload = doc.record().payload(&format!("{product}-update-v1"));
    doc.ed25519_sig = bytes_to_hex(&sk.sign(payload.as_bytes()).to_bytes());
    let raw = doc.to_pretty_json();
    verify(product, id, pk, raw.as_bytes(), archive)?;
    Ok(raw)
}
