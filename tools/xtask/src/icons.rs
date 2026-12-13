use crate::{process::Run, workspace::Product};
use anyhow::{Result, ensure};
use std::{fs, path::Path, process::Command};

/// The checked-in 1024px artwork already contains the product's optical padding
/// and transparent mask. Do not apply a second mask when scaling it.
pub fn render(app: &Product, work: &Path, output: &Path) -> Result<()> {
    let original = app.dir.join("assets/AppIcon.png");
    let size = Command::new("sips")
        .args(["-g", "pixelWidth", "-g", "pixelHeight", "-g", "hasAlpha"])
        .arg(&original)
        .read()?;
    ensure!(
        ["pixelWidth: 1024", "pixelHeight: 1024", "hasAlpha: yes"]
            .iter()
            .all(|v| size.contains(v)),
        "expected a 1024px transparent PNG for {}",
        app.name
    );
    let set = work.join("AppIcon.iconset");
    fs::create_dir(&set)?;
    for points in [16, 32, 128, 256, 512] {
        for scale in [1, 2] {
            let suffix = if scale == 2 { "@2x" } else { "" };
            let dest = set.join(format!("icon_{points}x{points}{suffix}.png"));
            let pixels = points * scale;
            if pixels == 1024 {
                fs::copy(&original, dest)?;
            } else {
                Command::new("sips")
                    .args(["-Z", &pixels.to_string()])
                    .arg(&original)
                    .arg("--out")
                    .arg(dest)
                    .read()?;
            }
        }
    }
    Command::new("iconutil")
        .args(["-c", "icns", "-o"])
        .arg(output)
        .arg(set)
        .run()
}

pub fn preview(app: &Product) -> Result<()> {
    let dir = app.development();
    fs::create_dir_all(&dir)?;
    let tmp = tempfile::tempdir_in(&dir)?;
    let icon = tmp.path().join("AppIcon.icns");
    render(app, tmp.path(), &icon)?;
    fs::rename(icon, dir.join("AppIcon.icns"))?;
    println!("{}", dir.join("AppIcon.icns").display());
    Ok(())
}
