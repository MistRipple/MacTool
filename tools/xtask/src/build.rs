use crate::{
    icons,
    process::Run,
    sign::Identity,
    verify,
    workspace::{MINIMUM, Product, TARGETS, Workspace, field},
};
use anyhow::{Context, Result, ensure};
use mistkit::filesystem;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};

fn extension(app: &Product, release: &Path, arch: &str, work: &Path) -> Result<PathBuf> {
    let executable = format!("{}FinderSync", app.name);
    let obj = work.join(format!("{executable}-{arch}"));
    let mut clang = Command::new("clang");
    clang
        .current_dir(&app.dir)
        .args([
            "-arch",
            arch,
            "-O2",
            "-fobjc-arc",
            "-fapplication-extension",
            "-mmacosx-version-min=13.0",
            "-Iextension",
        ])
        .arg(format!("extension/{executable}.m"))
        .arg(release.join(format!("lib{}.a", app.slug)))
        .args([
            "-framework",
            "Foundation",
            "-framework",
            "AppKit",
            "-framework",
            "FinderSync",
            "-Wl,-dead_strip",
        ]);
    if app.slug == "zipo" {
        clang.arg("-lc++");
    } else {
        clang.args(["-framework", "UniformTypeIdentifiers"]);
    }
    clang.arg("-o").arg(&obj).run()?;
    Command::new("strip").arg("-x").arg(&obj).run()?;
    Ok(obj)
}

pub fn universal(parts: &[PathBuf], dest: &Path) -> Result<()> {
    Command::new("lipo")
        .arg("-create")
        .args(parts)
        .arg("-output")
        .arg(dest)
        .run()?;
    fs::set_permissions(dest, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

pub fn bundle(
    ws: &Workspace,
    app: &Product,
    dest: &Path,
    work: &Path,
    signer: &Identity,
) -> Result<PathBuf> {
    let mut main = Vec::new();
    let mut ext = Vec::new();
    for (arch, triple) in TARGETS {
        let mut cargo = Command::new("cargo");
        cargo.env("MACOSX_DEPLOYMENT_TARGET", MINIMUM).args([
            "build",
            "--release",
            "--locked",
            "-p",
            &app.slug,
            "--target",
            triple,
            "--bin",
            &app.slug,
        ]);
        if app.extension.is_some() {
            cargo.arg("--lib");
        }
        cargo.run()?;
        let release = ws.target.join(triple).join("release");
        main.push(release.join(&app.slug));
        if app.extension.is_some() {
            ext.push(extension(app, &release, arch, work)?);
        }
    }
    let bundle = dest.join(app.bundle());
    let contents = bundle.join("Contents");
    fs::create_dir_all(contents.join("Resources"))?;
    icons::render(app, work, &contents.join("Resources/AppIcon.icns"))?;
    let assets = app.dir.join("assets");
    let mut components = Vec::new();
    if let Some(info) = &app.extension {
        components.push((
            contents.join(format!("PlugIns/{}FinderSync.appex", app.name)),
            ext,
            info,
            "Extension-Info.plist",
            Some(assets.join("Extension.entitlements")),
        ));
    }
    components.push((bundle.clone(), main, &app.info, "Info.plist", None));
    for (path, parts, info, plist, rights) in components {
        let binaries = path.join("Contents/MacOS");
        fs::create_dir_all(&binaries)?;
        fs::copy(assets.join(plist), path.join("Contents/Info.plist"))?;
        let binary = binaries.join(field(info, "CFBundleExecutable")?);
        universal(&parts, &binary)?;
        let id = field(info, "CFBundleIdentifier")?;
        signer.apply(&path, Some(id), rights.as_deref())?;
    }
    verify::bundle(app, &bundle, !signer.development()).context("verify assembled bundle")?;
    Ok(bundle)
}

/// Publish a complete app only after validation. Development builds may be
/// replaced atomically. A release directory may never be exchanged.
pub fn development(ws: &Workspace, app: &Product) -> Result<()> {
    let dest = app.development();
    fs::create_dir_all(&dest)?;
    let tmp = tempfile::tempdir_in(&dest)?;
    let path = bundle(ws, app, tmp.path(), tmp.path(), &Identity::AdHoc)?;
    let output = dest.join(app.bundle());
    if output.try_exists()? {
        ensure!(
            !output.is_symlink() && output.join("Contents/Info.plist").is_file(),
            "invalid development destination"
        );
        ensure!(
            crate::workspace::plist(&output.join("Contents/Info.plist"))?["CFBundleIdentifier"]
                == app.id(),
            "unrelated application"
        );
        filesystem::exchange(&path, &output)?;
    } else {
        filesystem::publish(&path, &output)?;
    }
    println!("{}", output.display());
    Ok(())
}
