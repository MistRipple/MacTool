use crate::{process::Run, workspace::Product};
use anyhow::{Context, Result, ensure};
use std::{
    env,
    path::{Path, PathBuf},
    process::Command,
};

const LOCAL: &str = "MistRipple Code Signing";
const DEVELOPER: &str = "Developer ID Application: ";
pub enum Identity {
    AdHoc,
    Local,
    Developer { identity: String, profile: String },
}

pub fn allowed(hub: bool, leaf: &str) -> bool {
    if hub {
        leaf.strip_prefix(DEVELOPER)
            .is_some_and(|suffix| !suffix.trim().is_empty())
    } else {
        leaf == LOCAL
    }
}

impl Identity {
    pub fn distribution(app: &Product) -> Result<Self> {
        let custom = env::var("CODESIGN_IDENTITY").ok().filter(|s| !s.is_empty());
        let profile = env::var("MIST_NOTARY_PROFILE")
            .ok()
            .filter(|s| !s.is_empty());
        if !app.is_hub() {
            ensure!(
                profile.is_none() && custom.as_deref().is_none_or(|id| allowed(false, id)),
                "{} requires {LOCAL} and no notary profile",
                app.name
            );
            return Ok(Self::Local);
        }
        let profile = profile.context("MistHub packaging requires MIST_NOTARY_PROFILE")?;
        let identity = if let Some(id) = custom {
            id
        } else {
            let found = Command::new("security")
                .args(["find-identity", "-v", "-p", "codesigning"])
                .read()?;
            let candidates: Vec<_> = found
                .lines()
                .filter_map(|l| l.split('"').nth(1))
                .filter(|l| allowed(true, l))
                .collect();
            ensure!(
                candidates.len() == 1,
                "specify a single Developer ID with CODESIGN_IDENTITY"
            );
            candidates[0].to_owned()
        };
        ensure!(
            allowed(true, &identity),
            "MistHub requires a Developer ID Application certificate"
        );
        Ok(Self::Developer { identity, profile })
    }
    pub fn development(&self) -> bool {
        matches!(self, Self::AdHoc)
    }
    pub fn apply(&self, path: &Path, id: Option<&str>, rights: Option<&Path>) -> Result<()> {
        let mut sign = Command::new("/usr/bin/codesign");
        sign.args(["--force", "--sign"]);
        match self {
            Self::AdHoc => sign.args(["-", "--timestamp=none"]),
            Self::Local => sign.args([LOCAL, "--timestamp=none"]),
            Self::Developer { identity, .. } => {
                sign.args([identity, "--options", "runtime", "--timestamp"])
            }
        };
        if let Some(id) = id {
            sign.args(["--identifier", id]);
        }
        if let Some(rights) = rights {
            sign.arg("--entitlements").arg(rights);
        }
        sign.arg(path).run()
    }
    pub fn notarize(&self, submission: &Path, ticket: &Path) -> Result<()> {
        if let Self::Developer { profile, .. } = self {
            Command::new("xcrun")
                .args(["notarytool", "submit"])
                .arg(submission)
                .args(["--keychain-profile", profile, "--wait"])
                .run()?;
            Command::new("xcrun")
                .args(["stapler", "staple"])
                .arg(ticket)
                .run()?;
            validate_ticket(ticket)?;
        }
        Ok(())
    }
}
pub fn validate_ticket(path: &Path) -> Result<()> {
    Command::new("xcrun")
        .args(["stapler", "validate"])
        .arg(path)
        .run()
}
pub fn check_leaf(app: &Product, path: &Path) -> Result<()> {
    let details = Command::new("/usr/bin/codesign")
        .args(["-dv", "--verbose=4"])
        .arg(path)
        .diagnostics()?;
    let leaf = details
        .lines()
        .find_map(|l| l.strip_prefix("Authority="))
        .context("no signing authority")?;
    ensure!(
        allowed(app.is_hub(), leaf),
        "unexpected code signer for {}",
        path.display()
    );
    Ok(())
}
pub fn key(app: &Product) -> Result<PathBuf> {
    let name = format!("{}_UPDATE_KEY", app.slug.to_ascii_uppercase());
    if let Some(path) = env::var_os(name) {
        return Ok(PathBuf::from(path));
    }
    Ok(PathBuf::from(env::var_os("HOME").context("missing HOME")?)
        .join(".config")
        .join(&app.slug)
        .join("update_signing.key"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signing_policies_are_disjoint() {
        assert!(allowed(true, "Developer ID Application: Test"));
        assert!(allowed(false, LOCAL));
        assert!(!allowed(true, LOCAL));
        assert!(!allowed(false, "Developer ID Application: Test"));
        for id in ["-", DEVELOPER, "", "MistRipple Code Signing (other)"] {
            assert!(!allowed(true, id) && !allowed(false, id));
        }
    }
}
