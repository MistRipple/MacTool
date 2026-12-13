use crate::{
    build,
    process::Run,
    sign, verify,
    workspace::{MINIMUM, Product, Workspace, field},
};
use anyhow::{Context, Result, anyhow, ensure};
use mistkit::{filesystem, signing::offline, updater::manifest::UpdateManifest};
use sha2::{Digest, Sha256};
use std::{
    env, fs, io,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::Command,
};

pub const MANIFEST: &str = "latest.json";
pub const SUMS: &str = "SHA256SUMS.txt";
const INPUTS: &str = "SOURCE.sha256";
pub fn assets(app: &Product) -> [String; 4] {
    [
        app.asset("zip"),
        app.asset("dmg"),
        SUMS.into(),
        MANIFEST.into(),
    ]
}
pub fn digest(file: &Path) -> Result<String> {
    let mut hash = Sha256::new();
    io::copy(
        &mut fs::File::open(file).with_context(|| file.display().to_string())?,
        &mut hash,
    )?;
    Ok(format!("{:x}", hash.finalize()))
}

fn collect(path: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    ensure!(
        !path.is_symlink(),
        "symlink in build inputs: {}",
        path.display()
    );
    if path.is_dir() {
        for item in fs::read_dir(path)? {
            let item = item?;
            if item.file_name() != ".DS_Store" {
                collect(&item.path(), files)?;
            }
        }
    } else {
        ensure!(path.is_file(), "unexpected build input {}", path.display());
        files.push(path.to_owned());
    }
    Ok(())
}
fn inputs(ws: &Workspace, app: &Product) -> Result<String> {
    let mut files = Vec::new();
    for item in ["Cargo.toml", "Cargo.lock", ".cargo"] {
        collect(&ws.root.join(item), &mut files)?;
    }
    for dir in [
        &app.dir,
        &ws.root.join("crates/mistkit"),
        &ws.root.join("tools/xtask"),
    ] {
        for item in ["Cargo.toml", "src", "assets", "extension", "build.rs"] {
            let path = dir.join(item);
            if path.try_exists()? {
                collect(&path, &mut files)?;
            }
        }
    }
    files.sort();
    let mut hash = Sha256::new();
    for file in files {
        hash.update(file.strip_prefix(&ws.root)?.as_os_str().as_encoded_bytes());
        hash.update([0]);
        hash.update(digest(&file)?);
    }
    Ok(format!("{:x}\n", hash.finalize()))
}

fn checksums(app: &Product, dir: &Path) -> Result<String> {
    let mut out = String::new();
    for name in [app.asset("zip"), app.asset("dmg"), MANIFEST.to_owned()] {
        out.push_str(&format!("{}  {name}\n", digest(&dir.join(&name))?));
    }
    Ok(out)
}

fn cask(app: &Product, sha: &str) -> Result<String> {
    let token = &app.slug;
    let name = &app.name;
    let version = &app.version;
    let repo = app.repo();
    let meta = &app.distribution;
    let description = field(meta, "description")?;
    let mut body = format!(
        r#"cask "{token}" do
  version "{version}"
  sha256 "{sha}"

  url "https://github.com/{repo}/releases/download/v#{{version}}/{name}-v#{{version}}-universal.zip"
  name "{name}"
  desc "{description}"
  homepage "https://github.com/{repo}"

  depends_on macos: :ventura

  app "{name}.app"

"#
    );
    if meta["launch_agent"] == true {
        let id = app.id();
        body.push_str(&format!(
            "  uninstall launchctl: \"{id}\",\n            quit:      \"{id}\"\n\n"
        ));
    }
    body.push_str("  zap trash: [\n");
    for item in meta["trash"].as_array().context("trash paths")? {
        let path = item.as_str().context("invalid path")?;
        ensure!(
            path.starts_with("~/Library/")
                && !path.contains("..")
                && !path.contains(['#', '*', '?', '"', '\\', '\n']),
            "unexpected cleanup path"
        );
        body.push_str(&format!("    \"{path}\",\n"));
    }
    body.push_str("  ]\n");
    if !app.is_hub() {
        body.push_str(&format!("\n  caveats <<~EOS\n    {name} is signed by MistRipple and is not notarized by Apple.\n    Verify the source before allowing this app in System Settings > Privacy & Security.\n"));
        if let Some(note) = meta["note"].as_str() {
            body.push_str(&format!("    {note}\n"));
        }
        body.push_str("  EOS\n");
    }
    body.push_str("end\n");
    Ok(body)
}

