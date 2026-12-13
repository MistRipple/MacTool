//! Exercise the production transaction in a disposable bundle, never an installed application.
use crate::{
    build, package,
    process::Run,
    sign::Identity,
    workspace::{TARGETS, Workspace, plist},
};
use anyhow::{Result, bail, ensure};
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};

fn make(
    root: &Path,
    identifier: &str,
    binary: &Path,
    version: u32,
    scenario: &str,
) -> Result<PathBuf> {
    let app = root.join("Fixture.app");
    let exe = app.join("Contents/MacOS/fixture");
    fs::create_dir_all(exe.parent().unwrap())?;
    fs::copy(binary, &exe)?;
    let mut data = json!({"CFBundleExecutable":"fixture","CFBundleIdentifier":identifier,"CFBundleName":"Fixture",
        "CFBundleShortVersionString":format!("{version}.0.0"),"CFBundleVersion":version.to_string(),"CFBundlePackageType":"APPL","LSMinimumSystemVersion":"13.0","LSUIElement":true});
    let thin = |path: &Path| {
        Command::new("lipo")
            .arg(binary)
            .args(["-thin", "arm64", "-output"])
            .arg(path)
            .run()
    };
    match scenario {
        "wrong-build" => data["CFBundleVersion"] = "3".into(),
        "wrong-minimum" => data["LSMinimumSystemVersion"] = "14.0".into(),
        "thin-main" => thin(&exe)?,
        "thin-extension" => {
            let ext = app.join("Contents/PlugIns/Probe.appex");
            fs::create_dir_all(ext.join("Contents/MacOS"))?;
            thin(&ext.join("Contents/MacOS/probe"))?;
            let mut info = data.clone();
            info["CFBundleExecutable"] = "probe".into();
            info["CFBundleName"] = "Probe".into();
            info["CFBundleIdentifier"] = format!("{identifier}.probe").into();
            info["CFBundlePackageType"] = "XPC!".into();
            write_info(&ext, &info)?;
            Identity::AdHoc.apply(&ext, None, None)?;
        }
        _ => {}
    }
    write_info(&app, &data)?;
    Identity::AdHoc.apply(&app, Some(identifier), None)?;
    Ok(exe)
}

fn write_info(app: &Path, info: &serde_json::Value) -> Result<()> {
    let dest = app.join("Contents/Info.plist");
    fs::write(&dest, info.to_string())?;
    Command::new("plutil")
        .args(["-convert", "xml1"])
        .arg(dest)
        .run()
}

fn exercise(binary: &Path, scenario: &str) -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let id = format!(
        "dev.mistripple.fixture.{}",
        Command::new("uuidgen").read()?.replace('-', "")
    );
    let old = make(&root, &id, binary, 1, "")?;
    let incoming = root.join("incoming");
    make(&incoming, &id, binary, 2, scenario)?;
    let check = |dir: &Path| {
        Command::new("codesign")
            .args(["--verify", "--deep", "--strict", "--all-architectures"])
            .arg(dir.join("Fixture.app"))
            .run()
    };
    check(&incoming)?;
    package::zip(&incoming.join("Fixture.app"), &root.join("update.zip"))?;
    if scenario == "rollback" {
        fs::write(root.join("abort"), "")?;
    }
    let mode = match scenario {
        "cancel" | "veto" => scenario,
        "install" | "rollback" => "install",
        _ => "reject",
    };
    let mut child = Command::new(old).arg(mode).spawn()?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            ensure!(status.success(), "{scenario}: fixture failed");
            break;
        }
        if start.elapsed() > Duration::from_secs(90) {
            let _ = child.kill();
            let _ = child.wait();
            bail!("{scenario}: timed out")
        }
        thread::sleep(Duration::from_millis(100));
    }
    let start = Instant::now();
    while fs::read_dir(&root)?
        .collect::<std::io::Result<Vec<_>>>()?
        .iter()
        .any(|e| e.file_name().to_string_lossy().starts_with(".mist-"))
    {
        ensure!(
            start.elapsed() < Duration::from_secs(25),
            "{scenario}: unfinished update"
        );
        thread::sleep(Duration::from_millis(100));
    }
    let info = plist(&root.join("Fixture.app/Contents/Info.plist"))?;
    let build = if scenario == "install" { "2" } else { "1" };
    ensure!(
        info["CFBundleVersion"] == build && root.join("launch-2").exists() == (mode == "install"),
        "{scenario}: unexpected launch or version"
    );
    check(&root)?;
    if scenario == "install" {
        thread::sleep(Duration::from_secs(4));
    }
    println!("PASS transaction {scenario}");
    Ok(())
}

pub fn run(ws: &Workspace) -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let binary = tmp.path().join("fixture");
    let mut parts = Vec::new();
    for (_, triple) in TARGETS {
        Command::new("cargo")
            .args([
                "build",
                "--locked",
                "-p",
                "mistkit",
                "--features",
                "widgets",
                "--example",
                "update_fixture",
                "--target",
                triple,
            ])
            .run()?;
        parts.push(ws.target.join(triple).join("debug/examples/update_fixture"));
    }
    build::universal(&parts, &binary)?;
    for case in [
        "wrong-build",
        "wrong-minimum",
        "thin-main",
        "thin-extension",
        "cancel",
        "veto",
        "rollback",
        "install",
    ] {
        exercise(&binary, case)?;
    }
    Ok(())
}
