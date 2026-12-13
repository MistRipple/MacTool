use crate::process::Run;
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::{
    collections::BTreeSet,
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

pub const SOURCE: &str = "MistRipple/MacTool";
pub const MINIMUM: &str = "13.0";
pub const TARGETS: [(&str, &str); 2] = [
    ("arm64", "aarch64-apple-darwin"),
    ("x86_64", "x86_64-apple-darwin"),
];

pub struct Workspace {
    pub root: PathBuf,
    pub target: PathBuf,
    pub products: Vec<Product>,
}
pub struct Product {
    pub dir: PathBuf,
    pub name: String,
    pub slug: String,
    pub version: String,
    pub key: String,
    pub info: Value,
    pub extension: Option<Value>,
    pub distribution: Value,
}
pub fn plist(file: &Path) -> Result<Value> {
    let raw = Command::new("/usr/bin/plutil")
        .args(["-convert", "json", "-o", "-"])
        .arg(file)
        .read()?;
    Ok(serde_json::from_str(&raw)?)
}
pub fn field<'a>(obj: &'a Value, key: &str) -> Result<&'a str> {
    obj[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .with_context(|| format!("missing or empty {key}"))
}
impl Workspace {
    pub fn load() -> Result<Self> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()?;
        ensure!(
            env::current_dir()?.canonicalize()?.starts_with(&root),
            "wrong workspace"
        );
        let meta: Value = serde_json::from_str(
            &Command::new("cargo")
                .args(["metadata", "--locked", "--format-version=1", "--no-deps"])
                .read()?,
        )?;
        ensure!(
            Path::new(field(&meta, "workspace_root")?) == root,
            "wrong workspace"
        );
        let target = PathBuf::from(field(&meta, "target_directory")?);
        let mut products = Vec::new();
        let mut ids = BTreeSet::new();
        let mut keys = BTreeSet::new();
        for package in meta["packages"].as_array().context("missing packages")? {
            let dir = Path::new(field(package, "manifest_path")?)
                .parent()
                .context("missing package directory")?
                .to_owned();
            if dir == root.join("crates/mistkit") || dir == root.join("tools/xtask") {
                continue;
            }
            let name = dir
                .file_name()
                .and_then(|s| s.to_str())
                .context("invalid product name")?
                .to_owned();
            let slug = field(package, "name")?.to_owned();
            ensure!(
                dir.parent() == Some(&root.join("apps"))
                    && !dir.is_symlink()
                    && name.starts_with(|c: char| c.is_ascii_uppercase())
                    && name.bytes().all(|b| b.is_ascii_alphanumeric())
                    && slug == name.to_ascii_lowercase(),
                "unexpected package {}",
                dir.display()
            );
            let binaries: Vec<_> = package["targets"]
                .as_array()
                .context("targets")?
                .iter()
                .filter(|t| t["kind"] == serde_json::json!(["bin"]))
                .collect();
            ensure!(
                binaries.len() == 1 && binaries[0]["name"] == slug,
                "expected one native executable for {name}"
            );
            let info = plist(&dir.join("assets/Info.plist"))?;
            let version = field(package, "version")?.to_owned();
            let ext = dir.join("assets/Extension-Info.plist");
            let extension = ext.exists().then(|| plist(&ext)).transpose()?;
            ensure!(
                extension.is_some() == dir.join("extension").is_dir(),
                "{name} extension configuration"
            );
            for data in std::iter::once(&info).chain(&extension) {
                let id = field(data, "CFBundleIdentifier")?;
                let exe = field(data, "CFBundleExecutable")?;
                ensure!(
                    ids.insert(id.to_owned())
                        && exe.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                        && data["CFBundleShortVersionString"] == version
                        && data["CFBundleVersion"] == info["CFBundleVersion"]
                        && field(data, "CFBundleVersion")?.parse::<u32>()? > 0
                        && data["LSMinimumSystemVersion"] == MINIMUM,
                    "invalid bundle metadata for {name}"
                );
            }
            let key = fs::read_to_string(dir.join("assets/update-public-key.hex"))?
                .trim()
                .to_owned();
            ensure!(
                key.len() == 64
                    && key.bytes().all(|b| b.is_ascii_hexdigit())
                    && keys.insert(key.to_ascii_lowercase()),
                "invalid or reused key for {name}"
            );
            let distribution = package["metadata"]["distribution"].clone();
            field(&distribution, "description")?;
            ensure!(
                distribution["trash"].is_array() && distribution["launch_agent"].is_boolean(),
                "invalid distribution metadata for {name}"
            );
            products.push(Product {
                dir,
                name,
                slug,
                version,
                key,
                info,
                extension,
                distribution,
            });
        }
        products.sort_by(|a, b| a.slug.cmp(&b.slug));
        ensure!(!products.is_empty(), "no apps");
        Ok(Self {
            root,
            target,
            products,
        })
    }
    pub fn select(&self, selector: &str, all: bool) -> Result<&[Product]> {
        if selector == "all" && all {
            return Ok(&self.products);
        }
        if let Some(p) = self.products.iter().find(|p| p.slug == selector) {
            return Ok(std::slice::from_ref(p));
        }
        bail!(
            "expected {}one of {}",
            if all { "all or " } else { "" },
            self.products
                .iter()
                .map(|p| p.slug.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )
    }
}
impl Product {
    pub fn id(&self) -> &str {
        self.info["CFBundleIdentifier"]
            .as_str()
            .expect("validated identity")
    }
    pub fn build(&self) -> u32 {
        self.info["CFBundleVersion"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap()
    }
    pub fn tag(&self) -> String {
        format!("v{}", self.version)
    }
    pub fn source_tag(&self) -> String {
        format!("{}-{}", self.slug, self.tag())
    }
    pub fn repo(&self) -> String {
        format!("MistRipple/{}-releases", self.slug)
    }
    pub fn bundle(&self) -> String {
        format!("{}.app", self.name)
    }
    pub fn asset(&self, suffix: &str) -> String {
        format!("{}-{}-universal.{suffix}", self.name, self.tag())
    }
    pub fn link(&self) -> String {
        format!(
            "https://github.com/{}/releases/download/{}/{}",
            self.repo(),
            self.tag(),
            self.asset("zip")
        )
    }
    pub fn releases(&self) -> PathBuf {
        Path::new("dist/releases").join(&self.name).join(self.tag())
    }
    pub fn development(&self) -> PathBuf {
        Path::new("dist/development").join(&self.name)
    }
    pub fn is_hub(&self) -> bool {
        self.slug == "misthub"
    }
}