pub fn zip(source: &Path, output: &Path) -> Result<()> {
    Command::new("ditto")
        .args(["-c", "-k", "--keepParent"])
        .arg(source)
        .arg(output)
        .run()
}

pub fn package(ws: &Workspace, app: &Product) -> Result<()> {
    let dest = app.releases();
    ensure!(
        fs::symlink_metadata(&dest).is_err(),
        "immutable output already exists: {}",
        dest.display()
    );
    let fingerprint = inputs(ws, app)?;
    let identity = sign::Identity::distribution(app)?;
    let key = sign::key(app)?;
    ensure!(
        offline::public_key(&key).map_err(anyhow::Error::msg)? == app.key,
        "wrong update signing key for {}",
        app.name
    );
    verify::native(std::slice::from_ref(app))?;
    let parent = dest.parent().unwrap();
    fs::create_dir_all(parent)?;
    let staging = tempfile::tempdir_in(parent)?;
    let work = staging.path().canonicalize()?;
    let dir = work.join("output");
    fs::create_dir(&dir)?;
    fs::write(dir.join(INPUTS), fingerprint)?;
    let bundle = build::bundle(ws, app, &dir, &work, &identity)?;
    if app.is_hub() {
        let submission = work.join("submission.zip");
        zip(&bundle, &submission)?;
        identity.notarize(&submission, &bundle)?;
    }
    let archive = dir.join(app.asset("zip"));
    zip(&bundle, &archive)?;
    let volume = work.join("volume");
    fs::create_dir(&volume)?;
    Command::new("ditto")
        .arg(&bundle)
        .arg(volume.join(app.bundle()))
        .run()?;
    symlink("/Applications", volume.join("Applications"))?;
    let dmg = dir.join(app.asset("dmg"));
    Command::new("hdiutil")
        .args(["create", "-quiet", "-volname", &app.name, "-srcfolder"])
        .arg(volume)
        .args(["-format", "UDZO"])
        .arg(&dmg)
        .run()?;
    identity.apply(&dmg, None, None)?;
    identity.notarize(&dmg, &dmg)?;
    let doc = UpdateManifest {
        version: app.version.clone(),
        build: app.build(),
        min_macos: MINIMUM.into(),
        arch: "universal".into(),
        url: app.link(),
        size: 0,
        sha256: String::new(),
        notes: env::var("RELEASE_NOTES").unwrap_or_default(),
        ed25519_sig: String::new(),
    };
    let raw = offline::sign(
        &key,
        &app.slug,
        app.id(),
        &app.key,
        doc,
        &fs::read(&archive)?,
    )
    .map_err(anyhow::Error::msg)?;
    fs::write(dir.join(MANIFEST), raw)?;
    fs::write(dir.join(SUMS), checksums(app, &dir)?)?;
    fs::write(
        dir.join(format!("{}.rb", app.slug)),
        cask(app, &digest(&archive)?)?,
    )?;
    ready(ws, app, &dir)?;
    filesystem::publish(&dir, &dest)?;
    println!("{}", dest.display());
    Ok(())
}

struct Mount(PathBuf);
impl Mount {
    fn attach(dmg: &Path, mount: PathBuf) -> Result<Self> {
        Command::new("hdiutil")
            .args(["attach", "-quiet", "-readonly", "-nobrowse", "-mountpoint"])
            .arg(&mount)
            .arg(dmg)
            .run()?;
        Ok(Self(mount))
    }
    fn detach(mut self) -> Result<()> {
        Command::new("hdiutil")
            .args(["detach", "-quiet"])
            .arg(&self.0)
            .run()?;
        self.0.clear();
        Ok(())
    }
}
impl Drop for Mount {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() {
            let _ = Command::new("hdiutil")
                .args(["detach", "-quiet"])
                .arg(&self.0)
                .status();
        }
    }
}

