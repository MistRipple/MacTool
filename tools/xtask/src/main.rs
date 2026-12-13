//! One workspace entry point. Only an explicit release writes to remote repositories.
mod build;
mod default_app;
mod fixture;
mod icons;
mod package;
mod process;
mod registry;
mod release;
mod sign;
mod verify;
mod workspace;

use anyhow::{Result, bail, ensure};
use mistkit::signing::offline;
use std::path::Path;
use workspace::Workspace;

const HELP: &str = "cargo xtask <command>
  build <app> | icon <app>
  verify <app|all> [--stage native|bundles]
  transactions | registry | audit <app|all>
  keygen <new-file> | pubkey <file> | check-key <app>
  package <app> | release <app> <exact-version>
  default-app velo all|images|restore | default-app zipo all|restore";

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let argv: Vec<_> = args.iter().map(String::as_str).collect();
    if matches!(argv.as_slice(), [] | ["--help"] | ["help"]) {
        println!("{HELP}");
        return Ok(());
    }
    let ws = Workspace::load()?;
    ensure!(
        std::env::current_dir()?.canonicalize()? == ws.root,
        "run cargo xtask at the workspace root"
    );
    let one = |slug: &str| ws.select(slug, false).map(|s| &s[0]);
    match argv.as_slice() {
        ["build", slug] => build::development(&ws, one(slug)?),
        ["icon", slug] => icons::preview(one(slug)?),
        ["verify", slug, "--stage", "native"] => verify::native(ws.select(slug, true)?),
        ["verify", slug, "--stage", "bundles"] => verify::universal(&ws, ws.select(slug, true)?),
        ["verify", slug] => {
            let apps = ws.select(slug, true)?;
            verify::native(apps)?;
            verify::universal(&ws, apps)
        }
        ["transactions"] => fixture::run(&ws),
        ["audit", slug] => {
            for app in ws.select(slug, true)? {
                package::audit(app, &app.releases())?;
            }
            Ok(())
        }
        ["registry"] => registry::verify(&ws),
        ["package", slug] => package::package(&ws, one(slug)?),
        ["release", slug, version] => release::publish(&ws, one(slug)?, version),
        ["keygen", path] => {
            println!("{}", offline::generate(Path::new(path))?);
            Ok(())
        }
        ["pubkey", path] => {
            println!(
                "{}",
                offline::public_key(Path::new(path)).map_err(anyhow::Error::msg)?
            );
            Ok(())
        }
        ["check-key", slug] => {
            let p = one(slug)?;
            ensure!(
                offline::public_key(&sign::key(p)?).map_err(anyhow::Error::msg)? == p.key,
                "key mismatch for {slug}"
            );
            println!("PASS signing key {slug}");
            Ok(())
        }
        ["default-app", slug, mode] => default_app::run(one(slug)?, mode),
        _ => bail!("{HELP}"),
    }
}
