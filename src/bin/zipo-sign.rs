use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use ed25519_dalek::{Signer, SigningKey};
use zipo::core::updater::{
    UPDATE_PUBLIC_KEY_HEX, UpdateManifest, canonical_payload, hex_decode_32, hex_encode,
    manifest_to_json, parse_manifest, sha256_hex, verify_manifest_with_pubkey,
};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        print_usage();
        std::process::exit(1);
    }

    let res = match args[0].as_str() {
        "keygen" => cmd_keygen(&args[1..]),
        "pubkey" => cmd_pubkey(&args[1..]),
        "sign" => cmd_sign(&args[1..]),
        "verify" => cmd_verify(&args[1..]),
        _ => {
            print_usage();
            Err(format!("Unknown subcommand: {}", args[0]))
        }
    };

    if let Err(err) = res {
        eprintln!("zipo-sign error: {err}");
        std::process::exit(1);
    }
}

fn print_usage() {
    eprintln!("Usage:");
    eprintln!("  zipo-sign keygen <out_key_path>");
    eprintln!("  zipo-sign pubkey <key_path>");
    eprintln!(
        "  zipo-sign sign --key <path> --version <ver> --build <n> --arch <arch> --min-macos <ver> --url <url> --zip <zip_path> --notes <text> --out <latest.json>"
    );
    eprintln!("  zipo-sign verify <latest.json> <zip_path> [--pubkey <hex>]");
}

fn cmd_keygen(args: &[String]) -> Result<(), String> {
    let out_path = PathBuf::from(args.first().ok_or("Missing output key path")?);
    if out_path.exists() {
        return Err(format!("Key file already exists: {}", out_path.display()));
    }
    if let Some(parent) = out_path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let mut seed = [0u8; 32];
    let mut urandom = fs::File::open("/dev/urandom").map_err(|e| e.to_string())?;
    std::io::Read::read_exact(&mut urandom, &mut seed).map_err(|e| e.to_string())?;

    let sk = SigningKey::from_bytes(&seed);
    let pk_hex = hex_encode(sk.verifying_key().as_bytes());
    let sk_hex = format!("{}\n", hex_encode(&seed));
    fs::write(&out_path, sk_hex).map_err(|e| e.to_string())?;
    fs::set_permissions(&out_path, fs::Permissions::from_mode(0o600))
        .map_err(|e| e.to_string())?;

    println!("Private key written to: {}", out_path.display());
    println!("Public key (embed in src/core/updater.rs): {pk_hex}");
    Ok(())
}

fn load_signing_key(path: &str) -> Result<SigningKey, String> {
    let raw = fs::read_to_string(path).map_err(|e| format!("Failed to read key {path}: {e}"))?;
    let bytes = hex_decode_32(&raw)?;
    Ok(SigningKey::from_bytes(&bytes))
}

fn cmd_pubkey(args: &[String]) -> Result<(), String> {
    let key_path = args.first().ok_or("Missing key path")?;
    let sk = load_signing_key(key_path)?;
    println!("{}", hex_encode(sk.verifying_key().as_bytes()));
    Ok(())
}

fn cmd_sign(args: &[String]) -> Result<(), String> {
    let get_flag = |name: &str| -> Result<String, String> {
        let pos = args
            .iter()
            .position(|a| a == name)
            .ok_or_else(|| format!("Missing flag {name}"))?;
        args.get(pos + 1)
            .cloned()
            .ok_or_else(|| format!("Missing value for {name}"))
    };

    let key_path = get_flag("--key")?;
    let version = get_flag("--version")?;
    let build: u64 = get_flag("--build")?
        .parse()
        .map_err(|_| "Invalid --build integer")?;
    let arch = get_flag("--arch")?;
    let min_macos = get_flag("--min-macos")?;
    let url = get_flag("--url")?;
    let zip_path = get_flag("--zip")?;
    let notes = get_flag("--notes").unwrap_or_default();
    let out_path = get_flag("--out")?;

    let zip_bytes = fs::read(&zip_path).map_err(|e| format!("Read zip failed: {e}"))?;
    let size = zip_bytes.len() as u64;
    let sha256 = sha256_hex(&zip_bytes);

    let sk = load_signing_key(&key_path)?;
    let payload = canonical_payload(&version, build, &arch, &min_macos, &url, &sha256, size);
    let sig = sk.sign(payload.as_bytes());
    let manifest = UpdateManifest {
        version,
        build,
        arch,
        min_macos,
        url,
        sha256,
        size,
        notes,
        signature: hex_encode(&sig.to_bytes()),
    };

    let pretty = serde_json::to_string_pretty(&manifest_to_json(&manifest))
        .map_err(|e| e.to_string())?;
    fs::write(&out_path, format!("{pretty}\n")).map_err(|e| e.to_string())?;
    println!("Signed manifest written to {out_path}");
    Ok(())
}

fn cmd_verify(args: &[String]) -> Result<(), String> {
    let manifest_path = args.first().ok_or("Missing manifest path")?;
    let zip_path = args.get(1).ok_or("Missing zip path")?;
    let pubkey = args
        .iter()
        .position(|a| a == "--pubkey")
        .and_then(|i| args.get(i + 1))
        .map(String::as_str)
        .unwrap_or(UPDATE_PUBLIC_KEY_HEX);

    let raw = fs::read(manifest_path).map_err(|e| e.to_string())?;
    let manifest = parse_manifest(&raw)?;
    verify_manifest_with_pubkey(&manifest, pubkey, &manifest.arch)?;

    let zip_bytes = fs::read(zip_path).map_err(|e| e.to_string())?;
    if zip_bytes.len() as u64 != manifest.size {
        return Err("Archive size mismatch".to_string());
    }
    if sha256_hex(&zip_bytes) != manifest.sha256 {
        return Err("Archive SHA-256 mismatch".to_string());
    }
    println!("Manifest & archive verified OK (v{} build {})", manifest.version, manifest.build);
    Ok(())
}
