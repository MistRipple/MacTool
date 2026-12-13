use crate::{
    build,
    process::Run,
    sign::{self, Identity},
    workspace::{Product, TARGETS, Workspace, field, plist},
};
use anyhow::{Context, Result, ensure};
use std::{fs, path::Path, process::Command};

fn binary(path: &Path) -> Result<()> {
    let archs = Command::new("lipo").arg("-archs").arg(path).read()?;
    let archs: Vec<_> = archs.split_whitespace().collect();
    ensure!(
        archs.len() == 2 && TARGETS.iter().all(|(a, _)| archs.contains(a)),
        "not Universal 2: {}",
        path.display()
    );
    for (arch, _) in TARGETS {
        let libs = Command::new("otool")
            .args(["-arch", arch, "-L"])
            .arg(path)
            .read()?;
        for line in libs.lines().skip(1) {
            let lib = line.trim();
            ensure!(
                lib.starts_with("/System/Library/") || lib.starts_with("/usr/lib/"),
                "unexpected dependency for {arch}: {lib}"
            );
        }
        let build = Command::new("xcrun")
            .args(["vtool", "-arch", arch, "-show-build"])
            .arg(path)
            .read()?;
        ensure!(
            build.lines().any(|l| matches!(
                l.split_whitespace().collect::<Vec<_>>().as_slice(),
                ["minos", "13.0" | "13.0.0"]
            )),
            "incorrect deployment target for {arch} in {}",
            path.display()
        );
    }
    println!(
        "PASS Universal 2 arm64 + x86_64, macOS 13.0: {}",
        path.file_name().unwrap().to_string_lossy()
    );
    Ok(())
}

pub fn bundle(app: &Product, path: &Path, distribution: bool) -> Result<()> {
    Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict", "--all-architectures"])
        .arg(path)
        .run()?;
    let plugins = path.join("Contents/PlugIns");
    let mut components = vec![(path.to_owned(), &app.info)];
    if plugins.try_exists()? {
        let dirs = fs::read_dir(&plugins)?.collect::<std::io::Result<Vec<_>>>()?;
        ensure!(
            dirs.len() == 1
                && dirs[0].file_type()?.is_dir()
                && dirs[0].path().file_name()
                    == Some(format!("{}FinderSync.appex", app.name).as_ref()),
            "unexpected Finder extension"
        );
        components.push((
            dirs[0].path(),
            app.extension.as_ref().context("unexpected extension")?,
        ));
    }
    ensure!(
        components.len() == 1 + usize::from(app.extension.is_some()),
        "missing Finder extension"
    );
    for (dir, expected) in components {
        let info = plist(&dir.join("Contents/Info.plist"))?;
        for key in [
            "CFBundleIdentifier",
            "CFBundleShortVersionString",
            "CFBundleVersion",
            "CFBundleExecutable",
            "LSMinimumSystemVersion",
        ] {
            ensure!(
                info[key] == expected[key],
                "{key} mismatch in {}",
                dir.display()
            );
        }
        if distribution {
            sign::check_leaf(app, &dir)?;
            let req = Command::new("/usr/bin/codesign")
                .args(["-d", "-r-"])
                .arg(&dir)
                .read()?;
            let id = field(expected, "CFBundleIdentifier")?;
            ensure!(
                req.contains(&format!("identifier \"{id}\""))
                    && (req.contains("certificate") || req.contains("anchor apple")),
                "unstable designated requirement in {}",
                dir.display()
            );
        }
        binary(
            &dir.join("Contents/MacOS")
                .join(field(expected, "CFBundleExecutable")?),
        )?;
    }
    Ok(())
}

pub fn native(products: &[Product]) -> Result<()> {
    Command::new("cargo")
        .args(["fmt", "--all", "--check"])
        .run()?;
    for name in ["xtask", "mistkit"]
        .into_iter()
        .chain(products.iter().map(|p| p.slug.as_str()))
    {
        let mut args = vec!["--locked", "-p", name];
        if name == "mistkit" {
            args.push("--all-features");
        }
        Command::new("cargo")
            .arg("clippy")
            .args(&args)
            .args(["--all-targets", "--", "-D", "warnings"])
            .run()?;
        Command::new("cargo").arg("test").args(&args).run()?;
        println!("PASS native {name} ({})", std::env::consts::ARCH);
    }
    Ok(())
}
pub fn universal(ws: &Workspace, products: &[Product]) -> Result<()> {
    for app in products {
        let tmp = tempfile::tempdir()?;
        build::bundle(ws, app, tmp.path(), tmp.path(), &Identity::AdHoc)?;
        println!("PASS bundle {} {}", app.name, app.version);
    }
    Ok(())
}
