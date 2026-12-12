use tido::core::updater;

use std::env;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process;

use ed25519_dalek::{Signer, SigningKey};

use updater::{UpdateManifest, bytes_to_hex, canonical_signing_payload, hex_to_bytes, sha256_hex};

fn usage() -> ! {
    eprintln!(
        "Usage:\n  tido-sign validate-version <version>\n  tido-sign keygen --out <private-key-path>\n  tido-sign pubkey --key <private-key-path>\n  tido-sign check-key --key <private-key-path>\n  tido-sign sign --key <private-key-path> --version <ver> --build <num> --arch <arch> --url <url> --zip <zip-path> [--min-macos 13.0] [--notes <text>] --out <latest.json>"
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

fn generate_key(out_path: &Path) -> io::Result<String> {
    if let Some(parent) = out_path.parent() {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)?;
    }

    let mut secret = [0u8; 32];
    File::open("/dev/urandom")?.read_exact(&mut secret)?;
    let signing_key = SigningKey::from_bytes(&secret);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(out_path)?;
    let written = writeln!(file, "{}", bytes_to_hex(&secret)).and_then(|()| file.sync_all());
    if let Err(e) = written {
        drop(file);
        fs::remove_file(out_path).map_err(|cleanup| {
            io::Error::other(format!("{e}; failed to remove incomplete key: {cleanup}"))
        })?;
        return Err(e);
    }
    Ok(bytes_to_hex(signing_key.verifying_key().as_bytes()))
}

fn write_manifest(out: &Path, key: &Path, zip: &Path, json: &str) -> io::Result<()> {
    if let Ok(existing) = fs::metadata(out) {
        for input in [key, zip] {
            let source = fs::metadata(input)?;
            if existing.dev() == source.dev() && existing.ino() == source.ino() {
                return Err(io::Error::other("manifest output refers to an input file"));
            }
        }
    }
    let temp = out.with_file_name(format!(".tido-manifest-{}.tmp", process::id()));
    let mut file = File::create_new(&temp)?;
    let result = file
        .write_all(json.as_bytes())
        .and_then(|()| file.sync_all())
        .and_then(|()| fs::rename(&temp, out));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn main() {
    let mut args = env::args().skip(1);
    let Some(cmd) = args.next() else {
        usage();
    };

    match cmd.as_str() {
        "validate-version" => {
            let version = args.next().unwrap_or_else(|| usage());
            if args.next().is_some()
                || version.trim() != version
                || updater::parse_release_version(&version).is_none()
            {
                eprintln!("Invalid release version");
                process::exit(2);
            }
        }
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
            let path = out.unwrap_or_else(|| usage());
            let pub_hex = generate_key(&path).unwrap_or_else(|e| {
                eprintln!("Failed to create new signing key {}: {e}", path.display());
                process::exit(1);
            });
            println!("PRIVATE_KEY_PATH={}", path.display());
            println!("PUBLIC_KEY_HEX={pub_hex}");
        }
        "pubkey" | "check-key" => {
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
            let public_key = bytes_to_hex(sk.verifying_key().as_bytes());
            if cmd == "pubkey" {
                println!("{public_key}");
            } else if !public_key.eq_ignore_ascii_case(updater::UPDATE_PUBLIC_KEY_HEX) {
                eprintln!("Signing key does not match Tido's embedded release public key");
                process::exit(1);
            }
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

            let key_path = key.unwrap_or_else(|| usage());
            let sk = read_signing_key(&key_path);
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

            let json = format!("{}\n", manifest.to_pretty_json());
            UpdateManifest::from_json_bytes(json.as_bytes())
                .and_then(|signed| {
                    updater::verify_manifest_with_pubkey(
                        &signed,
                        updater::UPDATE_PUBLIC_KEY_HEX,
                        &manifest.arch,
                    )
                })
                .unwrap_or_else(|e| {
                    eprintln!("Manifest failed verification with Tido's embedded release key: {e}");
                    process::exit(1);
                });

            let out_file = out.unwrap_or_else(|| usage());
            write_manifest(&out_file, &key_path, &zip_file, &json).unwrap_or_else(|e| {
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
