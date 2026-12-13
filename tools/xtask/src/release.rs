//! All network mutations are confined to publish. No build or verification stage calls it.
use crate::{
    package::{self, digest},
    process::Run,
    workspace::{Product, SOURCE, Workspace},
};
use anyhow::{Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{fs, process::Command};

fn correct_origin(url: &str) -> bool {
    [
        "https://github.com/",
        "git@github.com:",
        "ssh://git@github.com/",
    ]
    .iter()
    .any(|prefix| url.strip_suffix(".git").unwrap_or(url) == format!("{prefix}{SOURCE}"))
}
fn git(args: &[&str]) -> Result<String> {
    Command::new("git").args(args).read()
}
fn release_absent(repo: &str, tag: &str) -> Result<()> {
    let existing = Command::new("gh")
        .args([
            "api",
            "--paginate",
            &format!("repos/{repo}/releases"),
            "--jq",
            ".[].tag_name",
        ])
        .read()?;
    ensure!(
        !existing.lines().any(|t| t == tag),
        "{repo} already contains {tag}"
    );
    let tags = Command::new("gh")
        .args([
            "api",
            "--paginate",
            &format!("repos/{repo}/tags"),
            "--jq",
            ".[].name",
        ])
        .read()?;
    ensure!(
        !tags.lines().any(|t| t == tag),
        "{repo} already contains tag {tag}"
    );
    Ok(())
}

pub fn publish(ws: &Workspace, app: &Product, version: &str) -> Result<()> {
    ensure!(
        version == app.version,
        "release requires the exact current version {}",
        app.version
    );
    let dir = app.releases();
    let doc = package::ready(ws, app, &dir)?;
    ensure!(
        git(&["status", "--porcelain", "--untracked-files=all"])?.is_empty(),
        "commit all inputs first"
    );
    ensure!(
        git(&["branch", "--show-current"])? == "main",
        "publish only from main"
    );
    for args in [
        vec!["remote", "get-url", "--all", "origin"],
        vec!["remote", "get-url", "--push", "--all", "origin"],
    ] {
        ensure!(
            correct_origin(&git(&args)?),
            "unexpected remote for MacTool"
        );
    }
    let active = Command::new("gh")
        .args([
            "api",
            &format!("repos/{SOURCE}"),
            "--jq",
            ".private and (.archived | not)",
        ])
        .read()?;
    ensure!(
        active == "true",
        "expected active private MacTool repository"
    );
    let head = git(&["rev-parse", "HEAD"])?;
    ensure!(
        git(&["ls-remote", "--refs", "origin", "refs/heads/main"])?
            == format!("{head}\trefs/heads/main"),
        "push verified HEAD to main first"
    );
    let tag = app.tag();
    let repo = app.repo();
    let source_tag = app.source_tag();
    let destinations = [(SOURCE, source_tag.as_str()), (repo.as_str(), tag.as_str())];
    for (repo, tag) in destinations {
        release_absent(repo, tag)?;
    }
    let rb = format!("{}.rb", app.slug);
    let tap = format!("repos/MistRipple/homebrew-tap/contents/Casks/{rb}");
    let previous = Command::new("gh")
        .args(["api", &tap, "--jq", ".sha"])
        .read()?;
    ensure!(
        previous.len() == 40 && previous.bytes().all(|b| b.is_ascii_hexdigit()),
        "unexpected tap revision"
    );
    let assets = package::assets(app);
    let title = format!("{} {tag}", app.name);
    Command::new("git")
        .args(["push", "origin", &format!("{head}:refs/tags/{source_tag}")])
        .run()?;
    for (remote, release) in destinations {
        let mut cmd = Command::new("gh");
        cmd.args(["release", "create", release])
            .args(assets.iter().map(|n| dir.join(n)))
            .args(["--repo", remote, "--title", &title, "--notes", &doc.notes]);
        if remote == SOURCE {
            cmd.arg("--verify-tag");
        }
        cmd.run()?;
        let tmp = tempfile::tempdir()?;
        Command::new("gh")
            .args(["release", "download", release, "--repo", remote, "--dir"])
            .arg(tmp.path())
            .run()?;
        for asset in &assets {
            ensure!(
                digest(&dir.join(asset))? == digest(&tmp.path().join(asset))?,
                "{remote}: downloaded {asset} differs"
            );
        }
    }
    let content = STANDARD.encode(fs::read(dir.join(&rb))?);
    Command::new("gh")
        .args([
            "api",
            "--silent",
            "--method",
            "PUT",
            &tap,
            "-f",
            &format!("sha={previous}"),
            "-f",
            &format!("message={title}"),
            "-f",
            &format!("content={content}"),
        ])
        .run()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_private_source_repository_is_an_origin() {
        assert!(correct_origin("git@github.com:MistRipple/MacTool.git"));
        assert!(correct_origin("https://github.com/MistRipple/MacTool"));
        assert!(!correct_origin(
            "https://github.com/MistRipple/MacTool.git\nhttps://other"
        ));
        assert!(!correct_origin(
            "https://github.com/MistRipple/tido-releases"
        ));
        assert!(!correct_origin(
            "https://github.com.evil/MistRipple/MacTool"
        ));
    }
}
