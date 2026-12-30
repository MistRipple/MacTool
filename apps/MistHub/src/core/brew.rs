//! Native, zero-`sudo`, zero-background-overhead Homebrew manager engine.
//!
//! Reads Homebrew state on demand using bounded, cancellable subprocess calls
//! with `HOMEBREW_NO_AUTO_UPDATE=1` and `NONINTERACTIVE=1`, computes real disk
//! sizes directly in Rust without following symlinks, and ranks local catalog
//! searches straight from Homebrew's cached name lists.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{
    Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::Duration;

use serde_json::Value;

use crate::core::Lang;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrewPkgPhase {
    Queued,
    Active,
    Done,
}

#[derive(Default)]
struct BrewProgressTracker {
    targets: HashSet<String>,
    active: HashSet<String>,
    completed: HashSet<String>,
    entered_sequential: bool,
}

#[derive(Default)]
pub struct BrewProgress {
    cancelled: AtomicBool,
    rev: AtomicU64,
    detail: Mutex<(String, String)>,
    tracker: Mutex<BrewProgressTracker>,
}

fn normalize_brew_pkg_token(raw: &str) -> Option<String> {
    let trimmed = raw
        .trim()
        .trim_matches(|c: char| matches!(c, ',' | ':' | ';' | '\'' | '"' | '`' | '(' | ')'));
    if trimmed.is_empty() {
        return None;
    }
    let short = trimmed.rsplit('/').next().unwrap_or(trimmed);
    if short.is_empty()
        || short.chars().all(|c| c.is_ascii_digit())
        || short.starts_with('-')
        || short.starts_with("http")
    {
        return None;
    }
    Some(short.to_ascii_lowercase())
}

impl BrewProgress {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    pub fn stop(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    pub fn rev(&self) -> u64 {
        self.rev.load(Ordering::Acquire)
    }

    pub fn set_targets<I, S>(&self, names: I)
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        if let Ok(mut tr) = self.tracker.lock() {
            tr.targets.clear();
            tr.active.clear();
            tr.completed.clear();
            tr.entered_sequential = false;
            for n in names {
                if let Some(norm) = normalize_brew_pkg_token(n.as_ref()) {
                    tr.targets.insert(norm);
                }
            }
            self.rev.fetch_add(1, Ordering::Release);
        }
    }

    pub fn pkg_phase(&self, name: &str) -> Option<BrewPkgPhase> {
        let norm = normalize_brew_pkg_token(name)?;
        let tr = self.tracker.lock().ok()?;
        if !tr.targets.contains(&norm) {
            return None;
        }
        if tr.completed.contains(&norm) {
            Some(BrewPkgPhase::Done)
        } else if tr.active.contains(&norm) || !tr.entered_sequential {
            Some(BrewPkgPhase::Active)
        } else {
            Some(BrewPkgPhase::Queued)
        }
    }

    pub fn batch_counts(&self) -> (usize, usize, bool) {
        self.tracker
            .lock()
            .map(|tr| {
                (
                    tr.completed.len(),
                    tr.targets.len(),
                    !tr.active.is_empty() || !tr.entered_sequential,
                )
            })
            .unwrap_or((0, 0, false))
    }

    pub fn observe_stream_line(&self, line: &str) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return;
        }
        // Completion markers:
        // - Formula: "🍺  /opt/homebrew/Cellar/ghidra/12.2: 1,234 files, 775MB"
        // - Cask:    "🍺  orbstack was successfully upgraded!" / "... installed!"
        if trimmed.starts_with('🍺') {
            let body = trimmed.trim_start_matches('🍺').trim();
            let completed = if let Some(idx) = body.find("/Cellar/") {
                let after = &body[idx + "/Cellar/".len()..];
                after.split('/').next().and_then(normalize_brew_pkg_token)
            } else if body.contains("was successfully upgraded")
                || body.contains("was successfully installed")
            {
                body.split_whitespace()
                    .next()
                    .and_then(normalize_brew_pkg_token)
            } else {
                None
            };
            if let Some(pkg) = completed
                && let Ok(mut tr) = self.tracker.lock()
                && (tr.targets.is_empty() || tr.targets.contains(&pkg))
            {
                let changed = tr.active.remove(&pkg) | tr.completed.insert(pkg);
                if changed {
                    self.rev.fetch_add(1, Ordering::Release);
                }
            }
            return;
        }

        let Some(rest) = trimmed.strip_prefix("==>") else {
            return;
        };
        let rest = rest.trim();

        // Parallel fetch summary: "==> Fetching downloads for: foo, bar, baz"
        if let Some(list) = rest.strip_prefix("Fetching downloads for:") {
            if let Ok(mut tr) = self.tracker.lock() {
                let mut changed = false;
                for tok in list.split(',') {
                    if let Some(pkg) = normalize_brew_pkg_token(tok)
                        && tr.targets.contains(&pkg)
                        && !tr.completed.contains(&pkg)
                    {
                        changed |= tr.active.insert(pkg);
                    }
                }
                if changed {
                    self.rev.fetch_add(1, Ordering::Release);
                }
            }
            return;
        }

        // Sequential bottle pouring: "==> Pouring foo--1.2.3.arm64_sequoia.bottle.tar.gz"
        if let Some(after) = rest.strip_prefix("Pouring ") {
            let pkg_raw = after.split("--").next().unwrap_or(after);
            if let Some(pkg) = normalize_brew_pkg_token(pkg_raw) {
                self.mark_active(pkg, true);
            }
            return;
        }

        // Sequential upgrade/install:
        // "==> Upgrading foo", "==> Upgrading Cask orbstack", "==> Installing foo"
        let (verb_rest, sequential) = if let Some(after) = rest.strip_prefix("Upgrading ") {
            (after.trim(), true)
        } else if let Some(after) = rest.strip_prefix("Installing ") {
            (after.trim(), true)
        } else if let Some(after) = rest.strip_prefix("Fetching ") {
            (after.trim(), false)
        } else {
            return;
        };

        let mut parts = verb_rest.split_whitespace();
        let Some(first) = parts.next() else {
            return;
        };
        // Skip headers like "Upgrading 3 outdated packages:", "Installing dependencies for ...",
        // "Fetching downloads ..."
        if first.chars().all(|c| c.is_ascii_digit())
            || first.eq_ignore_ascii_case("dependencies")
            || first.eq_ignore_ascii_case("downloads")
        {
            return;
        }
        let target_tok =
            if first.eq_ignore_ascii_case("cask") || first.eq_ignore_ascii_case("formula") {
                match parts.next() {
                    Some(t) => t,
                    None => return,
                }
            } else {
                first
            };
        if let Some(pkg) = normalize_brew_pkg_token(target_tok) {
            self.mark_active(pkg, sequential);
        }
    }

    fn mark_active(&self, pkg: String, sequential: bool) {
        if let Ok(mut tr) = self.tracker.lock() {
            if !tr.targets.is_empty() && !tr.targets.contains(&pkg) {
                return;
            }
            if tr.completed.contains(&pkg) {
                return;
            }
            let mut changed = false;
            if sequential {
                if !tr.entered_sequential {
                    tr.entered_sequential = true;
                    changed = true;
                }
                if tr.active.len() != 1 || !tr.active.contains(&pkg) {
                    tr.active.clear();
                    tr.active.insert(pkg);
                    changed = true;
                }
            } else {
                changed |= tr.active.insert(pkg);
            }
            if changed {
                self.rev.fetch_add(1, Ordering::Release);
            }
        }
    }

    pub fn set_detail(&self, zh: impl Into<String>, en: impl Into<String>) {
        if let Ok(mut d) = self.detail.lock() {
            *d = (zh.into(), en.into());
        }
    }

    pub fn detail(&self, lang: Lang) -> String {
        self.detail
            .lock()
            .map(|d| match lang {
                Lang::Zh => d.0.clone(),
                Lang::En => d.1.clone(),
            })
            .unwrap_or_default()
    }
}

