//! All network mutations are confined to publish. No build or verification stage calls it.
use crate::{
    package::{self, digest},
    process::Run,
    workspace::{Product, SOURCE, Workspace},
};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::Value;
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
fn parse_cask_revision(casks_json: &str, filename: &str) -> Result<Option<String>> {
    let entries: Value = serde_json::from_str(casks_json).context("invalid tap Casks listing")?;
    let items = entries.as_array().context("expected array for tap Casks")?;
    for item in items {
        if item["name"].as_str() == Some(filename) {
            ensure!(
                item["type"].as_str() == Some("file"),
                "unexpected tap entry type for {filename}"
            );
            let sha = item["sha"]
                .as_str()
                .context("missing tap entry sha")?
                .to_owned();
            ensure!(
                sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit()),
                "unexpected tap revision"
            );
            return Ok(Some(sha));
        }
    }
    Ok(None)
}

fn cask_put_args<'a>(
    tap: &'a str,
    previous: Option<&'a str>,
    title: &'a str,
    content: &'a str,
) -> Vec<(String, String)> {
    let mut args = vec![
        ("message".to_owned(), format!("message={title}")),
        ("content".to_owned(), format!("content={content}")),
    ];
    if let Some(sha) = previous {
        args.insert(0, ("sha".to_owned(), format!("sha={sha}")));
    }
    let _ = tap;
    args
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
    let casks_dir = "repos/MistRipple/homebrew-tap/contents/Casks";
    let casks_listing = Command::new("gh").args(["api", casks_dir]).read()?;
    let previous = parse_cask_revision(&casks_listing, &rb)?;
    let tap = format!("{casks_dir}/{rb}");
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
    let mut put = Command::new("gh");
    put.args(["api", "--silent", "--method", "PUT", &tap]);
    for (_, field) in cask_put_args(&tap, previous.as_deref(), &title, &content) {
        put.args(["-f", &field]);
    }
    if let Err(err) = put.run() {
        if previous.is_none() {
            bail!("creating new tap cask {tap} failed (possible concurrent creation): {err}");
        }
        return Err(err);
    }
    Ok(())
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

    #[test]
    fn tap_cask_revision_handles_existing_missing_and_invalid_entries() {
        let sha = "0123456789abcdef0123456789abcdef01234567";
        let listing = serde_json::json!([
            {"name": "tido.rb", "type": "file", "sha": sha}
        ])
        .to_string();
        assert_eq!(
            parse_cask_revision(&listing, "tido.rb").unwrap().as_deref(),
            Some(sha)
        );
        assert_eq!(parse_cask_revision(&listing, "sifto.rb").unwrap(), None);

        let dir_conflict = serde_json::json!([
            {"name": "sifto.rb", "type": "dir", "sha": sha}
        ])
        .to_string();
        assert!(parse_cask_revision(&dir_conflict, "sifto.rb").is_err());

        let bad_sha = serde_json::json!([
            {"name": "sifto.rb", "type": "file", "sha": "short"}
        ])
        .to_string();
        assert!(parse_cask_revision(&bad_sha, "sifto.rb").is_err());
    }

    #[test]
    fn cask_put_omits_sha_only_for_new_casks() {
        let created = cask_put_args(
            "repos/MistRipple/homebrew-tap/contents/Casks/sifto.rb",
            None,
            "Sifto v0.1.0",
            "YWJj",
        );
        assert!(created.iter().all(|(k, _)| k != "sha"));
        let updated = cask_put_args(
            "repos/MistRipple/homebrew-tap/contents/Casks/sifto.rb",
            Some("0123456789abcdef0123456789abcdef01234567"),
            "Sifto v0.1.1",
            "YWJj",
        );
        assert_eq!(updated[0].0, "sha");
    }
}
