#[path = "../core/updater.rs"]
#[allow(dead_code)]
mod updater;

use std::env;
use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process;

use ed25519_dalek::{Signer, SigningKey};

use updater::{UpdateManifest, bytes_to_hex, canonical_signing_payload, hex_to_bytes, sha256_hex};

fn usage() -> ! {
    eprintln!(
        "Usage:\n  pano-sign keygen --out <private-key-path>\n  pano-sign pubkey --key <private-key-path>\n  pano-sign sign --key <private-key-path> --version <ver> --build <num> --arch <arch> --url <url> --zip <zip-path> [--min-macos 13.0] [--notes <text>] --out <latest.json>"
    );
    process::exit(2);
}

fn next_arg(args: &mut impl Iterator<Item = String>, flag: &str) -> String {
    args.next().unwrap_or_else(|| {
        eprintln!("Missing value for {flag}");
        usage();
    })
}

fn read_signing_key(path: &Path) -> SigningKey {
    let raw = fs::read_to_string(path).unwrap_or_else(|e| {
        eprintln!("Failed to read signing key {}: {e}", path.display());
        process::exit(1);
    });
    let bytes = hex_to_bytes(raw.trim()).unwrap_or_else(|e| {
        eprintln!("Invalid signing key hex: {e}");
        process::exit(1);
    });
    let arr: [u8; 32] = bytes.try_into().unwrap_or_else(|_| {
        eprintln!("Signing key must be exactly 32 bytes (64 hex characters)");
        process::exit(1);
    });
    SigningKey::from_bytes(&arr)
}

fn cmd_keygen(out_path: PathBuf) {
    if out_path.exists() {
        eprintln!(
            "Refusing to overwrite existing key file: {}\nUse `pano-sign pubkey --key {}` to inspect its public key.",
            out_path.display(),
            out_path.display()
        );
        process::exit(1);
    }
    if let Some(parent) = out_path.parent() {
        fs::create_dir_all(parent).unwrap_or_else(|e| {
            eprintln!("Failed to create directory {}: {e}", parent.display());
            process::exit(1);
        });
        let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
    }

    let mut secret = [0u8; 32];
    let mut urandom = File::open("/dev/urandom").expect("failed to open /dev/urandom");
    urandom
        .read_exact(&mut secret)
        .expect("failed to read 32 random bytes");

    let signing_key = SigningKey::from_bytes(&secret);
    let secret_hex = format!("{}\n", bytes_to_hex(&signing_key.to_bytes()));
    fs::write(&out_path, secret_hex).unwrap_or_else(|e| {
        eprintln!("Failed to write key {}: {e}", out_path.display());
        process::exit(1);
    });
    fs::set_permissions(&out_path, fs::Permissions::from_mode(0o600))
        .expect("failed to chmod 600 private key");

    let pub_hex = bytes_to_hex(signing_key.verifying_key().as_bytes());
    println!("PRIVATE_KEY_PATH={}", out_path.display());
    println!("PUBLIC_KEY_HEX={pub_hex}");
}

fn main() {
    let mut args = env::args().skip(1);
    let Some(cmd) = args.next() else {
        usage();
    };

    match cmd.as_str() {
        "keygen" => {
            let mut out: Option<PathBuf> = None;
            while let Some(flag) = args.next() {
                match flag.as_str() {
                    "--out" => out = Some(PathBuf::from(next_arg(&mut args, "--out"))),
                    other => {
                        eprintln!("Unknown flag: {other}");
                        usage();
                    }
                }
            }
            cmd_keygen(out.unwrap_or_else(|| usage()));
        }
        "pubkey" => {
            let mut key: Option<PathBuf> = None;
            while let Some(flag) = args.next() {
                match flag.as_str() {
                    "--key" => key = Some(PathBuf::from(next_arg(&mut args, "--key"))),
                    other => {
                        eprintln!("Unknown flag: {other}");
                        usage();
                    }
                }
            }
            let sk = read_signing_key(&key.unwrap_or_else(|| usage()));
            println!("{}", bytes_to_hex(sk.verifying_key().as_bytes()));
        }
        "sign" => {
            let mut key: Option<PathBuf> = None;
            let mut version: Option<String> = None;
            let mut build: Option<u32> = None;
            let mut arch = "arm64".to_string();
            let mut min_macos = "13.0".to_string();
            let mut url: Option<String> = None;
            let mut zip_path: Option<PathBuf> = None;
            let mut notes = String::new();
            let mut out: Option<PathBuf> = None;

            while let Some(flag) = args.next() {
                match flag.as_str() {
                    "--key" => key = Some(PathBuf::from(next_arg(&mut args, "--key"))),
                    "--version" => version = Some(next_arg(&mut args, "--version")),
                    "--build" => {
                        let raw = next_arg(&mut args, "--build");
                        build = Some(raw.parse().unwrap_or_else(|_| {
                            eprintln!("Invalid --build integer: {raw}");
                            process::exit(2);
                        }));
                    }
                    "--arch" => arch = next_arg(&mut args, "--arch"),
                    "--min-macos" => min_macos = next_arg(&mut args, "--min-macos"),
                    "--url" => url = Some(next_arg(&mut args, "--url")),
                    "--zip" => zip_path = Some(PathBuf::from(next_arg(&mut args, "--zip"))),
                    "--notes" => notes = next_arg(&mut args, "--notes"),
                    "--out" => out = Some(PathBuf::from(next_arg(&mut args, "--out"))),
                    other => {
                        eprintln!("Unknown flag: {other}");
                        usage();
                    }
                }
            }

            let sk = read_signing_key(&key.unwrap_or_else(|| usage()));
            let zip_file = zip_path.unwrap_or_else(|| usage());
            let zip_bytes = fs::read(&zip_file).unwrap_or_else(|e| {
                eprintln!("Failed to read zip {}: {e}", zip_file.display());
                process::exit(1);
            });

            let mut manifest = UpdateManifest {
                version: version.unwrap_or_else(|| usage()),
                build: build.unwrap_or_else(|| usage()),
                min_macos,
                arch,
                url: url.unwrap_or_else(|| usage()),
                sha256: sha256_hex(&zip_bytes),
                size: zip_bytes.len() as u64,
                notes,
                ed25519_sig: String::new(),
            };
            let payload = canonical_signing_payload(&manifest);
            let sig = sk.sign(payload.as_bytes());
            manifest.ed25519_sig = bytes_to_hex(&sig.to_bytes());

            // Self-verify before writing manifest
            let pub_hex = bytes_to_hex(sk.verifying_key().as_bytes());
            updater::verify_manifest_with_pubkey(&manifest, &pub_hex, &manifest.arch)
                .expect("generated manifest failed self-verification");

            let out_file = out.unwrap_or_else(|| usage());
            let json = manifest.to_pretty_json();
            fs::write(&out_file, format!("{json}\n")).unwrap_or_else(|e| {
                eprintln!("Failed to write {}: {e}", out_file.display());
                process::exit(1);
            });
            println!("Signed manifest written to {}", out_file.display());
        }
        other => {
            eprintln!("Unknown subcommand: {other}");
            usage();
        }
    }
}