/// Verify the delivered bytes independently of the current source layout.
pub fn audit(app: &Product, dir: &Path) -> Result<UpdateManifest> {
    let archive = dir.join(app.asset("zip"));
    let dmg = dir.join(app.asset("dmg"));
    let original = dir.join(app.bundle());
    ensure!(
        fs::read_to_string(dir.join(SUMS))? == checksums(app, dir)?,
        "unexpected checksums for {}",
        app.name
    );
    let raw = fs::read(dir.join(MANIFEST))?;
    let doc = UpdateManifest::from_json_bytes(&raw).map_err(anyhow::Error::msg)?;
    ensure!(
        doc.version == app.version
            && doc.build == app.build()
            && doc.arch == "universal"
            && doc.min_macos == MINIMUM
            && doc.url == app.link(),
        "unexpected manifest identity"
    );
    offline::verify(&app.slug, app.id(), &app.key, &raw, &fs::read(&archive)?)
        .map_err(anyhow::Error::msg)?;
    verify::bundle(app, &original, true)?;
    let rb = dir.join(format!("{}.rb", app.slug));
    Command::new("/usr/bin/ruby").arg("-c").arg(&rb).run()?;
    let content = fs::read_to_string(rb)?.replace("#{version}", &app.version);
    ensure!(
        content.contains(&format!("sha256 \"{}\"", doc.sha256))
            && content.contains(&format!("url \"{}\"", doc.url))
            && !content.contains("depends_on arch:")
            && content.contains("depends_on macos: :ventura"),
        "incorrect cask archive or platform"
    );
    Command::new("codesign")
        .args(["--verify", "--strict"])
        .arg(&dmg)
        .run()?;
    sign::check_leaf(app, &dmg)?;
    Command::new("hdiutil")
        .args(["verify", "-quiet"])
        .arg(&dmg)
        .run()?;
    let tmp = tempfile::tempdir()?;
    let extracted = tmp.path().join("extracted");
    Command::new("ditto")
        .args(["-x", "-k"])
        .arg(&archive)
        .arg(&extracted)
        .run()?;
    let compare = |folder: &Path| {
        Command::new("diff")
            .arg("-qr")
            .arg(&original)
            .arg(folder.join(app.bundle()))
            .run()
    };
    compare(&extracted)?;
    let mounted = Mount::attach(&dmg, tmp.path().join("mount"))?;
    compare(&mounted.0)?;
    verify::bundle(app, &mounted.0.join(app.bundle()), true)?;
    mounted.detach()?;
    println!("PASS artifacts {} {}", app.name, app.tag());
    Ok(doc)
}

/// Only a byte-for-byte match to the current build inputs may be published.
pub fn ready(ws: &Workspace, app: &Product, dir: &Path) -> Result<UpdateManifest> {
    ensure!(
        fs::read_to_string(dir.join(INPUTS))? == inputs(ws, app)?,
        "release sources changed since packaging"
    );
    let doc = audit(app, dir)?;
    if fs::read_to_string(dir.join(format!("{}.rb", app.slug)))? != cask(app, &doc.sha256)? {
        return Err(anyhow!("cask differs from current metadata"));
    }
    if app.is_hub() {
        for path in [app.bundle(), app.asset("dmg")] {
            sign::validate_ticket(&dir.join(path))?;
        }
    }
    Ok(doc)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn products_have_scoped_identifiers_and_casks() {
        let ws = Workspace::load().unwrap();
        let mut tags = std::collections::HashSet::new();
        for p in &ws.products {
            let body = cask(p, &"a".repeat(64)).unwrap();
            assert!(tags.insert(p.source_tag()));
            assert!(body.replace("#{version}", &p.version).contains(&p.link()));
            assert!(!body.contains("xattr") && !body.contains("depends_on arch:"));
            assert_eq!(body.contains("not notarized"), !p.is_hub());
        }
    }
}
