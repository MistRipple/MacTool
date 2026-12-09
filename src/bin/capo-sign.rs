use capo::core::updater;

use std::env;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process;

use ed25519_dalek::{Signer, SigningKey};

use updater::{UpdateManifest, bytes_to_hex, canonical_signing_payload, hex_to_bytes, sha256_hex};

fn usage() -> ! {
    eprintln!(
        "Usage:\n  capo-sign keygen --out <private-key-path>\n  capo-sign pubkey --key <private-key-path>\n  capo-sign sign --key <private-key-path> --version <ver> --build <num> --arch <arch> --url <url> --zip <zip-path> [--min-macos 13.0] [--notes <text>] --out <latest.json>\n  capo-sign verify <latest.json> <zip-path>"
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

fn read_archive(path: &Path) -> Result<Vec<u8>, String> {
    let file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut bytes = Vec::new();
    file.take(updater::MAX_UPDATE_ARCHIVE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if bytes.len() > updater::MAX_UPDATE_ARCHIVE_BYTES {
        return Err(format!(
            "Update archive exceeds the 50 MiB limit: {}",
            path.display()
        ));
    }
    Ok(bytes)
}

fn save_manifest(path: &Path, json: &str, inputs: [&Path; 2]) -> std::io::Result<()> {
    if let Ok(existing) = fs::symlink_metadata(path)
        && (!existing.is_file() || inputs.into_iter().any(|p| {
            fs::metadata(p).is_ok_and(|m| (m.dev(), m.ino()) == (existing.dev(), existing.ino()))
        }))
    {
        return Err(std::io::Error::other(
            "Manifest output must be distinct from the key and archive, and may not be a symlink",
        ));
    }
    let tmp = path.with_file_name(format!(".capo-manifest-{}.tmp", process::id()));
    let mut file = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
    let result = writeln!(file, "{json}")
        .and_then(|()| file.sync_all())
        .and_then(|()| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

fn cmd_keygen(out_path: PathBuf) {
    if let Some(parent) = out_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)
            .unwrap_or_else(|e| {
                eprintln!("Failed to create directory {}: {e}", parent.display());
                process::exit(1);
            });
    }

    let mut secret = [0u8; 32];
    let mut urandom = File::open("/dev/urandom").expect("failed to open /dev/urandom");
    urandom
        .read_exact(&mut secret)
        .expect("failed to read 32 random bytes");

    let signing_key = SigningKey::from_bytes(&secret);
    let secret_hex = format!("{}\n", bytes_to_hex(&signing_key.to_bytes()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&out_path)
        .unwrap_or_else(|e| {
            eprintln!("Failed to create new key {}: {e}", out_path.display());
            process::exit(1);
        });
    file.write_all(secret_hex.as_bytes())
        .and_then(|()| file.sync_all())
        .unwrap_or_else(|e| {
            eprintln!("Failed to write key {}: {e}", out_path.display());
            process::exit(1);
        });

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

            let key = key.unwrap_or_else(|| usage());
            let sk = read_signing_key(&key);
            let zip_file = zip_path.unwrap_or_else(|| usage());
            let zip_bytes = read_archive(&zip_file).unwrap_or_else(|e| {
                eprintln!("{e}");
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

            let out_file = out.unwrap_or_else(|| usage());
            let json = manifest.to_pretty_json();
            if let Err(err) =
                capo::platform::update_archive::verify_bundle_in_archive(&zip_bytes, &manifest)
            {
                eprintln!("Refusing to sign an inconsistent release bundle: {err}");
                process::exit(1);
            }
            if json.len() + 1 > updater::MAX_MANIFEST_BYTES {
                eprintln!("Manifest exceeds the client size limit");
                process::exit(1);
            }
            save_manifest(&out_file, &json, [&key, &zip_file]).unwrap_or_else(|e| {
                eprintln!("Failed to write {}: {e}", out_file.display());
                process::exit(1);
            });
            println!("Signed manifest written to {}", out_file.display());
        }
        "verify" => {
            let manifest = PathBuf::from(args.next().unwrap_or_else(|| usage()));
            let archive = PathBuf::from(args.next().unwrap_or_else(|| usage()));
            if args.next().is_some() {
                usage();
            }
            let result = (|| -> Result<(), String> {
                let mut json = Vec::new();
                File::open(&manifest)
                    .and_then(|f| f.take(updater::MAX_MANIFEST_BYTES as u64 + 1).read_to_end(&mut json))
                    .map_err(|e| format!("{}: {e}", manifest.display()))?;
                let manifest = UpdateManifest::from_json_bytes(&json)?;
                let bytes = read_archive(&archive)?;
                capo::platform::update_archive::verify_bundle_in_archive(&bytes, &manifest)
            })();
            if let Err(err) = result {
                eprintln!("Release verification failed: {err}");
                process::exit(1);
            }
            println!("Verified signed manifest and archive with the embedded client key");
        }
        other => {
            eprintln!("Unknown subcommand: {other}");
            usage();
        }
    }
}
