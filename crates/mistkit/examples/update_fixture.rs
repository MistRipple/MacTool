//! Isolated fixture. Only the xtask assembles this executable as an app.
use ed25519_dalek::{Signer, SigningKey};
use mistkit::{
    updater,
    updater::manifest::{bytes_to_hex, sha256_hex},
};
use std::{env, fs, thread, time::Duration};
fn main() {
    // Publicly known test seed. No access to product credentials.
    let sk = SigningKey::from_bytes(&[42; 32]);
    let key = bytes_to_hex(sk.verifying_key().as_bytes());
    updater::run_if_requested("fixture", &key);
    let exe = env::current_exe().unwrap().canonicalize().unwrap();
    let app = exe.ancestors().nth(3).unwrap();
    if !app.ends_with("Fixture.app") {
        return;
    }
    let dir = app.parent().unwrap();
    let mode = env::args().nth(1).unwrap_or_default();
    if matches!(mode.as_str(), "install" | "veto" | "cancel" | "reject") {
        let data = fs::read(dir.join("update.zip")).unwrap();
        let mut m = mistkit::updater::manifest::UpdateManifest {
            version: "2.0.0".into(),
            build: 2,
            arch: "universal".into(),
            min_macos: "13.0".into(),
            url: "https://github.com/MistRipple/fixture-releases/releases/download/v2.0.0/Fixture-v2.0.0-universal.zip".into(),
            sha256: sha256_hex(&data),
            size: data.len() as u64,
            ed25519_sig: String::new(),
            notes: String::new(),
        };
        m.ed25519_sig = bytes_to_hex(
            &sk.sign(m.record().payload("fixture-update-v1").as_bytes())
                .to_bytes(),
        );
        let archive = updater::Archive::read_exact(data.as_slice(), m.size).unwrap();
        let plan = updater::prepare(app, &archive, &m.to_pretty_json());
        if mode == "reject" {
            assert!(plan.is_err(), "invalid bundle passed preparation");
            return;
        }
        let ready = plan.expect("prepare update in private directory");
        if mode == "cancel" {
            drop(ready);
            return;
        }
        ready.commit(&[]).unwrap();
        if mode == "veto" {
            thread::sleep(Duration::from_secs(12))
        }
        return;
    }
    let build = mistkit::bundle::inspect(app).unwrap().build.unwrap();
    fs::write(dir.join(format!("launch-{build}")), b"started").unwrap();
    if build == 1 || dir.join("abort").exists() {
        return;
    }
    let mtm = objc2::MainThreadMarker::new().unwrap();
    let application = objc2_app_kit::NSApplication::sharedApplication(mtm);
    thread::spawn(|| {
        thread::sleep(Duration::from_secs(4));
        std::process::exit(0)
    });
    application.run();
}
