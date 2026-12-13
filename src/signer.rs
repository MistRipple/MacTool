//! Offline, per-product signing entry point. Only the separate CLI calls it.
use crate::{
    manifest::{UpdateManifest, bytes_to_hex, sha256_hex},
    release::decode,
};
use ed25519_dalek::{Signer, SigningKey};
use std::{
    fs,
    io::{Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};

fn key(path: &str) -> Result<SigningKey, String> {
    let raw = fs::read_to_string(path).map_err(|e| e.to_string())?;
    Ok(SigningKey::from_bytes(&decode(raw.trim())?))
}
fn verify(product: &str, id: &str, pk: &str, raw: &[u8], archive: &[u8]) -> Result<(), String> {
    let manifest = UpdateManifest::from_json_bytes(raw)?;
    manifest.verify_product(product, pk)?;
    let record = manifest.record();
    if record.minimum != "13.0" {
        return Err("Unexpected deployment target".into());
    }
    semver::Version::parse(record.version).map_err(|e| e.to_string())?;
    record.archive(archive)?;
    let stage = crate::files::Stage::new(&std::env::temp_dir()).map_err(|e| e.to_string())?;
    let app = crate::bundle::unpack_zip(&stage, archive)?;
    record.check_bundle(&app, id)?;
    Ok(())
}
pub fn run(product: &str, id: &str, pk: &str) -> Result<(), String> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let arg = |n: usize| args.get(n).map(String::as_str).ok_or("Missing argument");
    let opt = |name: &str| {
        args.windows(2)
            .find(|v| v[0] == name)
            .map(|v| v[1].as_str())
    };
    let need = |name: &str| opt(name).ok_or_else(|| format!("Missing {name}"));
    let ioerr = |e: std::io::Error| e.to_string();
    match arg(0)? {
        "validate-version" => {
            semver::Version::parse(arg(1)?).map_err(|e| e.to_string())?;
        }
        "keygen" => {
            let path = need("--out")?;
            let mut seed = [0; 32];
            fs::File::open("/dev/urandom")
                .and_then(|mut f| f.read_exact(&mut seed))
                .map_err(ioerr)?;
            let mut f = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(path)
                .map_err(ioerr)?;
            writeln!(f, "{}", bytes_to_hex(&seed))
                .and_then(|()| f.sync_all())
                .map_err(ioerr)?;
            println!(
                "{}",
                bytes_to_hex(SigningKey::from_bytes(&seed).verifying_key().as_bytes())
            );
        }
        "pubkey" | "check-key" => {
            let sk = key(need("--key")?)?;
            let public = bytes_to_hex(sk.verifying_key().as_bytes());
            if arg(0)? == "pubkey" {
                println!("{public}");
            } else if public != pk {
                return Err("Signing key mismatch".into());
            }
        }
        "verify" => {
            let raw = fs::read(arg(1)?).map_err(ioerr)?;
            let archive = fs::read(arg(2)?).map_err(ioerr)?;
            verify(product, id, pk, &raw, &archive)?;
        }
        "sign" => {
            let sk = key(need("--key")?)?;
            let path = Path::new(need("--out")?);
            let bytes = fs::read(need("--zip")?).map_err(ioerr)?;
            let mut doc = UpdateManifest {
                version: need("--version")?.to_owned(),
                build: need("--build")?.parse::<u32>().map_err(|e| e.to_string())?,
                arch: need("--arch")?.to_owned(),
                min_macos: need("--min-macos")?.to_owned(),
                url: need("--url")?.to_owned(),
                size: bytes.len() as u64,
                sha256: sha256_hex(&bytes),
                notes: opt("--notes").unwrap_or("").to_owned(),
                ed25519_sig: String::new(),
            };
            let payload = doc.record().payload(&format!("{product}-update-v1"));
            doc.ed25519_sig = bytes_to_hex(&sk.sign(payload.as_bytes()).to_bytes());
            let raw = doc.to_pretty_json();
            verify(product, id, pk, raw.as_bytes(), &bytes)?;
            let parent = path
                .parent()
                .filter(|x| !x.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            let stage = crate::files::Stage::new(parent).map_err(ioerr)?;
            let tmp = stage.path().join("signed.json");
            fs::write(&tmp, raw).map_err(ioerr)?;
            crate::files::publish(&tmp, path).map_err(ioerr)?;
        }
        _ => {
            return Err(
                "Expected keygen, pubkey, check-key, validate-version, sign or verify".into(),
            );
        }
    }
    Ok(())
}