pub const OFFICIAL_INSTALL_CMD: &str = "/bin/bash -c \"$(curl -fsSL https://raw.githubusercontent.com/Homebrew/install/HEAD/install.sh)\"";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrewEnv {
    pub bin: PathBuf,
    pub prefix: PathBuf,
    pub cellar: PathBuf,
    pub caskroom: PathBuf,
    pub api_cache_dir: PathBuf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BrewKind {
    Formula,
    Cask,
}

impl BrewKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Formula => "Formula",
            Self::Cask => "Cask",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrewServiceStatus {
    Running,
    Stopped,
    Error,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrewServiceAction {
    Start,
    Stop,
    Restart,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BrewInstallState {
    BrewInstalled {
        installed_version: String,
        outdated: bool,
    },
    LocalApp(PathBuf),
    NotInstalled,
}

impl BrewInstallState {
    pub fn is_any_installed(&self) -> bool {
        !matches!(self, Self::NotInstalled)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrewPackage {
    pub name: String,
    pub full_name: String,
    pub display_name: String,
    pub kind: BrewKind,
    pub installed_version: String,
    pub latest_version: String,
    pub desc: String,
    pub homepage: String,
    pub tap: String,
    pub caveats: String,
    pub app_path: Option<PathBuf>,
    pub outdated: bool,
    pub pinned: bool,
    pub installed_on_request: bool,
    pub deprecated: bool,
    pub disabled: bool,
    pub auto_updates: bool,
    pub dependencies: Vec<String>,
    pub used_by: Vec<String>,
    pub is_orphan: bool,
    pub bytes: u64,
    pub has_service: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrewService {
    pub name: String,
    pub service_name: String,
    pub status: BrewServiceStatus,
    pub pid: Option<i32>,
    pub user: Option<String>,
    pub file: Option<String>,
    pub command: Option<String>,
    pub log_path: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrewCatalogItem {
    pub name: String,
    pub full_name: String,
    pub display_name: String,
    pub kind: BrewKind,
    pub version: String,
    pub desc: String,
    pub homepage: String,
    pub tap: String,
    pub caveats: String,
    pub auto_updates: bool,
    pub app_path: Option<PathBuf>,
    pub app_candidates: Vec<PathBuf>,
    pub dependencies: Vec<String>,
    pub install_state: BrewInstallState,
    pub deprecated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrewSnapshot {
    pub env: BrewEnv,
    pub brew_version: String,
    pub packages: Vec<BrewPackage>,
    pub services: Vec<BrewService>,
    pub cleanup_reclaimable_bytes: u64,
    pub cleanup_item_count: usize,
    pub autoremove_names: Vec<String>,
    pub catalog_count: usize,
    pub total_bytes: u64,
}

impl BrewSnapshot {
    pub fn outdated_count(&self) -> usize {
        self.packages.iter().filter(|p| p.outdated).count()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BrewOp {
    Update,
    UpgradeAll,
    Upgrade {
        name: String,
        kind: BrewKind,
    },
    Install {
        name: String,
        kind: BrewKind,
    },
    Uninstall {
        name: String,
        kind: BrewKind,
    },
    Pin {
        name: String,
    },
    Unpin {
        name: String,
    },
    Cleanup,
    Autoremove,
    Service {
        name: String,
        action: BrewServiceAction,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrewOpOutcome {
    pub ok: bool,
    pub cancelled: bool,
    pub needs_sudo: bool,
    pub terminal_cmd: String,
    pub summary_zh: String,
    pub summary_en: String,
    pub detail: String,
}

/// Detect a local Homebrew installation at the standard Apple Silicon or Intel prefix.
pub fn detect(home: &Path) -> Option<BrewEnv> {
    const CANDIDATES: [&str; 2] = ["/opt/homebrew/bin/brew", "/usr/local/bin/brew"];
    let bin = CANDIDATES.iter().map(PathBuf::from).find(|p| p.is_file())?;
    let prefix = bin.parent()?.parent()?.to_path_buf();
    Some(BrewEnv {
        cellar: prefix.join("Cellar"),
        caskroom: prefix.join("Caskroom"),
        api_cache_dir: home.join("Library/Caches/Homebrew/api"),
        bin,
        prefix,
    })
}

fn brew_env_vars(env: &BrewEnv, allow_auto_update: bool) -> Vec<(&'static str, String)> {
    let path_val = format!(
        "{}/bin:{}/sbin:/usr/bin:/bin:/usr/sbin:/sbin",
        env.prefix.display(),
        env.prefix.display()
    );
    let mut vars = vec![
        ("HOMEBREW_NO_ENV_HINTS", "1".to_owned()),
        ("HOMEBREW_NO_INSTALL_CLEANUP", "1".to_owned()),
        ("HOMEBREW_NO_ANALYTICS", "1".to_owned()),
        ("NONINTERACTIVE", "1".to_owned()),
        ("PATH", path_val),
    ];
    if !allow_auto_update {
        vars.push(("HOMEBREW_NO_AUTO_UPDATE", "1".to_owned()));
    }
    vars
}

fn as_env_refs<'a>(vars: &'a [(&'static str, String)]) -> Vec<(&'a str, &'a str)> {
    vars.iter().map(|(k, v)| (*k, v.as_str())).collect()
}

pub fn terminal_command_for(op: &BrewOp) -> String {
    match op {
        BrewOp::Update => "brew update".into(),
        BrewOp::UpgradeAll => "brew upgrade".into(),
        BrewOp::Upgrade { name, kind } => match kind {
            BrewKind::Formula => format!("brew upgrade --formula {name}"),
            BrewKind::Cask => format!("brew upgrade --cask {name}"),
        },
        BrewOp::Install { name, kind } => match kind {
            BrewKind::Formula => format!("brew install --formula {name}"),
            BrewKind::Cask => format!("brew install --cask {name}"),
        },
        BrewOp::Uninstall { name, kind } => match kind {
            BrewKind::Formula => format!("brew uninstall --formula {name}"),
            BrewKind::Cask => format!("brew uninstall --cask {name}"),
        },
        BrewOp::Pin { name } => format!("brew pin {name}"),
        BrewOp::Unpin { name } => format!("brew unpin {name}"),
        BrewOp::Cleanup => "brew cleanup".into(),
        BrewOp::Autoremove => "brew autoremove".into(),
        BrewOp::Service { name, action } => {
            let verb = match action {
                BrewServiceAction::Start => "start",
                BrewServiceAction::Stop => "stop",
                BrewServiceAction::Restart => "restart",
            };
            format!("brew services {verb} {name}")
        }
    }
}

pub fn detect_needs_sudo(output: &str) -> bool {
    let low = output.to_ascii_lowercase();
    low.contains("a terminal is required")
        || low.contains("password is required")
        || low.contains("no tty present")
        || low.contains("requires sudo")
        || low.contains("sudo:")
        || low.contains("permission denied")
        || low.contains("cannot read password")
}

fn parse_str_field(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn parse_caveats(v: &Value) -> String {
    v.get("caveats")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_owned()
}

fn expand_tilde(home: &Path, raw: &str) -> PathBuf {
    if raw == "~" {
        home.to_path_buf()
    } else if let Some(rest) = raw.strip_prefix("~/") {
        home.join(rest)
    } else {
        PathBuf::from(raw)
    }
}

fn ends_with_app(raw: &str) -> bool {
    raw.len() > 4 && raw[raw.len() - 4..].eq_ignore_ascii_case(".app")
}

fn push_unique_path(out: &mut Vec<PathBuf>, candidate: PathBuf) {
    if !out.contains(&candidate) {
        out.push(candidate);
    }
}

fn cask_app_candidates(home: &Path, c: &Value, display_name: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let user_apps = home.join("Applications");
    let sys_apps = Path::new("/Applications");
    if let Some(artifacts) = c.get("artifacts").and_then(Value::as_array) {
        for obj in artifacts {
            let Some(map) = obj.as_object() else {
                continue;
            };
            if !map.contains_key("app") {
                continue;
            }
            if let Some(target) = map.get("target").and_then(Value::as_str)
                && ends_with_app(target)
            {
                push_unique_path(&mut out, expand_tilde(home, target));
            }
            if let Some(arr) = map.get("app").and_then(Value::as_array) {
                for elem in arr {
                    if let Some(s) = elem.as_str()
                        && ends_with_app(s)
                    {
                        if s.starts_with('/') || s.starts_with("~/") {
                            push_unique_path(&mut out, expand_tilde(home, s));
                        }
                        if let Some(file_name) = Path::new(s).file_name() {
                            push_unique_path(&mut out, sys_apps.join(file_name));
                            push_unique_path(&mut out, user_apps.join(file_name));
                        }
                    } else if let Some(t) = elem.get("target").and_then(Value::as_str)
                        && ends_with_app(t)
                    {
                        if t.starts_with('/') || t.starts_with("~/") {
                            push_unique_path(&mut out, expand_tilde(home, t));
                        } else {
                            push_unique_path(&mut out, sys_apps.join(t));
                            push_unique_path(&mut out, user_apps.join(t));
                        }
                    }
                }
            }
        }
    }
    if out.is_empty()
        && !display_name.is_empty()
        && !display_name.contains('/')
        && !display_name.contains("..")
    {
        let bundle = format!("{display_name}.app");
        push_unique_path(&mut out, sys_apps.join(&bundle));
        push_unique_path(&mut out, user_apps.join(&bundle));
    }
    out
}

fn resolve_existing_app(candidates: &[PathBuf]) -> Option<PathBuf> {
    candidates.iter().find(|p| p.is_dir()).cloned()
}

fn parse_formula_entry(f: &Value) -> Option<BrewPackage> {
    let name = f.get("name").and_then(Value::as_str)?.to_owned();
    let full_name = f
        .get("full_name")
        .and_then(Value::as_str)
        .unwrap_or(&name)
        .to_owned();
    let latest_version = f
        .get("versions")
        .and_then(|v| v.get("stable"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let installed_arr = f.get("installed").and_then(Value::as_array);
    let first_inst = installed_arr.and_then(|a| a.first());
    let installed_version = first_inst
        .and_then(|i| i.get("version"))
        .and_then(Value::as_str)
        .unwrap_or(&latest_version)
        .to_owned();
    let installed_on_request = installed_arr
        .map(|arr| {
            arr.iter().any(|i| {
                i.get("installed_on_request")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
            })
        })
        .unwrap_or(false);

    let mut deps: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    if let Some(arr) = f.get("dependencies").and_then(Value::as_array) {
        for item in arr {
            if let Some(s) = item.as_str()
                && seen.insert(s.to_owned())
            {
                deps.push(s.to_owned());
            }
        }
    }
    if let Some(arr) = installed_arr {
        for inst in arr {
            if let Some(rdeps) = inst.get("runtime_dependencies").and_then(Value::as_array) {
                for rd in rdeps {
                    if let Some(s) = rd.get("full_name").and_then(Value::as_str)
                        && seen.insert(s.to_owned())
                    {
                        deps.push(s.to_owned());
                    }
                }
            }
        }
    }

    let has_service = f.get("service").is_some_and(|v| !v.is_null());

    Some(BrewPackage {
        display_name: name.clone(),
        name,
        full_name,
        kind: BrewKind::Formula,
        installed_version,
        latest_version,
        desc: parse_str_field(f, "desc"),
        homepage: parse_str_field(f, "homepage"),
        tap: parse_str_field(f, "tap"),
        caveats: parse_caveats(f),
        app_path: None,
        outdated: f.get("outdated").and_then(Value::as_bool).unwrap_or(false),
        pinned: f.get("pinned").and_then(Value::as_bool).unwrap_or(false),
        installed_on_request,
        deprecated: f
            .get("deprecated")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        disabled: f.get("disabled").and_then(Value::as_bool).unwrap_or(false),
        auto_updates: false,
        dependencies: deps,
        used_by: Vec::new(),
        is_orphan: false,
        bytes: 0,
        has_service,
    })
}

fn parse_cask_entry(c: &Value, home: &Path) -> Option<(BrewPackage, Vec<PathBuf>)> {
    let token = c.get("token").and_then(Value::as_str)?.to_owned();
    let full_name = c
        .get("full_token")
        .and_then(Value::as_str)
        .unwrap_or(&token)
        .to_owned();
    let display_name = c
        .get("name")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&token)
        .to_owned();
    let latest_version = parse_str_field(c, "version");
    let installed_version = c
        .get("installed")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(&latest_version)
        .to_owned();
    let app_candidates = cask_app_candidates(home, c, &display_name);
    let app_path = resolve_existing_app(&app_candidates);
    Some((
        BrewPackage {
            name: token,
            full_name,
            display_name,
            kind: BrewKind::Cask,
            installed_version,
            latest_version,
            desc: parse_str_field(c, "desc"),
            homepage: parse_str_field(c, "homepage"),
            tap: parse_str_field(c, "tap"),
            caveats: parse_caveats(c),
            app_path,
            outdated: c.get("outdated").and_then(Value::as_bool).unwrap_or(false),
            pinned: c.get("pinned").and_then(Value::as_bool).unwrap_or(false),
            installed_on_request: true,
            deprecated: c
                .get("deprecated")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            disabled: c.get("disabled").and_then(Value::as_bool).unwrap_or(false),
            auto_updates: c
                .get("auto_updates")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            dependencies: Vec::new(),
            used_by: Vec::new(),
            is_orphan: false,
            bytes: 0,
            has_service: false,
        },
        app_candidates,
    ))
}

/// Parse `brew info --json=v2 --installed` and compute reverse dependencies + orphan flags.
#[cfg(test)]
pub fn parse_installed_json(raw: &str) -> Result<Vec<BrewPackage>, String> {
    parse_installed_json_with_home(raw, Path::new("/"))
}

/// Parse `brew info --json=v2 --installed`, resolving local Cask `.app` paths under `home`.
pub fn parse_installed_json_with_home(raw: &str, home: &Path) -> Result<Vec<BrewPackage>, String> {
    let val: Value = serde_json::from_str(raw).map_err(|e| format!("invalid brew json: {e}"))?;
    let mut pkgs: Vec<BrewPackage> = Vec::new();
    if let Some(arr) = val.get("formulae").and_then(Value::as_array) {
        for f in arr {
            if let Some(pkg) = parse_formula_entry(f) {
                pkgs.push(pkg);
            }
        }
    }
    if let Some(arr) = val.get("casks").and_then(Value::as_array) {
        for c in arr {
            if let Some((pkg, _)) = parse_cask_entry(c, home) {
                pkgs.push(pkg);
            }
        }
    }

    // Build formula lookup by short name & full_name for reverse-dependency mapping.
    let mut idx_by_key: HashMap<String, usize> = HashMap::new();
    for (i, pkg) in pkgs.iter().enumerate() {
        if pkg.kind == BrewKind::Formula {
            idx_by_key.insert(pkg.name.clone(), i);
            idx_by_key.insert(pkg.full_name.clone(), i);
        }
    }
    let mut reverse: HashMap<usize, Vec<String>> = HashMap::new();
    for pkg in &pkgs {
        if pkg.kind != BrewKind::Formula {
            continue;
        }
        for dep in &pkg.dependencies {
            let short = dep.rsplit('/').next().unwrap_or(dep);
            let target = idx_by_key
                .get(dep)
                .or_else(|| idx_by_key.get(short))
                .copied();
            if let Some(ti) = target
                && pkgs[ti].name != pkg.name
            {
                let list = reverse.entry(ti).or_default();
                if !list.contains(&pkg.name) {
                    list.push(pkg.name.clone());
                }
            }
        }
    }
    for (ti, mut users) in reverse {
        users.sort();
        pkgs[ti].used_by = users;
    }
    for pkg in &mut pkgs {
        pkg.is_orphan =
            pkg.kind == BrewKind::Formula && !pkg.installed_on_request && pkg.used_by.is_empty();
    }
    Ok(pkgs)
}

/// Parse `brew services info --all --json`.
pub fn parse_services_json(raw: &str) -> Vec<BrewService> {
    let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(name) = item.get("name").and_then(Value::as_str) else {
            continue;
        };
        let status_raw = item
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("none")
            .to_ascii_lowercase();
        let running = item
            .get("running")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let status = if running || status_raw == "started" {
            BrewServiceStatus::Running
        } else if status_raw == "error" || status_raw == "unknown" {
            BrewServiceStatus::Error
        } else if status_raw == "stopped" {
            BrewServiceStatus::Stopped
        } else {
            BrewServiceStatus::None
        };
        out.push(BrewService {
            name: name.to_owned(),
            service_name: parse_str_field(&item, "service_name"),
            status,
            pid: item.get("pid").and_then(Value::as_i64).map(|n| n as i32),
            user: item
                .get("user")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            file: item
                .get("file")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            command: item
                .get("command")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            log_path: item
                .get("log_path")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

fn parse_human_size_token(tok: &str) -> Option<u64> {
    let s = tok.trim().trim_end_matches('.');
    let split = s
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(s.len());
    let num: f64 = s[..split].parse().ok()?;
    let unit = s[split..].trim().to_ascii_uppercase();
    let mult = match unit.as_str() {
        "" | "B" => 1.0,
        "KB" | "K" | "KIB" => 1_000.0,
        "MB" | "M" | "MIB" => 1_000_000.0,
        "GB" | "G" | "GIB" => 1_000_000_000.0,
        "TB" | "T" | "TIB" => 1_000_000_000_000.0,
        _ => return None,
    };
    Some((num * mult).max(0.0).round() as u64)
}

/// Parse `brew cleanup --dry-run` output into `(item_count, reclaimable_bytes)`.
pub fn parse_cleanup_dry_run(stdout: &str, stderr: &str) -> (usize, u64) {
    let mut count = 0usize;
    let mut bytes = 0u64;
    for line in stdout.lines().chain(stderr.lines()) {
        let trimmed = line.trim();
        if trimmed.starts_with("Would remove") {
            count += 1;
        }
        if let Some(rest) = trimmed.split("free approximately ").nth(1)
            && let Some(tok) = rest.split_whitespace().next()
            && let Some(parsed) = parse_human_size_token(tok)
        {
            bytes = parsed;
        }
    }
    (count, bytes)
}

/// Parse formula names from `brew autoremove --dry-run`.
pub fn parse_autoremove_dry_run(stdout: &str) -> Vec<String> {
    stdout
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("==>") && !l.contains(' '))
        .map(ToOwned::to_owned)
        .collect()
}

fn rank_name_file(path: &Path, query_low: &str, limit: usize) -> Option<(Vec<String>, usize)> {
    let file = fs::File::open(path).ok()?;
    let reader = BufReader::new(file);
    let mut exact = Vec::new();
    let mut prefix = Vec::new();
    let mut sub = Vec::new();
    let mut total_lines = 0usize;
    for line in reader.lines() {
        let Ok(name) = line else { break };
        let trimmed = name.trim();
        if trimmed.is_empty() {
            continue;
        }
        total_lines += 1;
        if query_low.is_empty() {
            continue;
        }
        let low = trimmed.to_ascii_lowercase();
        if low == query_low {
            exact.push(trimmed.to_owned());
        } else if low.starts_with(query_low) {
            if prefix.len() < limit {
                prefix.push(trimmed.to_owned());
            }
        } else if low.contains(query_low) && sub.len() < limit {
            sub.push(trimmed.to_owned());
        }
    }
    let mut ranked = exact;
    ranked.extend(prefix);
    ranked.extend(sub);
    ranked.truncate(limit);
    Some((ranked, total_lines))
}

/// Rank local Homebrew API name caches (`formula_names.txt` & `cask_names.txt`) instantaneously.
pub fn search_local_name_index(
    api_cache_dir: &Path,
    raw_query: &str,
    max_formulae: usize,
    max_casks: usize,
) -> Option<(Vec<String>, Vec<String>)> {
    let q = raw_query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return Some((Vec::new(), Vec::new()));
    }
    let (formulae, _) = rank_name_file(&api_cache_dir.join("formula_names.txt"), &q, max_formulae)?;
    let (casks, _) = rank_name_file(&api_cache_dir.join("cask_names.txt"), &q, max_casks)?;
    Some((formulae, casks))
}

fn count_lines_fast(path: &Path) -> usize {
    let Ok(file) = fs::File::open(path) else {
        return 0;
    };
    BufReader::new(file)
        .lines()
        .map_while(Result::ok)
        .filter(|l| !l.trim().is_empty())
        .count()
}

/// Symlink-safe recursive disk allocation size inside Cellar/Caskroom.
fn dir_alloc_bytes(root: &Path, prog: &BrewProgress) -> u64 {
    let Ok(meta) = fs::symlink_metadata(root) else {
        return 0;
    };
    if meta.file_type().is_symlink() {
        return 0;
    }
    if meta.is_file() {
        return meta.blocks().saturating_mul(512);
    }
    if !meta.is_dir() {
        return 0;
    }
    let mut total = 0u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if prog.stop() {
            return total;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            let Ok(m) = fs::symlink_metadata(&p) else {
                continue;
            };
            let ft = m.file_type();
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                stack.push(p);
            } else if ft.is_file() {
                total = total.saturating_add(m.blocks().saturating_mul(512));
            }
        }
    }
    total
}

/// Collect a complete on-demand snapshot of installed Homebrew state.
pub fn load_snapshot(home: &Path, prog: &BrewProgress) -> Result<BrewSnapshot, String> {
    let env = detect(home).ok_or_else(|| "Homebrew not installed".to_owned())?;
    let bin = env.bin.to_string_lossy().into_owned();
    let env_vars = brew_env_vars(&env, false);
    let env_refs = as_env_refs(&env_vars);

    prog.set_detail("检测 Homebrew 版本…", "Checking Homebrew version…");
    let ver_out =
        mistkit::process::run_bounded(&bin, &["--version"], Duration::from_secs(5), || {
            prog.stop()
        })?;
    let brew_version = String::from_utf8_lossy(&ver_out.stdout)
        .lines()
        .next()
        .unwrap_or("Homebrew")
        .trim()
        .split('-')
        .next()
        .unwrap_or("Homebrew")
        .to_owned();

    prog.set_detail("读取已安装软件包…", "Loading installed packages…");
    let info_out = mistkit::process::run_streaming_env(
        &bin,
        &["info", "--json=v2", "--installed"],
        &env_refs,
        Duration::from_secs(30),
        || prog.stop(),
        |_| {},
    )?;
    if !info_out.status.success() {
        let err = String::from_utf8_lossy(&info_out.stderr).trim().to_owned();
        return Err(if err.is_empty() {
            "brew info failed".into()
        } else {
            err
        });
    }
    let raw_json = String::from_utf8_lossy(&info_out.stdout);
    let mut packages = parse_installed_json_with_home(&raw_json, home)?;

    prog.set_detail("计算磁盘占用…", "Calculating disk sizes…");
    let mut total_bytes = 0u64;
    for pkg in &mut packages {
        if prog.stop() {
            return Err("cancelled".into());
        }
        let target = match pkg.kind {
            BrewKind::Formula => env.cellar.join(&pkg.name),
            BrewKind::Cask => env.caskroom.join(&pkg.name),
        };
        pkg.bytes = dir_alloc_bytes(&target, prog);
        total_bytes = total_bytes.saturating_add(pkg.bytes);
    }

    if prog.stop() {
        return Err("cancelled".into());
    }
    prog.set_detail("检查服务与可清理项…", "Checking services and cleanup…");
    let services = mistkit::process::run_streaming_env(
        &bin,
        &["services", "info", "--all", "--json"],
        &env_refs,
        Duration::from_secs(12),
        || prog.stop(),
        |_| {},
    )
    .ok()
    .filter(|o| o.status.success())
    .map(|o| parse_services_json(&String::from_utf8_lossy(&o.stdout)))
    .unwrap_or_default();

    let (cleanup_item_count, cleanup_reclaimable_bytes) = mistkit::process::run_streaming_env(
        &bin,
        &["cleanup", "--dry-run"],
        &env_refs,
        Duration::from_secs(15),
        || prog.stop(),
        |_| {},
    )
    .ok()
    .map(|o| {
        parse_cleanup_dry_run(
            &String::from_utf8_lossy(&o.stdout),
            &String::from_utf8_lossy(&o.stderr),
        )
    })
    .unwrap_or((0, 0));

    let autoremove_names = mistkit::process::run_streaming_env(
        &bin,
        &["autoremove", "--dry-run"],
        &env_refs,
        Duration::from_secs(12),
        || prog.stop(),
        |_| {},
    )
    .ok()
    .filter(|o| o.status.success())
    .map(|o| parse_autoremove_dry_run(&String::from_utf8_lossy(&o.stdout)))
    .unwrap_or_default();

    let auto_set: HashSet<&str> = autoremove_names.iter().map(String::as_str).collect();
    for pkg in &mut packages {
        if pkg.kind == BrewKind::Formula && auto_set.contains(pkg.name.as_str()) {
            pkg.is_orphan = true;
        }
    }

    let catalog_count = count_lines_fast(&env.api_cache_dir.join("formula_names.txt"))
        + count_lines_fast(&env.api_cache_dir.join("cask_names.txt"));

    Ok(BrewSnapshot {
        env,
        brew_version,
        packages,
        services,
        cleanup_reclaimable_bytes,
        cleanup_item_count,
        autoremove_names,
        catalog_count,
        total_bytes,
    })
}

fn parse_search_lines(raw: &str, limit: usize) -> Vec<String> {
    raw.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("==>") && !l.contains(' '))
        .take(limit)
        .map(ToOwned::to_owned)
        .collect()
}

fn build_installed_lookup(installed: &[BrewPackage]) -> HashMap<(BrewKind, String), &BrewPackage> {
    let mut map = HashMap::with_capacity(installed.len() * 2);
    for pkg in installed {
        map.insert((pkg.kind, pkg.name.to_ascii_lowercase()), pkg);
        map.insert((pkg.kind, pkg.full_name.to_ascii_lowercase()), pkg);
    }
    map
}

/// Re-evaluate install states & local `.app` paths after a Brew operation without re-searching.
pub fn sync_catalog_install_states(items: &mut [BrewCatalogItem], installed: &[BrewPackage]) {
    let lookup = build_installed_lookup(installed);
    for item in items {
        let local_app = resolve_existing_app(&item.app_candidates);
        let matched = lookup
            .get(&(item.kind, item.name.to_ascii_lowercase()))
            .or_else(|| lookup.get(&(item.kind, item.full_name.to_ascii_lowercase())))
            .copied();
        if let Some(pkg) = matched {
            item.install_state = BrewInstallState::BrewInstalled {
                installed_version: pkg.installed_version.clone(),
                outdated: pkg.outdated,
            };
            if item.kind == BrewKind::Cask {
                item.app_path = pkg.app_path.clone().or(local_app);
            }
        } else if item.kind == BrewKind::Cask
            && let Some(app) = local_app
        {
            item.install_state = BrewInstallState::LocalApp(app.clone());
            item.app_path = Some(app);
        } else {
            item.install_state = BrewInstallState::NotInstalled;
            if item.kind == BrewKind::Cask {
                item.app_path = None;
            }
        }
    }
}

/// Search Homebrew's catalog using cached name indices first (instant), falling back to `brew search`.
pub fn search_catalog(
    home: &Path,
    env: &BrewEnv,
    installed: &[BrewPackage],
    raw_query: &str,
    prog: &BrewProgress,
) -> Result<Vec<BrewCatalogItem>, String> {
    let query = raw_query.trim();
    if query.is_empty() {
        return Ok(Vec::new());
    }
    let bin = env.bin.to_string_lossy().into_owned();
    let env_vars = brew_env_vars(env, false);
    let env_refs = as_env_refs(&env_vars);

    prog.set_detail("检索 Homebrew 目录…", "Searching Homebrew catalog…");
    let (formula_names, cask_names) =
        if let Some(hit) = search_local_name_index(&env.api_cache_dir, query, 16, 12) {
            hit
        } else {
            let f_out = mistkit::process::run_streaming_env(
                &bin,
                &["search", "--formula", query],
                &env_refs,
                Duration::from_secs(15),
                || prog.stop(),
                |_| {},
            )?;
            let c_out = mistkit::process::run_streaming_env(
                &bin,
                &["search", "--cask", query],
                &env_refs,
                Duration::from_secs(15),
                || prog.stop(),
                |_| {},
            )?;
            (
                parse_search_lines(&String::from_utf8_lossy(&f_out.stdout), 16),
                parse_search_lines(&String::from_utf8_lossy(&c_out.stdout), 12),
            )
        };

    if formula_names.is_empty() && cask_names.is_empty() {
        return Ok(Vec::new());
    }

    let inst_lookup = build_installed_lookup(installed);

    let mut items = Vec::with_capacity(formula_names.len() + cask_names.len());
    if !formula_names.is_empty() {
        prog.set_detail("读取 Formula 详情…", "Loading formula details…");
        let mut args: Vec<&str> = vec!["info", "--json=v2", "--formula"];
        args.extend(formula_names.iter().map(String::as_str));
        if let Ok(out) = mistkit::process::run_streaming_env(
            &bin,
            &args,
            &env_refs,
            Duration::from_secs(20),
            || prog.stop(),
            |_| {},
        ) && out.status.success()
            && let Ok(val) = serde_json::from_slice::<Value>(&out.stdout)
            && let Some(arr) = val.get("formulae").and_then(Value::as_array)
        {
            for f in arr {
                if let Some(pkg) = parse_formula_entry(f) {
                    let matched = inst_lookup
                        .get(&(BrewKind::Formula, pkg.name.to_ascii_lowercase()))
                        .or_else(|| {
                            inst_lookup
                                .get(&(BrewKind::Formula, pkg.full_name.to_ascii_lowercase()))
                        })
                        .copied();
                    let install_state = if let Some(p) = matched {
                        BrewInstallState::BrewInstalled {
                            installed_version: p.installed_version.clone(),
                            outdated: p.outdated,
                        }
                    } else if let Some(first) = f
                        .get("installed")
                        .and_then(Value::as_array)
                        .and_then(|a| a.first())
                    {
                        let ver = first
                            .get("version")
                            .and_then(Value::as_str)
                            .unwrap_or(&pkg.latest_version)
                            .to_owned();
                        BrewInstallState::BrewInstalled {
                            installed_version: ver,
                            outdated: pkg.outdated,
                        }
                    } else {
                        BrewInstallState::NotInstalled
                    };
                    items.push(BrewCatalogItem {
                        name: pkg.name,
                        full_name: pkg.full_name,
                        display_name: pkg.display_name,
                        kind: BrewKind::Formula,
                        version: pkg.latest_version,
                        desc: pkg.desc,
                        homepage: pkg.homepage,
                        tap: pkg.tap,
                        caveats: pkg.caveats,
                        auto_updates: false,
                        app_path: None,
                        app_candidates: Vec::new(),
                        dependencies: pkg.dependencies,
                        install_state,
                        deprecated: pkg.deprecated,
                    });
                }
            }
        } else {
            for name in &formula_names {
                let matched = inst_lookup
                    .get(&(BrewKind::Formula, name.to_ascii_lowercase()))
                    .copied();
                let install_state = if let Some(p) = matched {
                    BrewInstallState::BrewInstalled {
                        installed_version: p.installed_version.clone(),
                        outdated: p.outdated,
                    }
                } else {
                    BrewInstallState::NotInstalled
                };
                items.push(BrewCatalogItem {
                    name: name.clone(),
                    full_name: name.clone(),
                    display_name: name.clone(),
                    kind: BrewKind::Formula,
                    version: String::new(),
                    desc: String::new(),
                    homepage: String::new(),
                    tap: String::new(),
                    caveats: String::new(),
                    auto_updates: false,
                    app_path: None,
                    app_candidates: Vec::new(),
                    dependencies: Vec::new(),
                    install_state,
                    deprecated: false,
                });
            }
        }
    }

    if !cask_names.is_empty() && !prog.stop() {
        prog.set_detail("读取 Cask 详情…", "Loading cask details…");
        let mut args: Vec<&str> = vec!["info", "--json=v2", "--cask"];
        args.extend(cask_names.iter().map(String::as_str));
        if let Ok(out) = mistkit::process::run_streaming_env(
            &bin,
            &args,
            &env_refs,
            Duration::from_secs(20),
            || prog.stop(),
            |_| {},
        ) && out.status.success()
            && let Ok(val) = serde_json::from_slice::<Value>(&out.stdout)
            && let Some(arr) = val.get("casks").and_then(Value::as_array)
        {
            for c in arr {
                if let Some((pkg, app_candidates)) = parse_cask_entry(c, home) {
                    let local_app = pkg.app_path.clone();
                    let matched = inst_lookup
                        .get(&(BrewKind::Cask, pkg.name.to_ascii_lowercase()))
                        .or_else(|| {
                            inst_lookup.get(&(BrewKind::Cask, pkg.full_name.to_ascii_lowercase()))
                        })
                        .copied();
                    let install_state = if let Some(p) = matched {
                        BrewInstallState::BrewInstalled {
                            installed_version: p.installed_version.clone(),
                            outdated: p.outdated,
                        }
                    } else if let Some(inst_ver) = c
                        .get("installed")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        BrewInstallState::BrewInstalled {
                            installed_version: inst_ver.to_owned(),
                            outdated: pkg.outdated,
                        }
                    } else if let Some(app) = local_app.clone() {
                        BrewInstallState::LocalApp(app)
                    } else {
                        BrewInstallState::NotInstalled
                    };
                    items.push(BrewCatalogItem {
                        name: pkg.name,
                        full_name: pkg.full_name,
                        display_name: pkg.display_name,
                        kind: BrewKind::Cask,
                        version: pkg.latest_version,
                        desc: pkg.desc,
                        homepage: pkg.homepage,
                        tap: pkg.tap,
                        caveats: pkg.caveats,
                        auto_updates: pkg.auto_updates,
                        app_path: local_app,
                        app_candidates,
                        dependencies: Vec::new(),
                        install_state,
                        deprecated: pkg.deprecated,
                    });
                }
            }
        } else {
            for name in &cask_names {
                let matched = inst_lookup
                    .get(&(BrewKind::Cask, name.to_ascii_lowercase()))
                    .copied();
                let install_state = if let Some(p) = matched {
                    BrewInstallState::BrewInstalled {
                        installed_version: p.installed_version.clone(),
                        outdated: p.outdated,
                    }
                } else {
                    BrewInstallState::NotInstalled
                };
                items.push(BrewCatalogItem {
                    name: name.clone(),
                    full_name: name.clone(),
                    display_name: name.clone(),
                    kind: BrewKind::Cask,
                    version: String::new(),
                    desc: String::new(),
                    homepage: String::new(),
                    tap: String::new(),
                    caveats: String::new(),
                    auto_updates: false,
                    app_path: matched.and_then(|p| p.app_path.clone()),
                    app_candidates: Vec::new(),
                    dependencies: Vec::new(),
                    install_state,
                    deprecated: false,
                });
            }
        }
    }

    let q_low = query.to_ascii_lowercase();
    items.sort_by(|a, b| {
        let rank = |it: &BrewCatalogItem| {
            let nl = it.name.to_ascii_lowercase();
            let dl = it.display_name.to_ascii_lowercase();
            if nl == q_low || dl == q_low {
                0u8
            } else if nl.starts_with(&q_low) || dl.starts_with(&q_low) {
                1
            } else {
                2
            }
        };
        rank(a).cmp(&rank(b)).then_with(|| a.name.cmp(&b.name))
    });
    Ok(items)
}

fn clean_stream_detail(line: &str) -> Option<String> {
    let s = line.trim().trim_start_matches("==>").trim();
    if s.is_empty() || s.starts_with('#') || s.chars().all(|c| c == '-' || c == '=') {
        return None;
    }
    let truncated: String = s.chars().take(72).collect();
    Some(truncated)
}

/// Run a mutating Homebrew command with live progress updates and zero-`sudo` safety.
pub fn execute_op(env: &BrewEnv, op: &BrewOp, prog: &BrewProgress) -> BrewOpOutcome {
    let terminal_cmd = terminal_command_for(op);
    let allow_auto_update = matches!(op, BrewOp::Update);
    let (args, timeout, ok_zh, ok_en, fail_zh, fail_en): (
        Vec<String>,
        Duration,
        String,
        String,
        String,
        String,
    ) = match op {
        BrewOp::Update => (
            vec!["update".into()],
            Duration::from_secs(180),
            "已更新 Homebrew 索引".into(),
            "Homebrew index updated".into(),
            "更新索引失败".into(),
            "Update failed".into(),
        ),
        BrewOp::UpgradeAll => (
            vec!["upgrade".into()],
            Duration::from_secs(600),
            "已完成全部可更新包升级".into(),
            "All outdated packages upgraded".into(),
            "升级过程中出现错误".into(),
            "Upgrade encountered errors".into(),
        ),
        BrewOp::Upgrade { name, kind } => {
            let flag = match kind {
                BrewKind::Formula => "--formula",
                BrewKind::Cask => "--cask",
            };
            (
                vec!["upgrade".into(), flag.into(), name.clone()],
                Duration::from_secs(600),
                format!("已升级 {name}"),
                format!("Upgraded {name}"),
                format!("升级 {name} 失败"),
                format!("Failed to upgrade {name}"),
            )
        }
        BrewOp::Install { name, kind } => {
            let flag = match kind {
                BrewKind::Formula => "--formula",
                BrewKind::Cask => "--cask",
            };
            (
                vec!["install".into(), flag.into(), name.clone()],
                Duration::from_secs(600),
                format!("已安装 {name}"),
                format!("Installed {name}"),
                format!("安装 {name} 失败"),
                format!("Failed to install {name}"),
            )
        }
        BrewOp::Uninstall { name, kind } => {
            let flag = match kind {
                BrewKind::Formula => "--formula",
                BrewKind::Cask => "--cask",
            };
            (
                vec!["uninstall".into(), flag.into(), name.clone()],
                Duration::from_secs(180),
                format!("已卸载 {name}"),
                format!("Uninstalled {name}"),
                format!("卸载 {name} 失败"),
                format!("Failed to uninstall {name}"),
            )
        }
        BrewOp::Pin { name } => (
            vec!["pin".into(), name.clone()],
            Duration::from_secs(30),
            format!("已锁定 {name}"),
            format!("Pinned {name}"),
            format!("锁定 {name} 失败"),
            format!("Failed to pin {name}"),
        ),
        BrewOp::Unpin { name } => (
            vec!["unpin".into(), name.clone()],
            Duration::from_secs(30),
            format!("已解除锁定 {name}"),
            format!("Unpinned {name}"),
            format!("解除锁定 {name} 失败"),
            format!("Failed to unpin {name}"),
        ),
        BrewOp::Cleanup => (
            vec!["cleanup".into()],
            Duration::from_secs(180),
            "已清理旧版本与下载缓存".into(),
            "Cleaned old versions & cache".into(),
            "清理失败".into(),
            "Cleanup failed".into(),
        ),
        BrewOp::Autoremove => (
            vec!["autoremove".into()],
            Duration::from_secs(180),
            "已移除孤儿依赖".into(),
            "Removed unused dependencies".into(),
            "移除孤儿依赖失败".into(),
            "Autoremove failed".into(),
        ),
        BrewOp::Service { name, action } => {
            let (verb, zh_verb, en_verb) = match action {
                BrewServiceAction::Start => ("start", "启动", "Started"),
                BrewServiceAction::Stop => ("stop", "停止", "Stopped"),
                BrewServiceAction::Restart => ("restart", "重启", "Restarted"),
            };
            (
                vec!["services".into(), verb.into(), name.clone()],
                Duration::from_secs(30),
                format!("已{zh_verb}服务 {name}"),
                format!("{en_verb} service {name}"),
                format!("{zh_verb}服务 {name} 失败"),
                format!("Failed to {verb} {name}"),
            )
        }
    };

    let bin = env.bin.to_string_lossy().into_owned();
    let env_vars = brew_env_vars(env, allow_auto_update);
    let env_refs = as_env_refs(&env_vars);
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();

    prog.set_detail(&terminal_cmd, &terminal_cmd);
    let res = mistkit::process::run_streaming_env(
        &bin,
        &arg_refs,
        &env_refs,
        timeout,
        || prog.stop(),
        |line| {
            prog.observe_stream_line(line);
            if let Some(detail) = clean_stream_detail(line) {
                prog.set_detail(&detail, &detail);
            }
        },
    );

    match res {
        Ok(out) if out.status.success() => {
            let combined = format!(
                "{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            let tail: String = combined
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .rev()
                .take(4)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<Vec<_>>()
                .join("\n");
            BrewOpOutcome {
                ok: true,
                cancelled: false,
                needs_sudo: false,
                terminal_cmd,
                summary_zh: ok_zh,
                summary_en: ok_en,
                detail: tail,
            }
        }
        Ok(out) => {
            let combined = format!(
                "{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            let needs_sudo = detect_needs_sudo(&combined);
            let tail: String = combined
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .rev()
                .take(8)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<Vec<_>>()
                .join("\n");
            BrewOpOutcome {
                ok: false,
                cancelled: false,
                needs_sudo,
                terminal_cmd,
                summary_zh: fail_zh,
                summary_en: fail_en,
                detail: tail,
            }
        }
        Err(err) if err == "cancelled" => BrewOpOutcome {
            ok: false,
            cancelled: true,
            needs_sudo: false,
            terminal_cmd,
            summary_zh: "已取消操作".into(),
            summary_en: "Operation cancelled".into(),
            detail: String::new(),
        },
        Err(err) => BrewOpOutcome {
            ok: false,
            cancelled: false,
            needs_sudo: false,
            terminal_cmd,
            summary_zh: fail_zh,
            summary_en: fail_en,
            detail: err,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_installed_json_with_reverse_deps_and_orphans() {
        let sample = r#"{
          "formulae": [
            {
              "name": "ripgrep",
              "full_name": "ripgrep",
              "desc": "Fast search tool",
              "homepage": "https://github.com/BurntSushi/ripgrep",
              "versions": {"stable": "14.2.0"},
              "installed": [{
                "version": "14.1.0",
                "installed_on_request": true,
                "runtime_dependencies": [{"full_name": "pcre2"}]
              }],
              "outdated": true,
              "pinned": false,
              "dependencies": ["pcre2"],
              "tap": "homebrew/core",
              "deprecated": false,
              "disabled": false,
              "service": null
            },
            {
              "name": "pcre2",
              "full_name": "pcre2",
              "desc": "Perl compatible regular expressions",
              "homepage": "https://pcre.org",
              "versions": {"stable": "10.44"},
              "installed": [{"version": "10.44", "installed_on_request": false, "runtime_dependencies": []}],
              "outdated": false,
              "pinned": true,
              "dependencies": [],
              "tap": "homebrew/core",
              "deprecated": false,
              "disabled": false,
              "service": null
            },
            {
              "name": "unused-lib",
              "full_name": "unused-lib",
              "desc": "Leftover dep",
              "homepage": "",
              "versions": {"stable": "1.0.0"},
              "installed": [{"version": "1.0.0", "installed_on_request": false, "runtime_dependencies": []}],
              "outdated": false,
              "pinned": false,
              "dependencies": [],
              "tap": "homebrew/core",
              "deprecated": true,
              "disabled": false,
              "service": {"run": []}
            }
          ],
          "casks": [
            {
              "token": "raycast",
              "full_token": "raycast",
              "name": ["Raycast"],
              "desc": "Productivity launcher",
              "homepage": "https://raycast.com",
              "version": "1.80.0",
              "installed": "1.79.0",
              "outdated": true,
              "pinned": false,
              "tap": "homebrew/cask",
              "deprecated": false,
              "disabled": false,
              "auto_updates": true
            }
          ]
        }"#;

        let pkgs = parse_installed_json(sample).unwrap();
        assert_eq!(pkgs.len(), 4);

        let rg = pkgs.iter().find(|p| p.name == "ripgrep").unwrap();
        assert!(rg.outdated);
        assert!(rg.installed_on_request);
        assert!(!rg.is_orphan);

        let pcre = pkgs.iter().find(|p| p.name == "pcre2").unwrap();
        assert!(pcre.pinned);
        assert_eq!(pcre.used_by, vec!["ripgrep"]);
        assert!(!pcre.is_orphan);

        let orphan = pkgs.iter().find(|p| p.name == "unused-lib").unwrap();
        assert!(orphan.is_orphan);
        assert!(orphan.deprecated);
        assert!(orphan.has_service);

        let cask = pkgs.iter().find(|p| p.name == "raycast").unwrap();
        assert_eq!(cask.kind, BrewKind::Cask);
        assert_eq!(cask.display_name, "Raycast");
        assert!(cask.outdated);
        assert!(cask.auto_updates);
        assert!(!cask.is_orphan);
    }

    #[test]
    fn parses_services_cleanup_autoremove_and_sudo_errors() {
        let svc_raw = r#"[
          {"name":"cloudflared","service_name":"sh.brew.cloudflared","running":false,"status":"none","pid":null,"user":null,"file":"/opt/homebrew/opt/cloudflared/sh.brew.cloudflared.plist"},
          {"name":"redis","service_name":"sh.brew.redis","running":true,"status":"started","pid":1234,"user":"xie","file":"/opt/homebrew/opt/redis/sh.brew.redis.plist"}
        ]"#;
        let svcs = parse_services_json(svc_raw);
        assert_eq!(svcs.len(), 2);
        assert_eq!(svcs[0].name, "cloudflared");
        assert_eq!(svcs[0].status, BrewServiceStatus::None);
        assert_eq!(svcs[1].name, "redis");
        assert_eq!(svcs[1].status, BrewServiceStatus::Running);
        assert_eq!(svcs[1].pid, Some(1234));

        let dry = "Would remove: /opt/homebrew/Cellar/foo/1.0\nWould remove (empty directory): /tmp/x\n==> This operation would free approximately 142.5MB of disk space.\n";
        assert_eq!(parse_cleanup_dry_run(dry, ""), (2, 142_500_000));

        let auto = "==> Would uninstall 2 unused formulae:\nlibfoo\nlibbar\n";
        assert_eq!(parse_autoremove_dry_run(auto), vec!["libfoo", "libbar"]);

        assert!(detect_needs_sudo(
            "sudo: a terminal is required to read the password"
        ));
        assert!(detect_needs_sudo("Error: Permission denied @ apply2files"));
        assert!(!detect_needs_sudo(
            "Error: No available formula with the name foo"
        ));
    }

    #[test]
    fn ranks_local_name_index_exact_then_prefix_then_substring() {
        let dir = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("tido-brew-idx-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("formula_names.txt"),
            "libgit2\ngit\ngit-lfs\nmygit\n",
        )
        .unwrap();
        fs::write(dir.join("cask_names.txt"), "github\ngitkraken\n").unwrap();

        let (f, c) = search_local_name_index(&dir, "git", 10, 10).unwrap();
        assert_eq!(f, vec!["git", "git-lfs", "libgit2", "mygit"]);
        assert_eq!(c, vec!["github", "gitkraken"]);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_cask_artifacts_and_detects_local_app() {
        let home = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("tido-brew-app-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        let fake_app = home.join("Applications/ClaudeTest.app");
        fs::create_dir_all(&fake_app).unwrap();

        let explicit_target = serde_json::json!({
            "token": "claude-test",
            "name": ["ClaudeTest"],
            "artifacts": [
                {"uninstall": [{"quit": ["com.example.claude"]}]},
                {"app": ["ClaudeTest.app"], "target": fake_app.to_string_lossy().to_string()}
            ]
        });
        let cands = cask_app_candidates(&home, &explicit_target, "ClaudeTest");
        assert_eq!(resolve_existing_app(&cands), Some(fake_app.clone()));

        let relative_app = serde_json::json!({
            "token": "claude-rel",
            "name": ["Other"],
            "artifacts": [
                {"app": ["ClaudeTest.app"]}
            ]
        });
        let cands_rel = cask_app_candidates(&home, &relative_app, "Other");
        assert!(cands_rel.contains(&fake_app));
        assert_eq!(resolve_existing_app(&cands_rel), Some(fake_app));

        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn parses_caveats_and_service_command_log() {
        let raw = r#"{
          "formulae": [{
            "name": "nginx",
            "full_name": "nginx",
            "versions": {"stable": "1.27.0"},
            "installed": [{"version": "1.27.0", "installed_on_request": true}],
            "caveats": "  Docroot is: /opt/homebrew/var/www  ",
            "tap": "homebrew/core"
          }],
          "casks": []
        }"#;
        let pkgs = parse_installed_json(raw).unwrap();
        assert_eq!(pkgs[0].caveats, "Docroot is: /opt/homebrew/var/www");

        let svc_raw = r#"[{
          "name": "cloudflared",
          "service_name": "sh.brew.cloudflared",
          "running": false,
          "status": "none",
          "pid": null,
          "user": null,
          "file": "/opt/homebrew/opt/cloudflared/sh.brew.cloudflared.plist",
          "command": "/opt/homebrew/opt/cloudflared/bin/cloudflared",
          "log_path": "/opt/homebrew/var/log/cloudflared.log"
        }]"#;
        let svcs = parse_services_json(svc_raw);
        assert_eq!(
            svcs[0].command.as_deref(),
            Some("/opt/homebrew/opt/cloudflared/bin/cloudflared")
        );
        assert_eq!(
            svcs[0].log_path.as_deref(),
            Some("/opt/homebrew/var/log/cloudflared.log")
        );
    }

    #[test]
    fn syncs_catalog_install_state_transitions() {
        let home = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("tido-brew-sync-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        let app_dir = home.join("Applications/DemoApp.app");
        fs::create_dir_all(&app_dir).unwrap();

        let mut items = vec![BrewCatalogItem {
            name: "demo-app".into(),
            full_name: "demo-app".into(),
            display_name: "DemoApp".into(),
            kind: BrewKind::Cask,
            version: "2.0.0".into(),
            desc: String::new(),
            homepage: String::new(),
            tap: "homebrew/cask".into(),
            caveats: String::new(),
            auto_updates: false,
            app_path: None,
            app_candidates: vec![app_dir.clone()],
            dependencies: Vec::new(),
            install_state: BrewInstallState::NotInstalled,
            deprecated: false,
        }];

        sync_catalog_install_states(&mut items, &[]);
        assert_eq!(
            items[0].install_state,
            BrewInstallState::LocalApp(app_dir.clone())
        );

        let installed = vec![BrewPackage {
            name: "demo-app".into(),
            full_name: "demo-app".into(),
            display_name: "DemoApp".into(),
            kind: BrewKind::Cask,
            installed_version: "1.9.0".into(),
            latest_version: "2.0.0".into(),
            desc: String::new(),
            homepage: String::new(),
            tap: "homebrew/cask".into(),
            caveats: String::new(),
            app_path: Some(app_dir.clone()),
            outdated: true,
            pinned: false,
            installed_on_request: true,
            deprecated: false,
            disabled: false,
            auto_updates: false,
            dependencies: Vec::new(),
            used_by: Vec::new(),
            is_orphan: false,
            bytes: 0,
            has_service: false,
        }];
        sync_catalog_install_states(&mut items, &installed);
        assert_eq!(
            items[0].install_state,
            BrewInstallState::BrewInstalled {
                installed_version: "1.9.0".into(),
                outdated: true,
            }
        );

        let _ = fs::remove_dir_all(&app_dir);
        sync_catalog_install_states(&mut items, &[]);
        assert_eq!(items[0].install_state, BrewInstallState::NotInstalled);
        assert!(items[0].app_path.is_none());

        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn brew_progress_tracks_upgrade_all_per_package_phases() {
        let prog = BrewProgress::new();
        prog.set_targets(["ghidra", "OrbStack", "python@3.12"]);
        let r0 = prog.rev();
        assert_eq!(prog.batch_counts(), (0, 3, true));
        // Before sequential upgrade starts, all targets display as active (fetching/preparing).
        assert_eq!(prog.pkg_phase("ghidra"), Some(BrewPkgPhase::Active));
        assert_eq!(prog.pkg_phase("orbstack"), Some(BrewPkgPhase::Active));
        assert_eq!(prog.pkg_phase("unknown-dep"), None);

        // Parallel fetch does not enter sequential mode.
        prog.observe_stream_line("==> Fetching downloads for: ghidra, orbstack, python@3.12");
        assert_eq!(prog.pkg_phase("ghidra"), Some(BrewPkgPhase::Active));
        assert_eq!(prog.pkg_phase("orbstack"), Some(BrewPkgPhase::Active));

        // Sequential upgrade of ghidra transitions remaining targets to Queued.
        prog.observe_stream_line("==> Upgrading 3 outdated packages:");
        prog.observe_stream_line("==> Upgrading ghidra");
        assert!(prog.rev() > r0);
        assert_eq!(prog.pkg_phase("ghidra"), Some(BrewPkgPhase::Active));
        assert_eq!(prog.pkg_phase("orbstack"), Some(BrewPkgPhase::Queued));
        assert_eq!(prog.pkg_phase("python@3.12"), Some(BrewPkgPhase::Queued));

        // Transitive dependency output must not clear target progress.
        prog.observe_stream_line("==> Upgrading openjdk@25");
        assert_eq!(prog.pkg_phase("ghidra"), Some(BrewPkgPhase::Active));

        // Formula completion via Cellar marker.
        prog.observe_stream_line("🍺  /opt/homebrew/Cellar/ghidra/12.3: 1,400 files, 780MB");
        assert_eq!(prog.pkg_phase("ghidra"), Some(BrewPkgPhase::Done));
        assert_eq!(prog.batch_counts(), (1, 3, false));

        // Cask upgrade & completion marker.
        prog.observe_stream_line("==> Upgrading Cask orbstack");
        assert_eq!(prog.pkg_phase("orbstack"), Some(BrewPkgPhase::Active));
        assert_eq!(prog.pkg_phase("python@3.12"), Some(BrewPkgPhase::Queued));
        prog.observe_stream_line("🍺  orbstack was successfully upgraded!");
        assert_eq!(prog.pkg_phase("orbstack"), Some(BrewPkgPhase::Done));
        assert_eq!(prog.batch_counts(), (2, 3, false));
    }
}
