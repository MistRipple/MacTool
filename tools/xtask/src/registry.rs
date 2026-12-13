use crate::{
    package,
    workspace::{Product, Workspace},
};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{fs, path::Path};
fn json(file: &Path) -> Result<Value> {
    Ok(serde_json::from_slice(
        &fs::read(file).with_context(|| file.display().to_string())?,
    )?)
}

/// Read the public catalog checkout without running code from it.
pub fn verify(ws: &Workspace) -> Result<()> {
    let root = ws.root.parent().unwrap().join("misthub-registry");
    let registry = json(&root.join("registry.json"))?;
    let apps = registry["apps"].as_array().context("registry apps")?;
    for product in &ws.products {
        let doc = package::audit(product, &product.releases())?;
        if product.is_hub() {
            continue;
        }
        let source = json(&root.join(format!("apps/{}.json", product.slug)))?;
        let mut matches = apps.iter().filter(|v| v["id"] == product.slug);
        let item = matches.next().context("missing product")?;
        ensure!(matches.next().is_none(), "duplicate registry id");
        for key in [
            "id",
            "name",
            "bundleId",
            "appBundleName",
            "arch",
            "minMacOS",
            "caskName",
            "fallbackVersion",
            "fallbackSizeLabel",
            "install",
        ] {
            ensure!(
                !source[key].is_null() && source[key] == item[key],
                "{} registry mismatch for {key}",
                product.name
            );
        }
        verify_channel(product, item)?;
        ensure!(
            item["arch"] == doc.arch
                && item["minMacOS"] == doc.min_macos
                && item["fallbackVersion"] == doc.version,
            "outdated release for {}",
            product.name
        );
        println!("PASS registry {}", product.name);
    }
    Ok(())
}
fn verify_channel(p: &Product, item: &Value) -> Result<()> {
    let origin = format!("https://github.com/{}/releases/", p.repo());
    let install = &item["install"];
    ensure!(
        item["bundleId"] == p.id()
            && item["appBundleName"] == p.bundle()
            && item["caskName"] == p.slug
            && install["mode"] == "ed25519-manifest"
            && install["manifestUrl"] == format!("{origin}latest/download/latest.json")
            && install["signingPrefix"] == format!("{}-update-v1", p.slug)
            && install["ed25519PublicKey"] == p.key
            && install["allowedDownloadPrefixes"]
                == serde_json::json!([format!("{origin}download/")]),
        "unexpected catalog metadata for {}",
        p.name
    );
    Ok(())
}
