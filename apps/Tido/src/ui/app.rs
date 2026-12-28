mod actions;
mod jobs;
#[cfg(test)]
mod tests;

use super::menubar::{MenuBarManager, StatusEvent};
use super::popover::PopoverAction;
use super::widgets::*;
use crate::core::{i18n::Lang, scan::Scope, telemetry, *};
use crate::platform;
use dispatch2::{DispatchQueue, DispatchTime};
use mistkit::ui::updater as updater_ui;
use objc2::{
    DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, ProtocolObject},
    sel,
};
use objc2_app_kit::*;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSArray, NSNotification, NSObject, NSObjectProtocol, NSString, NSTimer, NSURL, NSUserDefaults,
};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, Mutex, atomic::Ordering::Relaxed},
    time::{Duration, Instant},
};
mod render;
use actions::*;
use jobs::FolderRequest;

fn ns(s: &str) -> Retained<NSString> {
    NSString::from_str(s)
}
fn rect(x: f64, y: f64, w: f64, h: f64) -> CGRect {
    CGRect::new(CGPoint::new(x, y), CGSize::new(w, h))
}
fn pref(key: &str) -> isize {
    NSUserDefaults::standardUserDefaults()
        .integerForKey(&ns(key))
        .clamp(0, 2)
}
fn set_pref(key: &str, n: isize) {
    NSUserDefaults::standardUserDefaults().setInteger_forKey(n, &ns(key))
}
fn bool_pref_default_true(key: &str) -> bool {
    let d = NSUserDefaults::standardUserDefaults();
    let k = ns(key);
    if d.objectForKey(&k).is_none() {
        true
    } else {
        d.boolForKey(&k)
    }
}
fn set_bool_pref(key: &str, val: bool) {
    NSUserDefaults::standardUserDefaults().setBool_forKey(val, &ns(key));
}
fn menu_bar_enabled() -> bool {
    bool_pref_default_true("tidoMenuBarEnabled")
}
fn menu_bar_show_icon() -> bool {
    bool_pref_default_true("tidoMenuBarShowIcon")
}
fn set_menu_bar_show_icon(show: bool) {
    set_bool_pref("tidoMenuBarShowIcon", show);
}
fn menu_bar_metrics() -> telemetry::MenuBarMetrics {
    let d = NSUserDefaults::standardUserDefaults();
    let k = ns("tidoMenuBarMetrics");
    if d.objectForKey(&k).is_some() {
        let raw = d
            .integerForKey(&k)
            .clamp(0, i128::from(telemetry::MenuBarMetrics::ALL_MASK) as isize);
        telemetry::MenuBarMetrics::from_raw(raw as u8)
    } else if d.objectForKey(&ns("tidoMenuBarStyle")).is_some() {
        let migrated = telemetry::MenuBarMetrics::from_legacy_style(pref("tidoMenuBarStyle"));
        d.setInteger_forKey(isize::from(migrated.raw()), &k);
        migrated
    } else {
        telemetry::MenuBarMetrics::default()
    }
}
fn set_menu_bar_metrics(metrics: telemetry::MenuBarMetrics) {
    NSUserDefaults::standardUserDefaults()
        .setInteger_forKey(isize::from(metrics.raw()), &ns("tidoMenuBarMetrics"));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum NavSection {
    Clean,
    Space,
    Apps,
    Brew,
    Optimize,
    Monitor,
    Settings,
}
const NAV_SECTIONS: [NavSection; 7] = [
    NavSection::Clean,
    NavSection::Space,
    NavSection::Apps,
    NavSection::Brew,
    NavSection::Optimize,
    NavSection::Monitor,
    NavSection::Settings,
];
impl NavSection {
    fn from_mode(mode: Mode) -> Self {
        match mode {
            Mode::Smart | Mode::Dev | Mode::Social => Self::Clean,
            Mode::Space | Mode::Large | Mode::Duplicates | Mode::Changes => Self::Space,
            Mode::Apps | Mode::Orphans => Self::Apps,
            Mode::Brew => Self::Brew,
            Mode::Optimize => Self::Optimize,
            Mode::Monitor => Self::Monitor,
            Mode::Settings => Self::Settings,
        }
    }
    fn default_mode(self) -> Mode {
        self.sub_modes()[0]
    }
    fn sub_modes(self) -> &'static [Mode] {
        match self {
            Self::Clean => &[Mode::Smart, Mode::Dev, Mode::Social],
            Self::Space => &[Mode::Space, Mode::Large, Mode::Duplicates, Mode::Changes],
            Self::Apps => &[Mode::Apps, Mode::Orphans],
            Self::Brew => &[Mode::Brew],
            Self::Optimize => &[Mode::Optimize],
            Self::Monitor => &[Mode::Monitor],
            Self::Settings => &[Mode::Settings],
        }
    }
    fn feedback(self, states: &HashMap<Mode, InlineFeedbackState>) -> InlineFeedbackState {
        self.sub_modes()
            .iter()
            .filter_map(|m| states.get(m))
            .max_by_key(|state| match state {
                InlineFeedbackState::Idle => 0,
                InlineFeedbackState::Confirmed { .. } => 1,
                InlineFeedbackState::Loading => 2,
            })
            .cloned()
            .unwrap_or(InlineFeedbackState::Idle)
    }
    fn title(self, l: Lang) -> &'static str {
        match self {
            Self::Clean => l.t("清理", "Clean"),
            Self::Space => l.t("空间", "Space"),
            Self::Apps => l.t("应用", "Apps"),
            Self::Brew => "Brew",
            Self::Optimize => l.t("优化", "Optimize"),
            Self::Monitor => l.t("监控", "Monitor"),
            Self::Settings => l.t("设置", "Settings"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum SafetyFilter {
    #[default]
    All,
    SafeOnly,
    ReviewOnly,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum AppsFilter {
    #[default]
    All,
    Universal,
    Orphans,
}
fn language() -> Lang {
    match pref("tidoLanguage") {
        1 => Lang::Zh,
        2 => Lang::En,
        _ => {
            let l = NSUserDefaults::standardUserDefaults()
                .stringArrayForKey(&ns("AppleLanguages"))
                .and_then(|a| a.firstObject())
                .map(|s| s.to_string())
                .or_else(|| {
                    std::env::var("LC_ALL")
                        .or_else(|_| std::env::var("LANG"))
                        .ok()
                })
                .unwrap_or_default();
            if l.to_lowercase().starts_with("zh") {
                Lang::Zh
            } else {
                Lang::En
            }
        }
    }
}
fn ignored() -> Vec<PathBuf> {
    let defaults = NSUserDefaults::standardUserDefaults();
    let key = ns("protectedPaths");
    let raw = defaults.stringForKey(&key).map(|s| s.to_string());
    if raw.is_none() && defaults.objectForKey(&key).is_some() {
        return vec![PathBuf::from("/")];
    }
    match parse_protected_paths(raw.as_deref()) {
        Ok(paths) => paths,
        // A damaged preference must not silently expose every path to cleanup.
        Err(()) => vec![PathBuf::from("/")],
    }
}
fn resolve_protections(selected: Vec<PathBuf>, prog: &Progress) -> Option<Vec<PathBuf>> {
    // Apply the selection as a unit. Never report a missing location as protected.
    selected
        .into_iter()
        .map(|p| {
            if prog.stop() || !p.is_absolute() {
                return None;
            }
            p.canonicalize()
                .ok()
                .filter(|resolved| resolved.to_str().is_some())
        })
        .collect()
}
fn save_ignore(paths: &[PathBuf]) {
    if let Ok(json) = serde_json::to_string(paths) {
        unsafe {
            NSUserDefaults::standardUserDefaults()
                .setObject_forKey(Some(&ns(&json)), &ns("protectedPaths"))
        }
    }
}
fn now_date(secs: i64) -> String {
    if secs <= 0 {
        return "—".into();
    }
    let mut t = std::mem::MaybeUninit::uninit();
    // SAFETY: localtime_r writes to t on success.
    unsafe {
        if libc::localtime_r(&secs, t.as_mut_ptr()).is_null() {
            return "—".into();
        }
        let t = t.assume_init();
        format!(
            "{}-{:02}-{:02} {:02}:{:02}:{:02}",
            1900 + t.tm_year,
            t.tm_mon + 1,
            t.tm_mday,
            t.tm_hour,
            t.tm_min,
            t.tm_sec
        )
    }
}
thread_local! {static ACTIVE:RefCell<Option<Retained<Controller>>>=const{RefCell::new(None)};}
fn later(ms: u64, f: impl FnOnce(&Controller) + Send + 'static) {
    let time = DispatchTime::try_from(Duration::from_millis(ms)).unwrap();
    let _ = DispatchQueue::main().after(time, move || {
        let this = ACTIVE.with(|c| c.borrow().clone());
        if let Some(c) = this {
            f(&c)
        }
    });
}
fn background_utility<T: Send + 'static>(
    mtm: MainThreadMarker,
    work: impl FnOnce() -> T + Send + 'static,
    finish: impl FnOnce(T, MainThreadMarker) + 'static,
) {
    let finish = dispatch2::MainThreadBound::new(finish, mtm);
    let queue = dispatch2::DispatchQueue::global_queue(
        dispatch2::GlobalQueueIdentifier::QualityOfService(dispatch2::DispatchQoS::Utility),
    );
    queue.exec_async(move || {
        let result = objc2::rc::autoreleasepool(|_| work());
        dispatch2::DispatchQueue::main().exec_async(move || {
            let mtm = MainThreadMarker::new().expect("main queue");
            finish.into_inner(mtm)(result, mtm);
        });
    });
}
#[derive(Clone, Copy, Debug)]
enum TelemetryTickKind {
    PopoverFull,
    Monitor { force_ports: bool },
    SettingsPreview,
    LightDisk,
    LightMetrics(telemetry::MenuBarMetrics),
}
#[derive(Debug, Clone, PartialEq, Eq)]
struct LaunchOptions {
    panel: Option<Mode>,
    root: Option<PathBuf>,
    auto_scan: bool,
    background: bool,
    open_popover: bool,
    monitor_tab: Option<telemetry::MonitorTab>,
    monitor_ports: bool,
    monitor_query: Option<String>,
}

fn parse_launch_mode(s: &str) -> Option<Mode> {
    match s.trim().to_ascii_lowercase().as_str() {
        "smart" => Some(Mode::Smart),
        "space" => Some(Mode::Space),
        "large" => Some(Mode::Large),
        "dev" => Some(Mode::Dev),
        "apps" => Some(Mode::Apps),
        "orphans" => Some(Mode::Orphans),
        "duplicates" | "dups" => Some(Mode::Duplicates),
        "social" => Some(Mode::Social),
        "changes" => Some(Mode::Changes),
        "optimize" => Some(Mode::Optimize),
        "monitor" => Some(Mode::Monitor),
        "brew" => Some(Mode::Brew),
        "settings" => Some(Mode::Settings),
        _ => None,
    }
}

fn parse_monitor_tab(s: &str) -> Option<(telemetry::MonitorTab, bool)> {
    match s.trim().to_ascii_lowercase().as_str() {
        "cpu" | "gpu" => Some((telemetry::MonitorTab::Cpu, false)),
        "mem" | "memory" => Some((telemetry::MonitorTab::Memory, false)),
        "net" | "network" => Some((telemetry::MonitorTab::Network, false)),
        "ports" | "port" => Some((telemetry::MonitorTab::Network, true)),
        "power" | "disk" | "battery" => Some((telemetry::MonitorTab::PowerDisk, false)),
        _ => None,
    }
}

fn parse_launch_options<I>(args: I) -> LaunchOptions
where
    I: IntoIterator<Item = String>,
{
    let mut opts = LaunchOptions {
        panel: None,
        root: None,
        auto_scan: false,
        background: false,
        open_popover: false,
        monitor_tab: None,
        monitor_ports: false,
        monitor_query: None,
    };
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        if arg == "--panel"
            && let Some(val) = it.next()
        {
            opts.panel = parse_launch_mode(&val);
        } else if let Some(val) = arg.strip_prefix("--panel=") {
            opts.panel = parse_launch_mode(val);
        } else if arg == "--tab"
            && let Some(val) = it.next()
            && let Some((tab, ports)) = parse_monitor_tab(&val)
        {
            opts.monitor_tab = Some(tab);
            opts.monitor_ports = ports;
        } else if let Some(val) = arg.strip_prefix("--tab=")
            && let Some((tab, ports)) = parse_monitor_tab(val)
        {
            opts.monitor_tab = Some(tab);
            opts.monitor_ports = ports;
        } else if arg == "--search"
            && let Some(val) = it.next()
        {
            opts.monitor_query = Some(val);
        } else if let Some(val) = arg.strip_prefix("--search=") {
            opts.monitor_query = Some(val.to_owned());
        } else if arg == "--scan" {
            opts.auto_scan = true;
        } else if arg == "--background" {
            opts.background = true;
        } else if arg == "--popover" {
            opts.open_popover = true;
        } else if arg == "--path" {
            opts.root = Some(PathBuf::from(it.next().unwrap_or_default()));
        } else if let Some(val) = arg.strip_prefix("--path=") {
            opts.root = Some(PathBuf::from(val));
        } else if !arg.starts_with('-') && opts.root.is_none() {
            opts.root = Some(PathBuf::from(arg));
        }
    }
    opts
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChangeFilter {
    All,
    Grown,
    Shrunk,
    Activity,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LargeFilter {
    All,
    Video,
    PackageArchive,
    Other,
}

fn large_category(path: &Path) -> LargeFilter {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match ext.as_str() {
        "mp4" | "mov" | "mkv" | "avi" | "webm" | "m4v" | "flv" | "wmv" | "ts" | "m2ts"
        | "prores" | "r3d" => LargeFilter::Video,
        "dmg" | "pkg" | "mpkg" | "xip" | "iso" | "img" | "cdr" | "zip" | "tar" | "gz" | "tgz"
        | "bz2" | "xz" | "7z" | "rar" | "zst" | "ipa" | "apk" => LargeFilter::PackageArchive,
        _ => LargeFilter::Other,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PathProbe {
    Missing,
    File,
    Dir,
}

// Native alerts may run a nested event loop. A scan can still be current after
// leaving and returning to its panel, but its pending confirmations must expire.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ReviewContext {
    mode: Mode,
    seq: u64,
    revision: u64,
}

struct State {
    mode: Mode,
    scope: Scope,
    report: Option<Report>,
    opt_report: Option<optimize::OptimizeReport>,
    opt_selected: BTreeSet<usize>,
    retained: usize,
    last_visit: Instant,
    unviewed: bool,
    released_path: Option<PathBuf>,
    selected: BTreeSet<usize>,
    sort: sort::Sort,
    scroll_y: f64,
    review_y: f64,
    query: String,
    kind_filter: Option<Kind>,
    smart_category: Option<SmartCategory>,
    safety_filter: SafetyFilter,
    min_size_bytes: u64,
    min_age_days: u64,
    large_filter: LargeFilter,
    change_filter: ChangeFilter,
    apps_filter: AppsFilter,
    review: bool,
    delete_mode: cleanup::DeleteMode,
    message: String,
    seq: u64,
    review_revision: u64,
    map: bool,
    space_large: bool,
}
impl State {
    fn selected_optimizations(&self) -> impl Iterator<Item = &optimize::OptimizeItem> {
        self.opt_selected
            .iter()
            .filter_map(|&index| self.opt_report.as_ref()?.items.get(index))
            .filter(|item| item.selectable())
    }

    fn new(scope: Scope, mode: Mode) -> Self {
        Self {
            mode,
            scope,
            report: None,
            opt_report: None,
            opt_selected: BTreeSet::new(),
            retained: 0,
            last_visit: Instant::now(),
            unviewed: false,
            released_path: None,
            selected: BTreeSet::new(),
            sort: sort::Sort::initial(mode),
            scroll_y: 0.,
            review_y: 0.,
            query: String::new(),
            kind_filter: None,
            smart_category: None,
            safety_filter: SafetyFilter::All,
            min_size_bytes: 0,
            min_age_days: 0,
            large_filter: LargeFilter::All,
            change_filter: ChangeFilter::All,
            apps_filter: AppsFilter::All,
            review: false,
            delete_mode: cleanup::DeleteMode::Trash,
            message: String::new(),
            seq: 0,
            review_revision: 0,
            map: true,
            space_large: false,
        }
    }
    fn path(&self) -> &Path {
        self.report
            .as_ref()
            .and_then(Report::space_path)
            .or(self.released_path.as_deref())
            .unwrap_or(&self.scope.root)
    }
    fn can_go_back(&self) -> bool {
        self.report.as_ref().is_some_and(Report::can_go_back)
            || (self.mode == Mode::Space
                && self.report.is_some()
                && self.path() != self.scope.root
                && self.path().starts_with(&self.scope.root))
    }
    fn navigate(&mut self, index: Option<usize>) -> bool {
        if let Some(r) = self.report.as_mut()
            && match index {
                Some(i) => r.enter(i),
                None => r.back(),
            }
        {
            self.retained = r.retained_bytes();
            self.reset();
            true
        } else {
            false
        }
    }
    fn navigate_chain(&mut self, chain: &[u32]) -> bool {
        if let Some(r) = self.report.as_mut()
            && r.enter_chain(chain)
        {
            self.retained = r.retained_bytes();
            self.reset();
            true
        } else {
            false
        }
    }
    fn navigate_to_depth(&mut self, depth: usize) -> bool {
        if let Some(r) = self.report.as_mut()
            && r.go_to_depth(depth)
        {
            self.retained = r.retained_bytes();
            self.reset();
            true
        } else {
            false
        }
    }

    fn review_context(&self) -> ReviewContext {
        ReviewContext {
            mode: self.mode,
            seq: self.seq,
            revision: self.review_revision,
        }
    }
    fn trash_only(&self) -> bool {
        self.report
            .as_ref()
            .is_some_and(|r| self.selected.iter().any(|&i| r.rows[i].temporary_unlock()))
    }
    fn relock_builds(&mut self) {
        if matches!(self.mode, Mode::Dev | Mode::Smart)
            && let Some(report) = self.report.as_mut()
        {
            for (index, row) in report.rows.iter_mut().enumerate() {
                if row.temporary_unlock() {
                    row.relock();
                    self.selected.remove(&index);
                }
            }
        }
        self.selection_changed();
    }
    fn selection_changed(&mut self) {
        self.review_revision = self.review_revision.wrapping_add(1);
        // A permanent choice only applies to the exact selection reviewed.
        self.delete_mode = cleanup::DeleteMode::Trash;
        if self.selected.is_empty() {
            self.review = false;
        }
    }
    fn reset(&mut self) {
        self.relock_builds();
        self.unviewed = false;
        self.released_path = None;
        self.scroll_y = 0.;
        self.review_y = 0.;
        self.selected.clear();
        self.query.clear();
        self.kind_filter = None;
        self.smart_category = None;
        self.safety_filter = SafetyFilter::All;
        self.min_size_bytes = 0;
        self.min_age_days = 0;
        self.large_filter = LargeFilter::All;
        self.change_filter = ChangeFilter::All;
        self.apps_filter = AppsFilter::All;
        self.review = false;
        self.delete_mode = cleanup::DeleteMode::Trash;
        self.message.clear();
        self.space_large = false;
    }
    fn clear_report(&mut self) {
        self.reset();
        self.retained = 0;
        self.report = None;
        self.opt_report = None;
        self.opt_selected.clear();
    }
    fn offset(&mut self) -> &mut f64 {
        if self.review {
            &mut self.review_y
        } else {
            &mut self.scroll_y
        }
    }
    fn matches_query(r: &Row, q_lower: &str, lang: Lang) -> bool {
        q_lower.is_empty()
            || r.path.to_string_lossy().to_lowercase().contains(q_lower)
            || r.id.to_lowercase().contains(q_lower)
            || r.kind.label(lang).to_lowercase().contains(q_lower)
    }
    fn visible(&self, lang: Lang) -> Vec<usize> {
        let Some(report) = &self.report else {
            return vec![];
        };
        if self.review {
            return self.selected.iter().copied().collect();
        }
        let q = self.query.to_lowercase();
        let kind_filter = self.kind_filter;
        let smart_category = self.smart_category;
        let safety_filter = self.safety_filter;
        let min_size_bytes = self.min_size_bytes;
        let min_age_days = self.min_age_days;
        let age_cutoff = (min_age_days > 0).then(|| now() as i64 - (min_age_days as i64) * 86_400);
        let large_filter = self.large_filter;
        let change_filter = self.change_filter;
        let apps_filter = self.apps_filter;
        let is_smart = self.mode == Mode::Smart;
        let is_changes = self.mode == Mode::Changes;
        let is_large = self.mode == Mode::Large || (self.mode == Mode::Space && self.space_large);
        let is_apps = self.mode == Mode::Apps;
        let mut allowed_universal_groups = BTreeSet::new();
        if is_apps && apps_filter == AppsFilter::Universal {
            for r in &report.rows {
                if r.kind == Kind::App
                    && thin::parse_universal_note(&r.note).is_some_and(|(b, mas)| b > 0 && !mas)
                {
                    allowed_universal_groups.insert(r.group);
                }
            }
        }
        report
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                let change_ok = !is_changes
                    || match change_filter {
                        ChangeFilter::All => true,
                        ChangeFilter::Grown => r.id != "summary" && r.delta > 0,
                        ChangeFilter::Shrunk => r.id != "summary" && r.delta < 0,
                        ChangeFilter::Activity => false,
                    };
                let large_ok = !is_large
                    || large_filter == LargeFilter::All
                    || large_category(&r.path) == large_filter;
                let apps_ok = !is_apps
                    || match apps_filter {
                        AppsFilter::All => true,
                        AppsFilter::Universal => allowed_universal_groups.contains(&r.group),
                        AppsFilter::Orphans => r.kind == Kind::Orphan,
                    };
                let smart_ok = !is_smart
                    || (smart_category.is_none_or(|c| SmartCategory::classify(r) == c)
                        && match safety_filter {
                            SafetyFilter::All => true,
                            SafetyFilter::SafeOnly => r.safety_tier() == SafetyTier::SafeCache,
                            SafetyFilter::ReviewOnly => {
                                r.safety_tier() == SafetyTier::ReviewRequired
                            }
                        }
                        && r.bytes >= min_size_bytes
                        && age_cutoff.is_none_or(|cut| r.modified > 0 && r.modified <= cut));
                change_ok
                    && smart_ok
                    && large_ok
                    && apps_ok
                    && kind_filter.is_none_or(|k| r.kind == k)
                    && Self::matches_query(r, &q, lang)
            })
            .map(|(i, _)| i)
            .collect()
    }
    fn chosen(&self) -> Vec<Row> {
        if let Some(report) = &self.report {
            self.selected
                .iter()
                .map(|&i| report.rows[i].clone())
                .collect()
        } else {
            vec![]
        }
    }
    fn all_visible_selectable_selected(&self, indices: &[usize]) -> bool {
        let Some(report) = &self.report else {
            return false;
        };
        let mut any = false;
        for &i in indices {
            let row = &report.rows[i];
            if row.bulk_selectable() {
                any = true;
                if !self.selected.contains(&i) {
                    return false;
                }
            } else if row.temporary_unlock() && self.selected.contains(&i) {
                // A filter containing only manual unlocks may clear existing
                // selections, but must never select a new one.
                any = true;
            }
        }
        any
    }
    /// Keep active builds individually selected and cascade hidden `Kind::Related` rows
    /// whenever their parent `Kind::App` is deselected under a search filter.
    fn toggle_visible_selection(&mut self, indices: &[usize]) {
        let all_sel = self.all_visible_selectable_selected(indices);
        let Some(report) = &self.report else {
            return;
        };
        if all_sel {
            let mut removed_groups = BTreeSet::new();
            for &i in indices {
                let row = &report.rows[i];
                if row.selectable() && (!row.active_build || row.temporary_unlock()) {
                    self.selected.remove(&i);
                    if row.kind == Kind::App {
                        removed_groups.insert(row.group);
                    }
                }
            }
            if !removed_groups.is_empty() {
                self.selected
                    .retain(|&i| !removed_groups.contains(&report.rows[i].group));
            }
        } else {
            for &i in indices {
                let row = &report.rows[i];
                if row.bulk_selectable() {
                    self.selected.insert(i);
                }
            }
        }
        self.selection_changed();
    }
}
struct Panels {
    current: State,
    parked: HashMap<Mode, State>,
}
impl Panels {
    // Resolve case-sensitive defaults once on a worker. Switching a panel must
    // never need a filesystem probe, even on a network-mounted home directory.
    fn local(home: PathBuf, mode: Mode, ignored: Vec<PathBuf>) -> Self {
        let mut base = Scope::local(home, Mode::Smart);
        base.ignored = ignored;
        let downloads = Scope::default_root(&base.home, Mode::Large);
        let mut parked = HashMap::new();
        for target in MODES {
            let mut scope = base.clone();
            scope.root = match target {
                Mode::Large | Mode::Duplicates => downloads.clone(),
                _ => Scope::default_root(&scope.home, target),
            };
            parked.insert(target, State::new(scope, target));
        }
        Self {
            current: parked.remove(&mode).expect("known panel"),
            parked,
        }
    }

    fn prepare_recheck(
        &mut self,
        mode: Mode,
        root: Option<PathBuf>,
        snapshot: Option<&history::Snapshot>,
    ) -> bool {
        self.switch(mode);
        let panel = &mut self.current;
        if let Some(path) = root {
            panel.scope.root = path;
        }
        let changed = snapshot.is_some_and(|snap| {
            history::normalized_ignored(&snap.ignored)
                != history::normalized_ignored(&panel.scope.ignored)
        });
        if let Some(snap) = snapshot {
            panel.scope.minimum = snap.minimum;
        }
        panel.clear_report();
        changed
    }

    fn switch(&mut self, mode: Mode) {
        if self.current.mode == mode {
            self.current.unviewed = false;
            return;
        }
        let mut next = self.parked.remove(&mode).expect("initialized panel");
        next.scope.ignored.clone_from(&self.current.scope.ignored);
        next.unviewed = false;
        self.current.last_visit = Instant::now();
        let mut old = std::mem::replace(&mut self.current, next);
        // Permanent deletion is opt-in for one operation. Leaving the panel
        // clears the choice even though the rest of its view state is parked.
        old.relock_builds();
        old.delete_mode = cleanup::DeleteMode::Trash;
        self.parked.insert(old.mode, old);
    }
    fn trim(&mut self, jobs: &Jobs, budget: usize, lang: Lang) -> Vec<ReleasedReport> {
        let mut parked_total = self
            .parked
            .values()
            .filter(|s| s.report.is_some())
            .map(|s| s.retained)
            .sum::<usize>();
        if budget != 0 && parked_total <= budget {
            return Vec::new();
        }
        let mut released = Vec::new();
        // Pass 1 (positive budget): compact-release heavy space::Tree indices in parked
        // panels while keeping their visible current-folder rows, totals, and path intact.
        if budget != 0 {
            let mut index_candidates = self
                .parked
                .values_mut()
                .filter(|s| {
                    s.report.as_ref().is_some_and(Report::has_space_index)
                        && !jobs.0.contains_key(&s.mode)
                })
                .collect::<Vec<_>>();
            index_candidates.sort_by_key(|s| s.last_visit);
            for s in index_candidates {
                if parked_total <= budget {
                    break;
                }
                let current_path = s.path().to_owned();
                // Restore the folder before discarding the only index that can
                // reconstruct it. A preview must never masquerade as its rows.
                if s.space_large
                    && let Some(report) = s.report.as_mut()
                {
                    report.show_space_directory();
                    s.space_large = false;
                    s.scroll_y = 0.;
                }
                if let Some(report) = s.report.as_mut()
                    && let Some(index) = report.release_space_index()
                {
                    let after = report.retained_bytes();
                    parked_total = parked_total.saturating_sub(s.retained.saturating_sub(after));
                    s.retained = after;
                    s.released_path = Some(current_path);
                    released.push(ReleasedReport::SpaceIndex(index));
                }
            }
            if parked_total <= budget {
                return released;
            }
        }
        // Pass 2: evict full parked reports only if parked memory still exceeds budget
        // (or on an explicit 0 drain). Reclaim heavy reports (>= 4 MiB) oldest-first before
        // touching lightweight tabs; protect active, selected, review, running, and unviewed
        // background panels under a positive budget.
        let mut candidates = self
            .parked
            .values_mut()
            .filter(|s| {
                s.report.is_some()
                    && s.selected.is_empty()
                    && !s.review
                    && !jobs.0.contains_key(&s.mode)
                    && (budget == 0 || !s.unviewed)
            })
            .collect::<Vec<_>>();
        candidates.sort_by_key(|s| (s.retained < HEAVY_REPORT_BYTES, s.last_visit));
        for s in candidates {
            if budget != 0 && parked_total <= budget {
                break;
            }
            parked_total = parked_total.saturating_sub(s.retained);
            s.retained = 0;
            s.unviewed = false;
            s.released_path = Some(s.path().to_owned());
            released.push(ReleasedReport::Full(s.mode, s.report.take().unwrap()));
            s.message = lang
                .t(
                    "因内存紧张已释放后台结果，点击「重新扫描」可恢复浏览位置。",
                    "Background results released under memory pressure. Click Scan Again to restore.",
                )
                .into();
        }
        released
    }
    fn evict_for_background(
        &mut self,
        jobs: &Jobs,
    ) -> (Vec<ReleasedReport>, Vec<optimize::OptimizeReport>) {
        let mut released = Vec::new();
        let mut opt_released = Vec::new();
        for s in self
            .parked
            .values_mut()
            .chain(std::iter::once(&mut self.current))
        {
            s.delete_mode = cleanup::DeleteMode::Trash;
            if jobs.running(s.mode) {
                continue;
            }
            if s.report.is_some() && s.selected.is_empty() && !s.review {
                if s.mode == Mode::Space {
                    s.released_path = Some(s.path().to_owned());
                } else {
                    s.released_path = None;
                }
                s.retained = 0;
                s.unviewed = false;
                s.message.clear();
                released.push(ReleasedReport::Full(s.mode, s.report.take().unwrap()));
            }
            if s.opt_report.is_some() && s.opt_selected.is_empty() {
                opt_released.push(s.opt_report.take().unwrap());
            }
        }
        (released, opt_released)
    }
    fn get_mut(&mut self, mode: Mode) -> Option<&mut State> {
        if self.current.mode == mode {
            Some(&mut self.current)
        } else {
            self.parked.get_mut(&mode)
        }
    }
    // A manual QuickLook refresh has no report and preserves every selection.
    fn finish_maintenance(&mut self, seq: u64, updated: Option<optimize::OptimizeReport>) {
        if let Some(report) = updated
            && let Some(s) = self.get_mut(Mode::Optimize)
        {
            s.opt_selected.clear();
            s.opt_report = Some(report);
            s.seq = seq;
        }
    }
    fn invalidate(&mut self, paths: &[PathBuf]) -> Vec<Report> {
        let mut dropped = Vec::new();
        for panel in self
            .parked
            .values_mut()
            .chain(std::iter::once(&mut self.current))
        {
            panel.scope.ignored = paths.to_vec();
            panel.reset();
            panel.opt_report = None;
            panel.opt_selected.clear();
            panel.retained = 0;
            if let Some(report) = panel.report.take() {
                dropped.push(report);
            }
        }
        dropped
    }
}
enum OptimizeAction {
    Selected {
        ids: Vec<optimize::OptimizeId>,
        report: optimize::OptimizeReport,
    },
    QuickLook,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum JobKind {
    RecheckBuild,
    Protect,
    Scan,
    Clean,
    ClearHistory,
    OptimizeScan,
    OptimizeApply,
    QuickLook,
    Slim,
    BrewScan,
    BrewMutate,
}

impl JobKind {
    fn is_mutating(self) -> bool {
        matches!(
            self,
            Self::Clean
                | Self::ClearHistory
                | Self::OptimizeApply
                | Self::QuickLook
                | Self::Slim
                | Self::BrewMutate
        )
    }
}

struct Job {
    seq: u64,
    progress: Arc<Progress>,
    kind: JobKind,
}
#[derive(Default)]
struct Jobs(HashMap<Mode, Job>);
impl Jobs {
    fn running(&self, mode: Mode) -> bool {
        self.0.contains_key(&mode)
    }
    fn removing(&self) -> bool {
        self.0.values().any(|j| j.kind.is_mutating())
    }
    fn start(&mut self, mode: Mode, job: Job) -> bool {
        // Updating the protection list must exclude new jobs until every path
        // has been resolved and all reports using the previous policy are gone.
        let exclusive = |kind: JobKind| kind.is_mutating() || kind == JobKind::Protect;
        if self.running(mode)
            || self.0.values().any(|j| exclusive(j.kind))
            || exclusive(job.kind) && !self.0.is_empty()
        {
            return false;
        }
        self.0.insert(mode, job);
        true
    }
    fn finish(&mut self, mode: Mode, seq: u64) -> bool {
        if self.0.get(&mode).is_none_or(|j| j.seq != seq) {
            return false;
        }
        self.0.remove(&mode);
        true
    }
}
fn fmt_count(n: u64) -> String {
    let s = n.to_string();
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 && (bytes.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(b as char);
    }
    out
}

struct Controls {
    status: Retained<NSTextField>,
    bar: Retained<NSProgressIndicator>,
    cancel_btn: Retained<MistCapsuleButton>,
    status_w_full: f64,
    status_w_bar: f64,
    last_status: RefCell<String>,
    last_bar_step: Cell<i32>,
}

fn maintenance_step(index: usize, completed: u64, stopping: bool, l: Lang) -> &'static str {
    // A completed step may have been skipped. Only the final result reports success.
    match (index as u64).cmp(&completed) {
        std::cmp::Ordering::Less => l.t("已结束", "Finished"),
        std::cmp::Ordering::Equal if stopping => l.t("正在取消…", "Cancelling…"),
        std::cmp::Ordering::Greater if stopping => l.t("未开始", "Not started"),
        std::cmp::Ordering::Equal => l.t("进行中", "In progress"),
        std::cmp::Ordering::Greater => l.t("等待中", "Waiting"),
    }
}

fn maintenance_finished(kind: JobKind, p: &Progress) -> bool {
    let total = p.total.load(Relaxed);
    matches!(kind, JobKind::OptimizeApply | JobKind::QuickLook)
        && total > 0
        && p.checked.load(Relaxed) >= total
}

fn format_progress_status(kind: JobKind, p: &Progress, l: Lang) -> (String, Option<i32>) {
    if maintenance_finished(kind, p) {
        return (
            l.t("操作已结束，正在整理结果…", "Finalizing results…")
                .into(),
            Some(1000),
        );
    }
    if p.stop() {
        let step = p.fraction().map(|f| (f * 1000.0).round() as i32);
        return (l.t("正在取消…", "Cancelling…").into(), step);
    }
    if p.waiting.load(Relaxed) {
        return (
            l.t("等待其他扫描完成…", "Waiting for a scan slot…").into(),
            None,
        );
    }
    if let Some(frac) = p.fraction() {
        let pct = (frac * 100.0).round().clamp(0.0, 100.0) as u64;
        let step = (frac * 1000.0).round().clamp(0.0, 1000.0) as i32;
        let total = p.total.load(Relaxed);
        let done = p.checked.load(Relaxed).min(total);
        let detail = p.detail(l);
        let bytes_done = p.bytes_done.load(Relaxed);
        let verb = match kind {
            JobKind::RecheckBuild => l.t("正在复查构建目录", "Rechecking build folder"),
            JobKind::Clean => l.t("正在清理", "Cleaning"),
            JobKind::ClearHistory => l.t("正在清空本地历史", "Clearing local history"),
            JobKind::OptimizeScan => l.t("正在检测优化项", "Checking optimizations"),
            JobKind::OptimizeApply => l.t("正在执行优化", "Optimizing"),
            JobKind::QuickLook => l.t("QuickLook 刷新", "QuickLook refresh"),
            JobKind::Slim => l.t("正在瘦身", "Slimming"),
            JobKind::Protect => l.t("正在验证保护路径", "Checking protected paths"),
            JobKind::BrewScan => l.t("正在读取 Homebrew", "Reading Homebrew"),
            JobKind::BrewMutate => l.t("正在执行 Homebrew 操作", "Running Homebrew"),
            JobKind::Scan => l.t("正在扫描", "Scanning"),
        };
        let mut status = if kind == JobKind::OptimizeScan && total > 0 {
            let current = (done + 1).min(total);
            format!("{verb} {current} / {total} ({pct}%)")
        } else if matches!(kind, JobKind::OptimizeApply | JobKind::QuickLook) && total > 0 {
            format!(
                "{verb} · {} {done} / {total} ({pct}%)",
                l.t("已完成", "Completed")
            )
        } else if total > 0 {
            format!("{verb} {} / {} ({pct}%)", fmt_count(done), fmt_count(total))
        } else {
            format!("{verb} ({pct}%)")
        };
        if bytes_done > 0 {
            match kind {
                JobKind::Slim => {
                    status.push_str(&format!(
                        " · {} {}",
                        l.t("已节省", "Saved"),
                        size(bytes_done)
                    ));
                }
                JobKind::Clean | JobKind::OptimizeApply => {
                    status.push_str(&format!(
                        " · {} {}",
                        l.t("已处理", "Processed"),
                        size(bytes_done)
                    ));
                }
                JobKind::RecheckBuild
                | JobKind::Protect
                | JobKind::ClearHistory
                | JobKind::Scan
                | JobKind::OptimizeScan
                | JobKind::QuickLook
                | JobKind::BrewScan
                | JobKind::BrewMutate => {}
            }
        }
        if !detail.is_empty() {
            status.push_str(" · ");
            status.push_str(&detail);
        }
        return (status, Some(step));
    }
    let visited = p.visited.load(Relaxed);
    let detail = p.detail(l);
    let status = if visited > 0 && !detail.is_empty() {
        format!(
            "{} {} · {detail}",
            l.t("已检查", "Checked"),
            fmt_count(visited)
        )
    } else if visited > 0 {
        format!(
            "{} {} · {}",
            l.t("已检查", "Checked"),
            fmt_count(visited),
            l.t("正在扫描…", "Scanning…")
        )
    } else if !detail.is_empty() {
        detail
    } else {
        l.t("正在准备…", "Preparing…").into()
    };
    (status, None)
}
struct NavPill {
    section: NavSection,
    active_bg: Retained<super::glass::GlassModuleView>,
    label: Retained<NSTextField>,
    indicator: Retained<InlineFeedbackSlot>,
}
struct Shell {
    backdrop: Retained<NSView>,
    root: Retained<super::glass::GlassModuleView>,
    topbar_host: Retained<MistFlippedView>,
    disk_host: Retained<MistFlippedView>,
    body_host: Retained<MistFlippedView>,
    toast_host: Retained<MistFlippedView>,
    nav_pills: Vec<NavPill>,
    settings_icon: Option<Retained<NSImageView>>,
}
struct HeaderSelect {
    checkbox: Retained<NSButton>,
    label: Retained<NSTextField>,
    selectable_indices: Vec<usize>,
}
/// View references owned by the currently rendered body pane; dropped together on body rebuild.
#[derive(Default)]
struct BodyViews {
    maintenance_steps: Vec<Retained<NSTextField>>,
    controls: Option<Controls>,
    update_slot: Option<Retained<InlineFeedbackSlot>>,
    search_field: Option<Retained<NSSearchField>>,
    filter_host: Option<Retained<MistFlippedView>>,
    filter_btn: Option<Retained<MistCapsuleButton>>,
    clean_split_btn: Option<Retained<TidoSplitCleanButton>>,
    sort_host: Option<Retained<MistFlippedView>>,
    scope_host: Option<Retained<MistFlippedView>>,
    results_host: Option<Retained<MistFlippedView>>,
    dock_host: Option<Retained<MistFlippedView>>,
    header_select: Option<HeaderSelect>,
    sunburst: Option<render::SunburstSync>,
    settings_clip: Option<Retained<NSClipView>>,
    menubar_preview: Option<Retained<super::menubar::MenuBarStripView>>,
    monitor_live_host: Option<Retained<MistFlippedView>>,
    monitor_clip: Option<Retained<NSClipView>>,
    monitor_live: Option<render::MonitorLiveState>,
    monitor_pause_btn: Option<Retained<MistCapsuleButton>>,
    monitor_headline_lbl: Option<Retained<NSTextField>>,
    monitor_sub_lbl: Option<Retained<NSTextField>>,
    brew_live_host: Option<Retained<MistFlippedView>>,
    brew_detail_host: Option<Retained<MistFlippedView>>,
    brew_list_rows: Vec<(String, Retained<super::glass::GlassModuleView>)>,
    brew_quick_queries: Vec<String>,
    brew_clip: Option<Retained<NSClipView>>,
    brew_cleanup_btn: Option<Retained<MistCapsuleButton>>,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum BrewTab {
    #[default]
    Installed,
    Outdated,
    Discover,
    Services,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum BrewFilter {
    #[default]
    All,
    Formula,
    Cask,
    Leaves,
    Orphan,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum BrewDiscoverFilter {
    #[default]
    All,
    Formula,
    Cask,
    NotInstalled,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum BrewServiceFilter {
    #[default]
    All,
    Running,
    Stopped,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum BrewSort {
    #[default]
    Size,
    Name,
}
#[derive(Clone, Debug)]
enum BrewRowAction {
    Upgrade {
        name: String,
        kind: brew::BrewKind,
    },
    Install {
        name: String,
        kind: brew::BrewKind,
        local_app_path: Option<PathBuf>,
    },
    Uninstall {
        name: String,
        kind: brew::BrewKind,
        used_by: Vec<String>,
    },
    Pin {
        name: String,
    },
    Unpin {
        name: String,
    },
    Service {
        name: String,
        action: brew::BrewServiceAction,
    },
}
#[derive(Clone, Debug)]
enum MonitorRowTarget {
    Group {
        key: String,
        name: String,
        primary_pid: i32,
        primary_start_us: u64,
        single: bool,
        expanded: bool,
    },
    Process {
        pid: i32,
        start_us: u64,
        port: Option<(String, u16)>,
        name: String,
    },
}
enum ReleasedReport {
    SpaceIndex(#[allow(dead_code)] space::ReleasedIndex),
    Full(Mode, #[allow(dead_code)] Report),
}

// Soft budget for parked background tab reports. Keeps normal tab results warm while
// oversized Space directory trees compact-release their index or evict cleanly.
const REPORT_BUDGET: usize = 48 * 1024 * 1024;
// Under macOS memory pressure (WARN/CRITICAL), release icon cache and heavy directory-tree
// indices while keeping lightweight tab results intact.
const PRESSURE_REPORT_BUDGET: usize = 8 * 1024 * 1024;
const HEAVY_REPORT_BYTES: usize = 4 * 1024 * 1024;
const ICON_CACHE_BUDGET: usize = 8 * 1024 * 1024;

struct Vars {
    pressure: RefCell<Option<mistkit::memory::PressureWatch>>,
    window: Retained<NSWindow>,
    shell: RefCell<Option<Shell>>,
    panels: RefCell<Panels>,
    jobs: RefCell<Jobs>,
    indicator_states: RefCell<HashMap<Mode, InlineFeedbackState>>,
    body: RefCell<BodyViews>,
    list: RefCell<Option<render::ScrollList>>,
    settings_scroll_y: Cell<f64>,
    disk_space: RefCell<Option<platform::DiskSpace>>,
    trash_stats: Cell<Option<(usize, u64)>>,
    icon_loader: render::IconLoader,
    icon_cache: RefCell<mistkit::memory::ImageCache<Retained<NSImage>>>,
    protected_probes: RefCell<HashMap<PathBuf, PathProbe>>,
    probe_seq: Cell<u64>,
    folder_seq: Cell<u64>,
    seq: Cell<u64>,
    resize: Cell<u64>,
    quit_pending: Cell<bool>,
    reopen_requested: Cell<bool>,
    update_seq: Cell<u64>,
    toast: RefCell<Option<(String, ToastTone)>>,
    toast_seq: Cell<u64>,
    menubar: RefCell<Option<MenuBarManager>>,
    has_battery: Cell<bool>,
    sampler: Arc<Mutex<platform::telemetry::TelemetrySampler>>,
    last_snapshot: RefCell<Option<telemetry::SystemSnapshot>>,
    last_mb_sample: RefCell<telemetry::MenuBarSample>,
    keep_awake: RefCell<Option<platform::telemetry::KeepAwakeGuard>>,
    last_sub_mode: RefCell<HashMap<NavSection, Mode>>,
    reclaimable: RefCell<telemetry::ReclaimableSummary>,
    reclaimable_at: Cell<Option<Instant>>,
    reclaimable_progress: RefCell<Option<Arc<Progress>>>,
    monitor_tab: Cell<telemetry::MonitorTab>,
    monitor_view: Cell<telemetry::MonitorViewMode>,
    monitor_sort: Cell<telemetry::MonitorSort>,
    monitor_sort_desc: Cell<bool>,
    monitor_query: RefCell<String>,
    monitor_paused: Cell<bool>,
    monitor_show_all: Cell<bool>,
    monitor_expanded: RefCell<BTreeSet<String>>,
    monitor_collapsed: RefCell<BTreeSet<String>>,
    monitor_snapshot: RefCell<Option<telemetry::MonitorSnapshot>>,
    monitor_scroll_y: Cell<f64>,
    monitor_action_targets: RefCell<Vec<MonitorRowTarget>>,
    monitor_stopping: RefCell<BTreeSet<i32>>,
    brew_snapshot: RefCell<Option<brew::BrewSnapshot>>,
    brew_not_installed: Cell<bool>,
    brew_load_cancelled: Cell<bool>,
    brew_tab: Cell<BrewTab>,
    brew_filter: Cell<BrewFilter>,
    brew_discover_filter: Cell<BrewDiscoverFilter>,
    brew_service_filter: Cell<BrewServiceFilter>,
    brew_sort: Cell<BrewSort>,
    brew_query: RefCell<String>,
    brew_discover_query: RefCell<String>,
    brew_discover_results: RefCell<Vec<brew::BrewCatalogItem>>,
    brew_discover_searched: Cell<bool>,
    brew_pending_discover_query: RefCell<Option<String>>,
    brew_selected_key: RefCell<Option<String>>,
    brew_list_keys: RefCell<Vec<String>>,
    brew_detail_homepage: RefCell<String>,
    brew_detail_reveal_path: RefCell<Option<PathBuf>>,
    brew_detail_copy_cmd: RefCell<String>,
    brew_row_actions: RefCell<Vec<BrewRowAction>>,
    brew_scroll_y: Cell<f64>,
    telemetry_gen: Cell<u64>,
    telemetry_timer: RefCell<Option<Retained<NSTimer>>>,
    telemetry_next: Cell<Option<(u64, TelemetryTickKind)>>,
    system_paused: Cell<bool>,
    last_main_visible: Cell<bool>,
    terminating: Cell<bool>,
}
define_class!(
 #[unsafe(super(NSObject))]
 #[thread_kind=MainThreadOnly]
 #[ivars=Vars]
 struct Controller;
 unsafe impl NSObjectProtocol for Controller{}
 unsafe impl NSWindowDelegate for Controller{
 #[unsafe(method(windowDidResize:))]
 fn resize(&self,_:&NSNotification){let v=self.ivars();let n=v.resize.get()+1;v.resize.set(n);later(40,move|c|if c.ivars().resize.get()==n{c.render_full()});}
 #[unsafe(method(windowDidMiniaturize:))]
 fn window_did_miniaturize(&self,_:&NSNotification){
     self.ivars().last_main_visible.set(false);
     self.restart_telemetry_schedule();
 }
 #[unsafe(method(windowDidDeminiaturize:))]
 fn window_did_deminiaturize(&self,_:&NSNotification){
     let vis = self.main_window_actively_visible();
     self.ivars().last_main_visible.set(vis);
     self.restart_telemetry_schedule();
 }
 #[unsafe(method(windowDidChangeOcclusionState:))]
 fn window_did_change_occlusion(&self,_:&NSNotification){
     let vis = self.main_window_actively_visible();
     if self.ivars().last_main_visible.replace(vis) != vis {
         self.restart_telemetry_schedule();
     }
 }
 #[unsafe(method(windowWillClose:))]
 fn window_will_close(&self,_:&NSNotification){
     let v = self.ivars();
     v.last_main_visible.set(false);
     self.cancel_folder_request();
     v.panels.borrow_mut().current.relock_builds();
     v.panels.borrow_mut().current.delete_mode = cleanup::DeleteMode::Trash;
     if menu_bar_enabled() && !v.terminating.get() && !v.jobs.borrow().removing() {
         self.teardown_main_window_resources();
         let app = NSApplication::sharedApplication(self.mtm());
         app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
         self.restart_telemetry_schedule();
     }
 }
 }
 unsafe impl NSApplicationDelegate for Controller{
 #[unsafe(method(applicationDidFinishLaunching:))]
 fn start(&self,_:&NSNotification){
 let weak = objc2::rc::Weak::new(self);
 let paths = ignored();
 let opts = parse_launch_options(std::env::args().skip(1));
 mistkit::app::background(self.mtm(), move || {
     let home = std::env::home_dir()?.canonicalize().ok()?;
     Some(Panels::local(home, opts.panel.unwrap_or(Mode::Smart), paths))
 }, move |panels, _| {
     let Some(ctrl) = weak.load() else {return};
     if ctrl.ivars().terminating.get() {return;}
     let Some(panels) = panels else {
         let l = language();
         show_alert("Tido", l.t("无法访问主目录，已停止启动。", "Home folder unavailable. Tido cannot start."), NSAlertStyle::Warning, l.t("好", "OK"), ctrl.mtm());
         NSApplication::sharedApplication(ctrl.mtm()).terminate(None);
         return;
     };
     ctrl.ivars().panels.replace(panels);
     ctrl.finish_launch(opts);
 });
 }
 #[unsafe(method(applicationShouldTerminateAfterLastWindowClosed:))]
 fn close(&self,_:&NSApplication)->bool{
 if menu_bar_enabled() {
     false
 } else if updater_ui::busy(){later(500,wait_for_close);false}else{!self.busy()}
 }
 #[unsafe(method(applicationShouldTerminate:))]
 fn should_terminate(&self,_:&NSApplication)->NSApplicationTerminateReply{
 let v = self.ivars();
 if v.jobs.borrow().removing() {
     let l = language();
     if confirm_alert(
         l.t("仍有清理或维护任务正在执行", "Cleanup or Maintenance In Progress"),
         l.t(
             "当前仍有清理、优化或瘦身任务正在执行。建议等待完成；若选择取消剩余项目，Tido 会在当前操作安全结束后自动退出。",
             "A cleanup, optimization, or slimming task is still running. Waiting is recommended; cancelling stops remaining items safely before quitting.",
         ),
         l.t("等待完成", "Keep Running"),
         l.t("取消剩余并退出", "Cancel Remaining & Quit"),
         NSAlertStyle::Warning,
         self.mtm(),
     ) {
         return NSApplicationTerminateReply::TerminateCancel;
     }
     for job in v.jobs.borrow().0.values() {
         job.progress.cancel();
     }
     v.quit_pending.set(true);
     // The last job can complete inside the confirmation's modal run loop.
     // In that case there is no pending completion to resume termination.
     if !self.busy() {
         later(0, |c| c.finish_pending_quit());
         return NSApplicationTerminateReply::TerminateCancel;
     }
     self.show_toast(
         l.t(
             "正在停止剩余任务，完成后将自动退出",
             "Stopping remaining tasks before quitting…",
         ),
         ToastTone::Info,
     );
     return NSApplicationTerminateReply::TerminateCancel;
 }
 if self.busy() {
     v.quit_pending.set(true);
     for job in v.jobs.borrow().0.values() {job.progress.cancel();}
     return NSApplicationTerminateReply::TerminateCancel;
 }
 if v.terminating.replace(true) {
     return NSApplicationTerminateReply::TerminateCancel;
 }
 self.cancel_telemetry_timer();
 v.telemetry_gen.set(v.telemetry_gen.get().wrapping_add(1));
 unsafe {
     NSWorkspace::sharedWorkspace().notificationCenter().removeObserver(self);
 }
 v.keep_awake.borrow_mut().take();
 if let Some(prog) = v.reclaimable_progress.borrow_mut().take() {
     prog.cancel();
 }
 if let Some(mb) = v.menubar.borrow_mut().as_mut() {
     mb.remove();
 }
 if platform::stop_commands() {
    NSApplicationTerminateReply::TerminateNow
 } else {
    later(25, finish_command_shutdown);
    NSApplicationTerminateReply::TerminateLater
 }
 }
 #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
 fn reopen(&self,_:&NSApplication,_visible:bool)->bool{
     let v = self.ivars();
     if v.terminating.get() || v.quit_pending.get() {
         false
     } else if v.panels.borrow().parked.is_empty() {
         v.reopen_requested.set(true);
         false
     } else {
         self.show_main_window(None, None, None, false, false);
         true
     }
 }
 }
 impl Controller{
 #[unsafe(method(tidoSystemPause:))]
 fn system_pause(&self,_:&NSNotification){
     let v = self.ivars();
     v.system_paused.set(true);
     self.cancel_telemetry_timer();
     v.telemetry_gen.set(v.telemetry_gen.get().wrapping_add(1));
 }
 #[unsafe(method(tidoSystemResume:))]
 fn system_resume(&self,_:&NSNotification){
     let v = self.ivars();
     v.system_paused.set(false);
     self.update_sampler(|s| s.reset_deltas());
     self.restart_telemetry_schedule();
 }
 #[unsafe(method(tidoTelemetryTick:))]
 fn telemetry_tick(&self,_:&NSTimer){
     let v = self.ivars();
     v.telemetry_timer.borrow_mut().take();
     let Some((epoch, kind)) = v.telemetry_next.take() else {
         return;
     };
     if v.terminating.get() || v.system_paused.get() || v.telemetry_gen.get() != epoch {
         return;
     }
     match kind {
         TelemetryTickKind::PopoverFull => self.run_full_telemetry_tick(epoch),
         TelemetryTickKind::Monitor { force_ports } => {
             self.run_monitor_telemetry_tick(epoch, force_ports);
         }
         TelemetryTickKind::SettingsPreview => self.run_settings_preview_tick(epoch),
         TelemetryTickKind::LightDisk => self.run_light_disk_tick(epoch),
         TelemetryTickKind::LightMetrics(metrics) => self.run_light_metrics_tick(epoch, metrics),
     }
 }
 #[unsafe(method(tidoClick:))]
 fn click(&self,sender:&AnyObject){let tag:isize=unsafe{msg_send![sender,tag]};self.act(tag)}
 #[unsafe(method(tidoSubMode:))]
 fn sub_mode_action(&self,sender:&NSButton){
     let current = self.ivars().panels.borrow().current.mode;
     let modes = NavSection::from_mode(current).sub_modes();
     if let Some(&mode) = modes.get(sender.tag() as usize) && mode != current {
         self.act(mode as isize);
     }
 }
 #[unsafe(method(tidoLang:))]
 fn lang_action(&self,sender:&NSButton){self.act(TAG_LANG_BASE+sender.tag())}
 #[unsafe(method(tidoTheme:))]
 fn theme_action(&self,sender:&NSButton){self.act(TAG_THEME_BASE+sender.tag())}
 #[unsafe(method(tidoSort:))]
 fn sort_action(&self,sender:&NSButton){self.act(TAG_SORT_BASE+sender.tag())}
 #[unsafe(method(tidoLargeMin:))]
 fn large_min_action(&self,sender:&NSButton){self.act(TAG_LARGE_MIN_BASE+sender.tag())}
 #[unsafe(method(tidoViewMode:))]
 fn view_mode_action(&self,sender:&NSButton){self.act(TAG_VIEW_MODE_BASE+sender.tag())}
 #[unsafe(method(tidoAutoUpdate:))]
 fn auto_update_action(&self,sender:&NSButton){self.act(TAG_AUTO_UPDATE_BASE+sender.tag())}
 #[unsafe(method(tidoSmartFilter:))]
 fn smart_filter_action(&self,sender:&NSButton){self.act(TAG_SMART_FILTER_BASE+sender.tag())}
 #[unsafe(method(tidoDevFilter:))]
 fn dev_filter_action(&self,sender:&NSButton){self.act(TAG_DEV_FILTER_BASE+sender.tag())}
 #[unsafe(method(tidoLargeFilter:))]
 fn large_filter_action(&self,sender:&NSButton){self.act(TAG_LARGE_FILTER_BASE+sender.tag())}
 #[unsafe(method(tidoAppsFilter:))]
 fn apps_filter_action(&self,sender:&NSButton){self.act(TAG_APPS_FILTER_BASE+sender.tag())}
 #[unsafe(method(tidoMenuBarEnabled:))]
 fn menubar_enabled_action(&self,sender:&NSButton){self.act(TAG_MENUBAR_ENABLED_BASE+sender.tag())}
 #[unsafe(method(tidoMenuBarPreset:))]
 fn menubar_preset_action(&self,sender:&NSButton){self.act(TAG_MENUBAR_PRESET_BASE+sender.tag())}
 #[unsafe(method(tidoSafetyFilter:))]
 fn safety_filter_action(&self,sender:&NSButton){self.act(TAG_SAFETY_FILTER_BASE+sender.tag())}
 #[unsafe(method(tidoSizeFilter:))]
 fn size_filter_action(&self,sender:&NSButton){self.act(TAG_SIZE_FILTER_BASE+sender.tag())}
 #[unsafe(method(tidoAgeFilter:))]
 fn age_filter_action(&self,sender:&NSButton){self.act(TAG_AGE_FILTER_BASE+sender.tag())}
 #[unsafe(method(tidoOpenFilterMenu:))]
 fn open_filter_menu_action(&self,_sender:&AnyObject){self.show_filter_menu()}
 #[unsafe(method(tidoOpenCleanModeMenu:))]
 fn open_clean_mode_menu_action(&self,_sender:&AnyObject){self.show_clean_mode_menu()}
 #[unsafe(method(tidoChangeFilter:))]
 fn change_filter_action(&self,sender:&NSButton){self.act(TAG_CHANGE_FILTER_BASE+sender.tag())}
 #[unsafe(method(tidoSpaceLoc:))]
 fn space_loc_action(&self,sender:&NSButton){self.act(TAG_SPACE_LOC_BASE+sender.tag())}
 #[unsafe(method(tidoAddProtected:))]
 fn add_protected_action(&self,_:&AnyObject){self.add_protected_paths()}
 #[unsafe(method(tidoRemoveProtected:))]
 fn remove_protected_action(&self,sender:&AnyObject){let idx:isize=unsafe{msg_send![sender,tag]};if idx>=0{self.remove_protected_path(idx as usize)}}
 #[unsafe(method(tidoRevealProtected:))]
 fn reveal_protected_action(&self,sender:&AnyObject){let idx:isize=unsafe{msg_send![sender,tag]};if idx>=0{self.reveal_protected_path(idx as usize)}}
 #[unsafe(method(tidoBreadcrumb:))]
 fn breadcrumb_action(&self,sender:&AnyObject){let depth:isize=unsafe{msg_send![sender,tag]};if depth>=0{self.jump_breadcrumb(depth as usize)}}
 #[unsafe(method(tidoMonTab:))]
 fn mon_tab_action(&self,sender:&AnyObject){let idx:isize=unsafe{msg_send![sender,tag]};self.monitor_select_tab(idx)}
 #[unsafe(method(tidoMonView:))]
 fn mon_view_action(&self,sender:&AnyObject){let idx:isize=unsafe{msg_send![sender,tag]};self.monitor_select_view(idx)}
 #[unsafe(method(tidoMonSort:))]
 fn mon_sort_action(&self,sender:&AnyObject){let idx:isize=unsafe{msg_send![sender,tag]};self.monitor_select_sort(idx)}
 #[unsafe(method(tidoMonTogglePause:))]
 fn mon_pause_action(&self,_sender:&AnyObject){self.monitor_toggle_pause()}
 #[unsafe(method(tidoMonRefresh:))]
 fn mon_refresh_action(&self,_sender:&AnyObject){self.monitor_force_refresh()}
 #[unsafe(method(tidoMonShowAll:))]
 fn mon_show_all_action(&self,_sender:&AnyObject){self.monitor_toggle_show_all()}
 #[unsafe(method(tidoMonExpand:))]
 fn mon_expand_action(&self,sender:&AnyObject){let idx:isize=unsafe{msg_send![sender,tag]};if idx>=0{self.monitor_toggle_expand(idx as usize)}}
 #[unsafe(method(tidoMonStop:))]
 fn mon_stop_action(&self,sender:&AnyObject){
     let idx:isize=unsafe{msg_send![sender,tag]};
     if idx>=0{
         let graceful = NSApplication::sharedApplication(self.mtm())
             .currentEvent()
             .is_some_and(|ev| {
                 ev.modifierFlags()
                     .contains(objc2_app_kit::NSEventModifierFlags::Option)
             });
         let mode = if graceful {
             telemetry::StopMode::Graceful
         } else {
             telemetry::StopMode::Force
         };
         self.monitor_request_stop(idx as usize, mode);
     }
 }
 #[unsafe(method(tidoMonitorSearch:))]
 fn monitor_search(&self,sender:&NSSearchField){
     let query = sender.stringValue().to_string();
     let mut q = self.ivars().monitor_query.borrow_mut();
     if *q == query {
         return;
     }
     *q = query;
     drop(q);
     self.ivars().monitor_collapsed.borrow_mut().clear();
     self.ivars().monitor_scroll_y.set(0.0);
     self.refresh_monitor_live_ui();
 }
 #[unsafe(method(tidoBrewTab:))]
 fn brew_tab_action(&self,sender:&AnyObject){let idx:isize=unsafe{msg_send![sender,tag]};self.brew_select_tab(idx)}
 #[unsafe(method(tidoBrewFilter:))]
 fn brew_filter_action(&self,sender:&AnyObject){let idx:isize=unsafe{msg_send![sender,tag]};self.brew_select_filter(idx)}
 #[unsafe(method(tidoBrewSort:))]
 fn brew_sort_action(&self,sender:&AnyObject){let idx:isize=unsafe{msg_send![sender,tag]};self.brew_select_sort(idx)}
 #[unsafe(method(tidoBrewSearch:))]
 fn brew_search_action(&self,sender:&NSSearchField){
     let query = sender.stringValue().to_string();
     let mut q = self.ivars().brew_query.borrow_mut();
     if *q == query {
         return;
     }
     *q = query;
     drop(q);
     self.ivars().brew_scroll_y.set(0.0);
     self.refresh_brew_list_only();
 }
 #[unsafe(method(tidoBrewDiscoverSearch:))]
 fn brew_discover_search_action(&self,sender:&NSSearchField){
     let query = sender.stringValue().to_string();
     self.ivars().brew_discover_query.replace(query.clone());
     let trigger = NSApplication::sharedApplication(self.mtm())
         .currentEvent()
         .is_some_and(|ev| ev.r#type() == objc2_app_kit::NSEventType::KeyDown && ev.keyCode() == 36);
     if trigger && !query.trim().is_empty() && !self.current_busy() {
         self.launch_brew_discover(query);
     }
 }
 #[unsafe(method(tidoBrewDiscoverGo:))]
 fn brew_discover_go_action(&self,_sender:&AnyObject){
     let q = self.ivars().brew_discover_query.borrow().trim().to_owned();
     if !q.is_empty() {
         self.launch_brew_discover(q);
     }
 }
 #[unsafe(method(tidoBrewLoad:))]
 fn brew_load_action(&self,_sender:&AnyObject){self.launch_brew_load()}
 #[unsafe(method(tidoBrewUpdate:))]
 fn brew_update_action(&self,_sender:&AnyObject){self.launch_brew_op(brew::BrewOp::Update)}
 #[unsafe(method(tidoBrewUpgradeAll:))]
 fn brew_upgrade_all_action(&self,_sender:&AnyObject){self.brew_confirm_upgrade_all()}
 #[unsafe(method(tidoBrewCleanupMenu:))]
 fn brew_cleanup_menu_action(&self,_sender:&AnyObject){self.brew_show_cleanup_menu()}
 #[unsafe(method(tidoBrewCleanup:))]
 fn brew_cleanup_action(&self,_sender:&AnyObject){self.brew_confirm_cleanup()}
 #[unsafe(method(tidoBrewAutoremove:))]
 fn brew_autoremove_action(&self,_sender:&AnyObject){self.brew_confirm_autoremove()}
 #[unsafe(method(tidoBrewRowAction:))]
 fn brew_row_action(&self,sender:&AnyObject){let idx:isize=unsafe{msg_send![sender,tag]};if idx>=0{self.brew_trigger_row_action(idx as usize)}}
 #[unsafe(method(tidoBrewSelect:))]
 fn brew_select_action(&self,sender:&AnyObject){let idx:isize=unsafe{msg_send![sender,tag]};if idx>=0{self.brew_select_row(idx as usize)}}
 #[unsafe(method(tidoBrewOpenHomepage:))]
 fn brew_open_homepage_action(&self,_sender:&AnyObject){self.brew_open_detail_homepage()}
 #[unsafe(method(tidoBrewRevealPath:))]
 fn brew_reveal_path_action(&self,_sender:&AnyObject){self.brew_reveal_detail_path()}
 #[unsafe(method(tidoBrewCopyCmd:))]
 fn brew_copy_cmd_action(&self,_sender:&AnyObject){self.brew_copy_detail_cmd()}
 #[unsafe(method(tidoBrewQuickSearch:))]
 fn brew_quick_search_action(&self,sender:&AnyObject){let idx:isize=unsafe{msg_send![sender,tag]};if idx>=0{self.brew_trigger_quick_search(idx as usize)}}
 #[unsafe(method(tidoBrewCopyInstall:))]
 fn brew_copy_install_action(&self,_sender:&AnyObject){self.brew_copy_install_cmd()}
 #[unsafe(method(tidoScrolled:))]
 fn scrolled(&self,_:&NSNotification){self.refresh_rows()}
 #[unsafe(method(tidoSearch:))]
 fn search(&self,sender:&NSSearchField){
     if self.current_busy() {
         return;
     }
     let query = sender.stringValue().to_string();
     let mut s = self.state();
     if s.query == query {
         return;
     }
     s.query = query;
     s.scroll_y = 0.;
     drop(s);
     self.render_results_only();
 }
 }
);
pub fn run() {
    use crate::core::updater as product;
    mistkit::ui::updater::configure(mistkit::ui::updater::Configuration {
        name: "Tido",
        slug: env!("CARGO_PKG_NAME"),
        version: env!("CARGO_PKG_VERSION"),
        key: product::UPDATE_PUBLIC_KEY_HEX,
        channel: &product::CHANNEL,
        latest: product::LATEST_MANIFEST_URL,
        releases: product::RELEASES_PAGE_URL,
        brew: product::HOMEBREW_UPGRADE_CMD,
        activate: super::activate_tido_app,
        open: platform::open_external_url,
        copy: |s| platform::write_plain_text_to_pasteboard(s).is_ok(),
        format_size: |n| crate::core::size(n.max(0) as u64),
        feedback: Some(|event| {
            use mistkit::ui::updater::Feedback;
            checking(match event {
                Feedback::Checking => InlineFeedbackState::Loading,
                Feedback::Idle => InlineFeedbackState::Idle,
                Feedback::Confirmed(label) => InlineFeedbackState::Confirmed {
                    seq: 0,
                    label: Some(label.into()),
                },
            });
        }),
    });

    let mtm = MainThreadMarker::new().unwrap();
    let app = NSApplication::sharedApplication(mtm);
    let style = NSWindowStyleMask::Titled
        | NSWindowStyleMask::Closable
        | NSWindowStyleMask::Resizable
        | NSWindowStyleMask::Miniaturizable
        | NSWindowStyleMask::FullSizeContentView;
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            rect(0., 0., 1060., 700.),
            style,
            NSBackingStoreType::Buffered,
            true,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    window.setMinSize(CGSize::new(960., 640.));
    window.setTitle(&ns("Tido"));
    window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    window.setTitlebarAppearsTransparent(true);
    window.setMovableByWindowBackground(true);
    window.setOpaque(false);
    window.setBackgroundColor(Some(&NSColor::clearColor()));
    // No menus, windows or jobs are enabled until applicationDidFinishLaunching
    // supplies canonical scopes. Deny all access during this short interval.
    let panels = Panels {
        current: State::new(
            Scope {
                home: PathBuf::new(),
                root: PathBuf::new(),
                apps: vec![],
                owners: vec![],
                ignored: vec![PathBuf::from("/")],
                minimum: 100_000_000,
            },
            Mode::Smart,
        ),
        parked: HashMap::new(),
    };
    let obj = mtm.alloc::<Controller>().set_ivars(Vars {
        pressure: RefCell::new(None),
        window,
        shell: RefCell::new(None),
        panels: RefCell::new(panels),
        jobs: RefCell::new(Jobs::default()),
        indicator_states: RefCell::new(HashMap::new()),
        body: RefCell::new(BodyViews::default()),
        list: RefCell::new(None),
        settings_scroll_y: Cell::new(0.),
        disk_space: RefCell::new(None),
        trash_stats: Cell::new(None),
        icon_loader: render::IconLoader::default(),
        icon_cache: RefCell::new(mistkit::memory::ImageCache::new(ICON_CACHE_BUDGET)),
        protected_probes: RefCell::new(HashMap::new()),
        probe_seq: Cell::new(0),
        folder_seq: Cell::new(0),
        seq: Cell::new(0),
        resize: Cell::new(0),
        quit_pending: Cell::new(false),
        reopen_requested: Cell::new(false),
        update_seq: Cell::new(0),
        toast: RefCell::new(None),
        toast_seq: Cell::new(0),
        menubar: RefCell::new(None),
        has_battery: Cell::new(platform::telemetry::has_battery()),
        sampler: Arc::new(Mutex::new(platform::telemetry::TelemetrySampler::default())),
        last_snapshot: RefCell::new(None),
        last_mb_sample: RefCell::new(telemetry::MenuBarSample::default()),
        keep_awake: RefCell::new(None),
        last_sub_mode: RefCell::new(HashMap::new()),
        reclaimable: RefCell::new(telemetry::ReclaimableSummary::default()),
        reclaimable_at: Cell::new(None),
        reclaimable_progress: RefCell::new(None),
        monitor_tab: Cell::new(telemetry::MonitorTab::Cpu),
        monitor_view: Cell::new(telemetry::MonitorViewMode::Apps),
        monitor_sort: Cell::new(telemetry::MonitorSort::Cpu),
        monitor_sort_desc: Cell::new(true),
        monitor_query: RefCell::new(String::new()),
        monitor_paused: Cell::new(false),
        monitor_show_all: Cell::new(false),
        monitor_expanded: RefCell::new(BTreeSet::new()),
        monitor_collapsed: RefCell::new(BTreeSet::new()),
        monitor_snapshot: RefCell::new(None),
        monitor_scroll_y: Cell::new(0.0),
        monitor_action_targets: RefCell::new(Vec::new()),
        monitor_stopping: RefCell::new(BTreeSet::new()),
        brew_snapshot: RefCell::new(None),
        brew_not_installed: Cell::new(false),
        brew_load_cancelled: Cell::new(false),
        brew_tab: Cell::new(BrewTab::Installed),
        brew_filter: Cell::new(BrewFilter::All),
        brew_discover_filter: Cell::new(BrewDiscoverFilter::All),
        brew_service_filter: Cell::new(BrewServiceFilter::All),
        brew_sort: Cell::new(BrewSort::Size),
        brew_query: RefCell::new(String::new()),
        brew_discover_query: RefCell::new(String::new()),
        brew_discover_results: RefCell::new(Vec::new()),
        brew_discover_searched: Cell::new(false),
        brew_pending_discover_query: RefCell::new(None),
        brew_selected_key: RefCell::new(None),
        brew_list_keys: RefCell::new(Vec::new()),
        brew_detail_homepage: RefCell::new(String::new()),
        brew_detail_reveal_path: RefCell::new(None),
        brew_detail_copy_cmd: RefCell::new(String::new()),
        brew_row_actions: RefCell::new(Vec::new()),
        brew_scroll_y: Cell::new(0.0),
        telemetry_gen: Cell::new(0),
        telemetry_timer: RefCell::new(None),
        telemetry_next: Cell::new(None),
        system_paused: Cell::new(false),
        last_main_visible: Cell::new(false),
        terminating: Cell::new(false),
    });
    let ctrl: Retained<Controller> = unsafe { msg_send![super(obj), init] };
    let weak = objc2::rc::Weak::new(&*ctrl);
    ctrl.ivars()
        .pressure
        .replace(Some(mistkit::memory::PressureWatch::new(mtm, move || {
            if let Some(ctrl) = weak.load() {
                ctrl.ivars().icon_cache.borrow_mut().clear();
                ctrl.limit_reports(PRESSURE_REPORT_BUDGET);
            }
        })));
    ACTIVE.with(|c| c.replace(Some(ctrl.clone())));
    app.setDelegate(Some(ProtocolObject::from_ref(&*ctrl)));
    app.run();
}
impl Controller {
    fn finish_launch(&self, opts: LaunchOptions) {
        let app = NSApplication::sharedApplication(self.mtm());

        let mb_on = menu_bar_enabled();
        let start_in_bg = opts.background && mb_on && !self.ivars().reopen_requested.take();
        app.setActivationPolicy(if start_in_bg {
            NSApplicationActivationPolicy::Accessory
        } else {
            NSApplicationActivationPolicy::Regular
        });
        {
            let v = self.ivars();
            if let Some(tab) = opts.monitor_tab {
                v.monitor_tab.set(tab);
                if opts.monitor_ports {
                    v.monitor_view.set(telemetry::MonitorViewMode::Ports);
                    v.monitor_sort.set(telemetry::MonitorSort::Port);
                    v.monitor_sort_desc.set(false);
                } else {
                    v.monitor_view.set(telemetry::MonitorViewMode::Apps);
                }
            }
            if let Some(q) = opts.monitor_query {
                if self.state().mode == Mode::Brew {
                    let trimmed = q.trim().to_owned();
                    if !trimmed.is_empty() {
                        v.brew_tab.set(BrewTab::Discover);
                        v.brew_discover_query.replace(trimmed.clone());
                        v.brew_pending_discover_query.replace(Some(trimmed));
                    }
                } else {
                    v.monitor_query.replace(q);
                }
            }
        }
        let w = &self.ivars().window;
        w.setDelegate(Some(ProtocolObject::from_ref(self)));
        unsafe {
            let ws_nc = NSWorkspace::sharedWorkspace().notificationCenter();
            for name in [
                NSWorkspaceWillSleepNotification,
                NSWorkspaceScreensDidSleepNotification,
                NSWorkspaceSessionDidResignActiveNotification,
            ] {
                ws_nc.addObserver_selector_name_object(
                    self,
                    sel!(tidoSystemPause:),
                    Some(name),
                    None,
                );
            }
            for name in [
                NSWorkspaceDidWakeNotification,
                NSWorkspaceScreensDidWakeNotification,
                NSWorkspaceSessionDidBecomeActiveNotification,
            ] {
                ws_nc.addObserver_selector_name_object(
                    self,
                    sel!(tidoSystemResume:),
                    Some(name),
                    None,
                );
            }
        }
        self.menu();
        self.init_menu_bar();
        self.appearance();
        if mb_on {
            self.apply_menu_bar_pref(true);
        }
        if opts.open_popover && mb_on {
            later(900, |c| c.toggle_popover());
        }
        if !start_in_bg {
            self.render_full();
            self.refresh_disk_space();
            w.center();
            w.makeKeyAndOrderFront(None);
            super::activate_tido_app(self.mtm());
            self.ivars()
                .last_main_visible
                .set(self.main_window_actively_visible());
            if let Some(root) = opts.root {
                self.resolve_folder(root, FolderRequest::Launch(opts.auto_scan));
            } else if self.state().mode == Mode::Brew {
                self.maybe_lazy_load_brew();
            } else if (opts.auto_scan || self.state().mode == Mode::Changes) && !self.current_busy()
            {
                if self.state().mode == Mode::Optimize {
                    self.launch_optimize_scan();
                } else if !matches!(self.state().mode, Mode::Monitor | Mode::Settings) {
                    self.launch(vec![]);
                }
            }
            if matches!(self.state().mode, Mode::Settings | Mode::Monitor) {
                self.restart_telemetry_schedule();
            }
        } else if let Some(root) = opts.root {
            self.resolve_folder(root, FolderRequest::Launch(false));
        }
        updater_ui::maybe_schedule_daily_auto_check();
    }
    fn init_menu_bar(&self) {
        let mtm = self.mtm();
        let on_status: Rc<dyn Fn(StatusEvent)> = Rc::new(|ev| {
            ACTIVE.with(|cell| {
                let Some(c) = cell.borrow().clone() else {
                    return;
                };
                match ev {
                    StatusEvent::TogglePopover => c.toggle_popover(),
                    StatusEvent::ShowContextMenu => {
                        c.close_popover();
                        let metrics = menu_bar_metrics();
                        let has_bat = c.ivars().has_battery.get();
                        let show_icon = menu_bar_show_icon();
                        if let Some(mb) = c.ivars().menubar.borrow().as_ref() {
                            mb.show_context_menu(language(), metrics, has_bat, show_icon);
                        }
                    }
                    StatusEvent::ToggleShowIcon => {
                        let metrics = menu_bar_metrics();
                        let has_bat = c.ivars().has_battery.get();
                        if !telemetry::menu_bar_slot_specs(metrics, has_bat).is_empty() {
                            set_menu_bar_show_icon(!menu_bar_show_icon());
                            c.apply_menu_bar_metrics(metrics);
                            if c.ivars().panels.borrow().current.mode == Mode::Settings {
                                c.render_body();
                            }
                        }
                    }
                    StatusEvent::ToggleMetric(bit) => {
                        let next = menu_bar_metrics().toggle(bit);
                        set_menu_bar_metrics(next);
                        c.apply_menu_bar_metrics(next);
                        if c.ivars().panels.borrow().current.mode == Mode::Settings {
                            c.render_body();
                        }
                    }
                    StatusEvent::OpenMainWindow(mode, auto_scan) => {
                        c.show_main_window(mode, None, None, auto_scan, false);
                    }
                    StatusEvent::OpenOptimize => {
                        c.show_main_window(Some(Mode::Optimize), None, None, true, false);
                    }
                    StatusEvent::OpenSettings => {
                        c.show_main_window(Some(Mode::Settings), None, None, false, false);
                    }
                    StatusEvent::Quit => {
                        NSApplication::sharedApplication(c.mtm()).terminate(None);
                    }
                }
            });
        });
        let on_popover: Rc<dyn Fn(PopoverAction)> = Rc::new(|act| {
            ACTIVE.with(|cell| {
                let Some(c) = cell.borrow().clone() else {
                    return;
                };
                match act {
                    PopoverAction::OpenMainWindow { mode, auto_scan } => {
                        c.show_main_window(mode, None, None, auto_scan, false);
                    }
                    PopoverAction::OpenMonitor(tab) => {
                        let v = c.ivars();
                        v.monitor_tab.set(tab);
                        match tab {
                            telemetry::MonitorTab::Cpu => {
                                v.monitor_view.set(telemetry::MonitorViewMode::Apps);
                                v.monitor_sort.set(telemetry::MonitorSort::Cpu);
                                v.monitor_sort_desc.set(true);
                            }
                            telemetry::MonitorTab::Memory => {
                                v.monitor_view.set(telemetry::MonitorViewMode::Apps);
                                v.monitor_sort.set(telemetry::MonitorSort::Memory);
                                v.monitor_sort_desc.set(true);
                            }
                            telemetry::MonitorTab::Network => {
                                v.monitor_view.set(telemetry::MonitorViewMode::Ports);
                                v.monitor_sort.set(telemetry::MonitorSort::Port);
                                v.monitor_sort_desc.set(false);
                            }
                            telemetry::MonitorTab::PowerDisk => {
                                v.monitor_view.set(telemetry::MonitorViewMode::Apps);
                                v.monitor_sort.set(telemetry::MonitorSort::DiskIo);
                                v.monitor_sort_desc.set(true);
                            }
                        }
                        v.monitor_paused.set(false);
                        v.monitor_scroll_y.set(0.0);
                        c.show_main_window(Some(Mode::Monitor), None, None, false, false);
                    }
                    PopoverAction::ToggleKeepAwake => {
                        let mut guard = c.ivars().keep_awake.borrow_mut();
                        if guard.is_some() {
                            guard.take();
                        } else {
                            *guard = platform::telemetry::KeepAwakeGuard::acquire();
                        }
                        drop(guard);
                        c.refresh_popover_ui();
                    }
                    PopoverAction::SortProcesses(sort) => {
                        if let Some(mb) = c.ivars().menubar.borrow().as_ref() {
                            mb.set_process_sort(sort);
                        }
                        c.refresh_popover_ui();
                    }
                    PopoverAction::OpenSettings => {
                        c.show_main_window(Some(Mode::Settings), None, None, false, false);
                    }
                    PopoverAction::QuitApp => {
                        NSApplication::sharedApplication(c.mtm()).terminate(None);
                    }
                }
            });
        });
        let on_close: Rc<dyn Fn()> = Rc::new(|| {
            ACTIVE.with(|cell| {
                if let Some(c) = cell.borrow().clone() {
                    c.close_popover();
                }
            });
        });
        let mgr = MenuBarManager::new(on_status, on_popover, on_close, mtm);
        self.ivars().menubar.replace(Some(mgr));
    }

    fn apply_menu_bar_pref(&self, enabled: bool) {
        if enabled {
            let metrics = menu_bar_metrics();
            let has_bat = self.ivars().has_battery.get();
            let show_icon = menu_bar_show_icon();
            if let Some(mb) = self.ivars().menubar.borrow_mut().as_mut() {
                mb.install(language(), metrics, has_bat, show_icon);
            }
            self.restart_telemetry_schedule();
        } else {
            self.close_popover();
            if let Some(mb) = self.ivars().menubar.borrow_mut().as_mut() {
                mb.remove();
            }
            let v = self.ivars();
            v.telemetry_gen.set(v.telemetry_gen.get().wrapping_add(1));
            if !v.window.isVisible() {
                self.show_main_window(None, None, None, false, false);
            }
            self.restart_telemetry_schedule();
        }
    }

    fn apply_menu_bar_metrics(&self, _metrics: telemetry::MenuBarMetrics) {
        self.update_status_bar_label();
        self.restart_telemetry_schedule();
    }

    fn toggle_popover(&self) {
        let is_open = self
            .ivars()
            .menubar
            .borrow()
            .as_ref()
            .is_some_and(MenuBarManager::is_popover_open);
        if is_open {
            self.close_popover();
        } else {
            let on_outside: Rc<dyn Fn()> = Rc::new(|| {
                ACTIVE.with(|cell| {
                    if let Some(c) = cell.borrow().clone() {
                        c.close_popover();
                    }
                });
            });
            let snap = self.ivars().last_snapshot.borrow().clone();
            let recl = self.ivars().reclaimable.borrow().clone();
            let awake = self.ivars().keep_awake.borrow().is_some();
            if let Some(mb) = self.ivars().menubar.borrow_mut().as_mut() {
                mb.open_popover(snap.as_ref(), &recl, awake, language(), on_outside);
            }
            self.maybe_estimate_reclaimable();
            self.restart_telemetry_schedule();
        }
    }

    fn update_sampler(&self, update: fn(&mut platform::telemetry::TelemetrySampler)) {
        let sampler = self.ivars().sampler.clone();
        if let Ok(mut guard) = sampler.try_lock() {
            update(&mut guard);
            return;
        }
        std::thread::spawn(move || {
            if let Ok(mut guard) = sampler.lock() {
                update(&mut guard);
            }
        });
    }

    fn close_popover(&self) {
        let was_open = self
            .ivars()
            .menubar
            .borrow()
            .as_ref()
            .is_some_and(MenuBarManager::is_popover_open);
        if let Some(mb) = self.ivars().menubar.borrow_mut().as_mut() {
            mb.close_popover();
        }
        if was_open {
            let v = self.ivars();
            if let Some(prog) = v.reclaimable_progress.borrow_mut().take() {
                prog.cancel();
            }
            if !self.main_window_actively_visible() {
                v.last_snapshot.replace(None);
                if !v.window.isVisible() {
                    v.monitor_snapshot.replace(None);
                }
                self.update_sampler(|s| s.trim_for_background());
                mistkit::memory::release_unused_pages();
            } else {
                self.update_sampler(|s| s.reset_deltas());
            }
            self.restart_telemetry_schedule();
        }
    }

    fn main_window_actively_visible(&self) -> bool {
        let w = &self.ivars().window;
        w.isVisible()
            && !w.isMiniaturized()
            && w.occlusionState().contains(NSWindowOcclusionState::Visible)
    }

    fn cancel_telemetry_timer(&self) {
        let v = self.ivars();
        v.telemetry_next.set(None);
        if let Some(t) = v.telemetry_timer.borrow_mut().take() {
            t.invalidate();
        }
    }

    fn schedule_telemetry_timer(
        &self,
        epoch: u64,
        kind: TelemetryTickKind,
        delay_ms: u64,
        tolerance_ms: u64,
    ) {
        let v = self.ivars();
        if v.terminating.get() || v.system_paused.get() || v.telemetry_gen.get() != epoch {
            return;
        }
        self.cancel_telemetry_timer();
        v.telemetry_next.set(Some((epoch, kind)));
        let timer = unsafe {
            NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                delay_ms as f64 / 1000.0,
                self,
                sel!(tidoTelemetryTick:),
                None,
                false,
            )
        };
        timer.setTolerance(tolerance_ms as f64 / 1000.0);
        v.telemetry_timer.replace(Some(timer));
    }

    fn refresh_popover_ui(&self) {
        let snap = self.ivars().last_snapshot.borrow().clone();
        let recl = self.ivars().reclaimable.borrow().clone();
        let awake = self.ivars().keep_awake.borrow().is_some();
        if let Some(mb) = self.ivars().menubar.borrow().as_ref() {
            mb.update_popover(snap.as_ref(), &recl, awake, language());
        }
    }

    fn update_settings_menubar_preview(&self) {
        let preview = self.ivars().body.borrow().menubar_preview.clone();
        let Some(preview) = preview else {
            return;
        };
        let mut sample = self.ivars().last_mb_sample.borrow().clone();
        if sample.disk_free_bytes.is_none() {
            sample.disk_free_bytes = self.ivars().disk_space.borrow().map(|d| d.available);
        }
        preview.update_values(&sample);
    }

    fn update_status_bar_label(&self) {
        let metrics = menu_bar_metrics();
        let has_bat = self.ivars().has_battery.get();
        let mut sample = self.ivars().last_mb_sample.borrow().clone();
        if let Some(snap) = self.ivars().last_snapshot.borrow().as_ref() {
            sample = snap.menu_bar_sample();
        } else if sample.disk_free_bytes.is_none()
            && let Some(ds) = self.ivars().disk_space.borrow().as_ref()
        {
            sample.disk_free_bytes = Some(ds.available);
        }
        if let Some(mb) = self.ivars().menubar.borrow_mut().as_mut() {
            mb.update_title(metrics, &sample, has_bat, menu_bar_show_icon());
        }
    }

    fn restart_telemetry_schedule(&self) {
        let v = self.ivars();
        self.cancel_telemetry_timer();
        let epoch = v.telemetry_gen.get().wrapping_add(1);
        v.telemetry_gen.set(epoch);
        if v.terminating.get() || v.system_paused.get() {
            return;
        }
        let popover_open = v
            .menubar
            .borrow()
            .as_ref()
            .is_some_and(MenuBarManager::is_popover_open);
        if popover_open {
            self.run_full_telemetry_tick(epoch);
            return;
        }
        let main_vis = self.main_window_actively_visible();
        v.last_main_visible.set(main_vis);
        let monitor_visible = main_vis && v.panels.borrow().current.mode == Mode::Monitor;
        if monitor_visible {
            if !v.monitor_paused.get() {
                self.run_monitor_telemetry_tick(epoch, false);
            }
            return;
        }
        let settings_visible =
            menu_bar_enabled() && main_vis && v.panels.borrow().current.mode == Mode::Settings;
        if settings_visible {
            self.run_settings_preview_tick(epoch);
            return;
        }
        if !menu_bar_enabled() {
            return;
        }
        let metrics = menu_bar_metrics();
        if metrics.is_empty() {
            // Zero idle wakeups when closed in icon-only mode!
            self.update_status_bar_label();
        } else if metrics.needs_live_tick() {
            self.run_light_metrics_tick(epoch, metrics);
        } else {
            self.run_light_disk_tick(epoch);
        }
    }

    fn run_monitor_telemetry_tick(&self, epoch: u64, force_ports_refresh: bool) {
        let v = self.ivars();
        if v.telemetry_gen.get() != epoch || v.terminating.get() || v.system_paused.get() {
            return;
        }
        let home = v.panels.borrow().current.scope.home.clone();
        let sampler = Arc::clone(&v.sampler);
        let fast_ports = v.monitor_view.get() == telemetry::MonitorViewMode::Ports
            || !v.monitor_query.borrow().trim().is_empty();
        let weak = objc2::rc::Weak::new(self);
        background_utility(
            self.mtm(),
            move || {
                let Ok(mut s) = sampler.lock() else {
                    return None;
                };
                if force_ports_refresh {
                    s.invalidate_ports_cache();
                }
                Some(s.sample_monitor(&home, true, fast_ports))
            },
            move |maybe_mon, _| {
                let Some(ctrl) = weak.load() else { return };
                if ctrl.ivars().telemetry_gen.get() != epoch || ctrl.ivars().system_paused.get() {
                    return;
                }
                if let Some(mon) = maybe_mon {
                    ctrl.ivars()
                        .last_mb_sample
                        .replace(mon.system.menu_bar_sample());
                    ctrl.ivars().last_snapshot.replace(Some(mon.system.clone()));
                    ctrl.ivars().monitor_snapshot.replace(Some(mon));
                    if menu_bar_enabled() {
                        ctrl.update_status_bar_label();
                    }
                    ctrl.refresh_monitor_live_ui();
                }
                let still_visible = ctrl.main_window_actively_visible()
                    && ctrl.ivars().panels.borrow().current.mode == Mode::Monitor
                    && !ctrl.ivars().monitor_paused.get();
                if still_visible {
                    ctrl.schedule_telemetry_timer(
                        epoch,
                        TelemetryTickKind::Monitor { force_ports: false },
                        2000,
                        250,
                    );
                }
            },
        );
    }

    fn run_settings_preview_tick(&self, epoch: u64) {
        let v = self.ivars();
        if v.telemetry_gen.get() != epoch || v.terminating.get() || v.system_paused.get() {
            return;
        }
        let home = v.panels.borrow().current.scope.home.clone();
        let sampler = Arc::clone(&v.sampler);
        let weak = objc2::rc::Weak::new(self);
        background_utility(
            self.mtm(),
            move || {
                let Ok(mut s) = sampler.lock() else {
                    return None;
                };
                Some(s.sample_menubar_metrics(
                    &home,
                    telemetry::MenuBarMetrics::from_raw(telemetry::MenuBarMetrics::ALL_MASK),
                ))
            },
            move |res, _| {
                let Some(ctrl) = weak.load() else { return };
                if ctrl.ivars().telemetry_gen.get() != epoch || ctrl.ivars().system_paused.get() {
                    return;
                }
                if let Some((sample, ds)) = res {
                    if let Some(space) = ds {
                        ctrl.record_disk_space(space);
                    }
                    ctrl.ivars().last_mb_sample.replace(sample.clone());
                    if menu_bar_enabled() {
                        let metrics = menu_bar_metrics();
                        let has_bat = ctrl.ivars().has_battery.get();
                        if let Some(mb) = ctrl.ivars().menubar.borrow_mut().as_mut() {
                            mb.update_title(metrics, &sample, has_bat, menu_bar_show_icon());
                        }
                    }
                    ctrl.update_settings_menubar_preview();
                }
                let still_visible = ctrl.main_window_actively_visible()
                    && ctrl.ivars().panels.borrow().current.mode == Mode::Settings;
                if still_visible {
                    ctrl.schedule_telemetry_timer(
                        epoch,
                        TelemetryTickKind::SettingsPreview,
                        2000,
                        300,
                    );
                }
            },
        );
    }

    fn run_full_telemetry_tick(&self, epoch: u64) {
        let v = self.ivars();
        if v.telemetry_gen.get() != epoch || v.terminating.get() || v.system_paused.get() {
            return;
        }
        let home = v.panels.borrow().current.scope.home.clone();
        let sampler = Arc::clone(&v.sampler);
        let weak = objc2::rc::Weak::new(self);
        background_utility(
            self.mtm(),
            move || {
                let Ok(mut s) = sampler.lock() else {
                    return None;
                };
                Some(s.sample_full(&home, false))
            },
            move |maybe_snap, _| {
                let Some(ctrl) = weak.load() else { return };
                if ctrl.ivars().telemetry_gen.get() != epoch || ctrl.ivars().system_paused.get() {
                    return;
                }
                if let Some(snap) = maybe_snap {
                    ctrl.ivars().last_mb_sample.replace(snap.menu_bar_sample());
                    ctrl.ivars().last_snapshot.replace(Some(snap));
                    ctrl.update_status_bar_label();
                    ctrl.update_settings_menubar_preview();
                    ctrl.refresh_popover_ui();
                }
                let still_open = ctrl
                    .ivars()
                    .menubar
                    .borrow()
                    .as_ref()
                    .is_some_and(MenuBarManager::is_popover_open);
                if still_open {
                    ctrl.schedule_telemetry_timer(epoch, TelemetryTickKind::PopoverFull, 2000, 250);
                }
            },
        );
    }

    fn run_light_disk_tick(&self, epoch: u64) {
        let v = self.ivars();
        if v.telemetry_gen.get() != epoch || v.terminating.get() || v.system_paused.get() {
            return;
        }
        let home = v.panels.borrow().current.scope.home.clone();
        let weak = objc2::rc::Weak::new(self);
        background_utility(
            self.mtm(),
            move || platform::telemetry::TelemetrySampler::sample_disk_only(&home),
            move |ds, _| {
                let Some(ctrl) = weak.load() else { return };
                if ctrl.ivars().telemetry_gen.get() != epoch || ctrl.ivars().system_paused.get() {
                    return;
                }
                if let Some(d) = ds {
                    ctrl.ivars().disk_space.replace(Some(d));
                    ctrl.ivars().last_mb_sample.borrow_mut().disk_free_bytes = Some(d.available);
                }
                ctrl.update_status_bar_label();
                ctrl.schedule_telemetry_timer(epoch, TelemetryTickKind::LightDisk, 60_000, 10_000);
            },
        );
    }

    fn run_light_metrics_tick(&self, epoch: u64, metrics: telemetry::MenuBarMetrics) {
        let v = self.ivars();
        if v.telemetry_gen.get() != epoch || v.terminating.get() || v.system_paused.get() {
            return;
        }
        let home = v.panels.borrow().current.scope.home.clone();
        let sampler = Arc::clone(&v.sampler);
        let weak = objc2::rc::Weak::new(self);
        let (delay_ms, tolerance_ms) = if metrics.needs_fast_tick() {
            (3000, 600)
        } else {
            (5000, 1000)
        };
        background_utility(
            self.mtm(),
            move || {
                let Ok(mut s) = sampler.lock() else {
                    return None;
                };
                Some(s.sample_menubar_metrics(&home, metrics))
            },
            move |res, _| {
                let Some(ctrl) = weak.load() else { return };
                if ctrl.ivars().telemetry_gen.get() != epoch || ctrl.ivars().system_paused.get() {
                    return;
                }
                if let Some((sample, ds)) = res {
                    if let Some(space) = ds {
                        ctrl.record_disk_space(space);
                    }
                    ctrl.ivars().last_mb_sample.replace(sample.clone());
                    let has_bat = ctrl.ivars().has_battery.get();
                    if let Some(mb) = ctrl.ivars().menubar.borrow_mut().as_mut() {
                        mb.update_title(metrics, &sample, has_bat, menu_bar_show_icon());
                    }
                }
                ctrl.schedule_telemetry_timer(
                    epoch,
                    TelemetryTickKind::LightMetrics(metrics),
                    delay_ms,
                    tolerance_ms,
                );
            },
        );
    }

    fn maybe_estimate_reclaimable(&self) {
        let v = self.ivars();
        let fresh = v
            .reclaimable_at
            .get()
            .is_some_and(|at| at.elapsed() < Duration::from_secs(120));
        if fresh || v.reclaimable_progress.borrow().is_some() || self.busy() {
            return;
        }
        let scope = v.panels.borrow().current.scope.clone();
        let prog = Arc::new(Progress::default());
        v.reclaimable_progress.replace(Some(Arc::clone(&prog)));
        let weak = objc2::rc::Weak::new(self);
        mistkit::app::background(
            self.mtm(),
            move || {
                scan::set_utility_qos();
                let summary = thin::estimate_reclaimable(&scope, &prog);
                (summary, prog.stop())
            },
            move |(summary, stopped), _| {
                let Some(ctrl) = weak.load() else { return };
                ctrl.ivars().reclaimable_progress.replace(None);
                if !stopped && summary.sampled {
                    ctrl.ivars().reclaimable.replace(summary);
                    ctrl.ivars().reclaimable_at.set(Some(Instant::now()));
                    ctrl.refresh_popover_ui();
                }
            },
        );
    }

    fn sync_reclaimable_from_report(&self, mode: Mode, rep: &Report) {
        let mut recl = self.ivars().reclaimable.borrow_mut();
        match mode {
            Mode::Smart => {
                let mut browser = 0u64;
                let mut ai = 0u64;
                let mut dev_pkg = 0u64;
                let mut app_c = 0u64;
                let mut inst = 0u64;
                for row in &rep.rows {
                    if row.hold.is_some() {
                        continue;
                    }
                    match SmartCategory::classify(row) {
                        SmartCategory::Browser => browser = browser.saturating_add(row.bytes),
                        SmartCategory::Ai => ai = ai.saturating_add(row.bytes),
                        SmartCategory::DevCache => dev_pkg = dev_pkg.saturating_add(row.bytes),
                        SmartCategory::AppCache | SmartCategory::Logs => {
                            app_c = app_c.saturating_add(row.bytes)
                        }
                        SmartCategory::Installer => inst = inst.saturating_add(row.bytes),
                    }
                }
                recl.browser_cache_bytes = browser;
                recl.ai_cache_bytes = ai;
                recl.app_cache_bytes = app_c;
                recl.app_ai_cache_bytes = browser.saturating_add(ai).saturating_add(app_c);
                recl.dev_build_bytes = dev_pkg;
                recl.installer_bytes = inst;
                recl.sampled = true;
            }
            Mode::Dev => {
                let builds = rep
                    .rows
                    .iter()
                    .filter(|r| r.hold.is_none() && r.kind == Kind::Build)
                    .fold(0u64, |acc, r| acc.saturating_add(r.bytes));
                recl.dev_build_bytes = recl.dev_build_bytes.max(builds);
                recl.sampled = true;
            }
            Mode::Apps => {
                let mut total = 0u64;
                let mut count = 0usize;
                for row in &rep.rows {
                    if row.kind == Kind::App
                        && let Some((b, mas)) = thin::parse_universal_note(&row.note)
                        && b > 0
                        && !mas
                    {
                        total = total.saturating_add(b);
                        count += 1;
                    }
                }
                recl.universal_thin_bytes = total;
                recl.universal_app_count = count;
                recl.sampled = true;
            }
            _ => return,
        }
        drop(recl);
        self.ivars().reclaimable_at.set(Some(Instant::now()));
        self.refresh_popover_ui();
    }

    fn teardown_main_window_resources(&self) {
        let v = self.ivars();
        let popover_open = v
            .menubar
            .borrow()
            .as_ref()
            .is_some_and(MenuBarManager::is_popover_open);
        self.detach_list();
        v.body.replace(BodyViews::default());
        v.shell.replace(None);
        v.icon_cache.borrow_mut().clear();
        v.monitor_snapshot.replace(None);
        v.monitor_action_targets.borrow_mut().clear();
        v.monitor_collapsed.borrow_mut().clear();
        if !v.jobs.borrow().running(Mode::Brew) {
            v.brew_snapshot.replace(None);
            v.brew_load_cancelled.set(false);
            v.brew_discover_results.borrow_mut().clear();
            v.brew_discover_searched.set(false);
            v.brew_pending_discover_query.replace(None);
            v.brew_selected_key.replace(None);
            v.brew_list_keys.borrow_mut().clear();
            v.brew_detail_homepage.borrow_mut().clear();
            v.brew_detail_reveal_path.replace(None);
            v.brew_detail_copy_cmd.borrow_mut().clear();
            v.brew_row_actions.borrow_mut().clear();
        }
        v.protected_probes.borrow_mut().clear();
        if !popover_open {
            v.last_snapshot.replace(None);
        }
        self.update_sampler(|s| s.trim_for_background());
        if let Some(cv) = v.window.contentView() {
            render::clear_subviews(&cv);
        }
        v.window.setContentView(None);
        self.evict_reports_for_background();
        mistkit::memory::release_unused_pages();
    }

    fn show_main_window(
        &self,
        target_mode: Option<Mode>,
        kind_filter: Option<Kind>,
        smart_category: Option<SmartCategory>,
        auto_scan: bool,
        universal_only: bool,
    ) {
        self.close_popover();
        let app = NSApplication::sharedApplication(self.mtm());
        app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
        let needs_rebuild = self.ivars().shell.borrow().is_none();
        if let Some(mode) = target_mode {
            self.cancel_folder_request();
            let v = self.ivars();
            let previous = v.panels.borrow().current.mode;
            if previous != mode && v.jobs.borrow().running(previous) {
                self.indicate(previous, InlineFeedbackState::Loading);
            }
            self.indicate(mode, InlineFeedbackState::Idle);
            let mut panels = v.panels.borrow_mut();
            panels.switch(mode);
            if kind_filter.is_some() {
                panels.current.kind_filter = kind_filter;
            }
            if mode == Mode::Smart {
                panels.current.smart_category = smart_category;
            }
            if mode == Mode::Apps {
                panels.current.apps_filter = if universal_only {
                    AppsFilter::Universal
                } else {
                    AppsFilter::All
                };
            }
        }
        if needs_rebuild || target_mode.is_some() {
            self.render_full();
        }
        self.refresh_disk_space();
        self.ivars().window.center();
        self.ivars().window.makeKeyAndOrderFront(None);
        super::activate_tido_app(self.mtm());
        self.ivars()
            .last_main_visible
            .set(self.main_window_actively_visible());
        let mode = self.state().mode;
        if mode == Mode::Changes && !self.current_busy() && !self.ivars().jobs.borrow().removing() {
            self.launch(vec![]);
        } else if mode == Mode::Brew {
            self.maybe_lazy_load_brew();
        } else if auto_scan && !self.current_busy() {
            if mode == Mode::Optimize && self.state().opt_report.is_none() {
                self.launch_optimize_scan();
            } else if !matches!(
                mode,
                Mode::Optimize | Mode::Monitor | Mode::Brew | Mode::Settings
            ) && self.state().report.is_none()
            {
                self.launch(vec![]);
            }
        }
        self.restart_telemetry_schedule();
    }

    fn drop_off_main<T: Send + 'static>(&self, value: T) {
        mistkit::app::background(
            self.mtm(),
            move || drop(value),
            |(), _| mistkit::memory::release_unused_pages(),
        );
    }
    fn invalidate_panels(&self, paths: &[PathBuf]) {
        self.cancel_folder_request();
        let v = self.ivars();
        v.probe_seq.set(v.probe_seq.get().wrapping_add(1));
        let dropped = v.panels.borrow_mut().invalidate(paths);
        let jobs = self.ivars().jobs.borrow();
        for mode in MODES {
            if !jobs.running(mode) {
                self.indicate(mode, InlineFeedbackState::Idle);
            }
        }
        drop(jobs);
        if !dropped.is_empty() {
            self.drop_off_main(dropped);
        }
    }
    fn record_disk_space(&self, space: platform::DiskSpace) {
        self.ivars().disk_space.replace(Some(space));
        self.render_topbar_disk();
    }
    fn refresh_disk_space(&self) {
        self.update_sampler(|s| s.invalidate_disk_cache());
        let home = self.ivars().panels.borrow().current.scope.home.clone();
        let home_fast = home.clone();
        let weak_fast = objc2::rc::Weak::new(self);
        mistkit::app::background(
            self.mtm(),
            move || platform::disk(&home_fast),
            move |space, _| {
                if let Some(ctrl) = weak_fast.load() {
                    if let Some(disk) = space {
                        ctrl.record_disk_space(disk);
                    }
                    ctrl.update_status_bar_label();
                }
            },
        );
        let weak = objc2::rc::Weak::new(self);
        mistkit::app::background(
            self.mtm(),
            move || platform::trash_size_bytes(&home),
            move |trash, _| {
                if let Some(ctrl) = weak.load() {
                    ctrl.ivars().trash_stats.set(trash);
                }
            },
        );
    }
    fn probe_protected_paths(&self, paths: Vec<PathBuf>) {
        let v = self.ivars();
        let seq = v.probe_seq.get().wrapping_add(1);
        v.probe_seq.set(seq);
        let weak = objc2::rc::Weak::new(self);
        mistkit::app::background(
            self.mtm(),
            move || {
                paths
                    .into_iter()
                    .map(|p| {
                        let status = match p.symlink_metadata() {
                            Ok(m) if m.is_dir() => PathProbe::Dir,
                            Ok(_) => PathProbe::File,
                            Err(_) => PathProbe::Missing,
                        };
                        (p, status)
                    })
                    .collect::<HashMap<_, _>>()
            },
            move |results, _| {
                if let Some(ctrl) = weak.load()
                    && ctrl.ivars().probe_seq.get() == seq
                {
                    let mut cache = ctrl.ivars().protected_probes.borrow_mut();
                    let changed = *cache != results;
                    *cache = results;
                    drop(cache);
                    if changed && ctrl.ivars().panels.borrow().current.mode == Mode::Settings {
                        ctrl.render_body();
                    }
                }
            },
        );
    }
    fn limit_reports(&self, budget: usize) {
        let v = self.ivars();
        let released = v
            .panels
            .borrow_mut()
            .trim(&v.jobs.borrow(), budget, language());
        if !released.is_empty() {
            for item in &released {
                if let ReleasedReport::Full(mode, _) = item {
                    self.indicate(*mode, InlineFeedbackState::Idle);
                }
            }
            self.drop_off_main(released);
        }
    }
    fn evict_reports_for_background(&self) {
        let v = self.ivars();
        let (released, opt_released) = v.panels.borrow_mut().evict_for_background(&v.jobs.borrow());
        for item in &released {
            if let ReleasedReport::Full(mode, _) = item {
                self.indicate(*mode, InlineFeedbackState::Idle);
            }
        }
        if !released.is_empty() || !opt_released.is_empty() {
            self.drop_off_main((released, opt_released));
        }
    }
    fn save_settings_scroll(&self) {
        if let Some(clip) = self.ivars().body.borrow().settings_clip.as_ref() {
            self.ivars()
                .settings_scroll_y
                .set(clip.bounds().origin.y.max(0.));
        }
    }
    fn add_protected_paths(&self) {
        let l = language();
        if self.busy() {
            self.show_toast(
                l.t(
                    "请等待当前扫描或清理完成后再修改保护路径",
                    "Wait for active tasks before editing protected paths",
                ),
                ToastTone::Warning,
            );
            return;
        }
        let panel = NSOpenPanel::openPanel(self.mtm());
        panel.setCanChooseFiles(true);
        panel.setCanChooseDirectories(true);
        panel.setAllowsMultipleSelection(true);
        panel.setPrompt(Some(&ns(l.t("加入保护", "Protect"))));
        if panel.runModal() != NSModalResponseOK {
            return;
        }
        let urls = panel.URLs();
        let selected = (0..urls.count())
            .map(|i| {
                urls.objectAtIndex(i)
                    .path()
                    .map(|p| PathBuf::from(p.to_string()))
                    .unwrap_or_default()
            })
            .collect();
        let v = self.ivars();
        let seq = v.seq.get().wrapping_add(1);
        let progress = Arc::new(Progress::default());
        if !v.jobs.borrow_mut().start(
            Mode::Settings,
            Job {
                seq,
                progress: progress.clone(),
                kind: JobKind::Protect,
            },
        ) {
            self.show_toast(
                l.t(
                    "请等待其他任务完成后重试",
                    "Wait for other tasks and try again",
                ),
                ToastTone::Warning,
            );
            return;
        }
        v.seq.set(seq);
        self.cancel_folder_request();
        self.show_toast(
            l.t("正在验证保护路径…", "Checking protected paths…"),
            ToastTone::Info,
        );
        let weak = objc2::rc::Weak::new(self);
        mistkit::app::background(
            self.mtm(),
            move || resolve_protections(selected, &progress),
            move |resolved, _| {
                let Some(ctrl) = weak.load() else { return };
                let v = ctrl.ivars();
                if !v.jobs.borrow_mut().finish(Mode::Settings, seq) {
                    return;
                }
                ctrl.indicate(Mode::Settings, InlineFeedbackState::Idle);
                if !v.quit_pending.get() && !v.terminating.get() {
                    ctrl.finish_protection_edit(resolved);
                }
                ctrl.finish_pending_quit();
            },
        );
    }

    fn finish_protection_edit(&self, resolved: Option<Vec<PathBuf>>) {
        let l = language();
        let Some(resolved) = resolved else {
            self.show_toast(
                l.t(
                    "部分路径不可访问，保护列表未更改",
                    "Some paths are unavailable. Protected paths unchanged.",
                ),
                ToastTone::Warning,
            );
            return;
        };
        let mut paths = ignored();
        let before = paths.len();
        for p in resolved {
            if !paths.contains(&p) {
                paths.push(p);
            }
        }
        let added = paths.len() - before;
        if added == 0 {
            self.show_toast(
                l.t(
                    "所选路径已在保护列表中",
                    "Selected paths are already protected",
                ),
                ToastTone::Info,
            );
            return;
        }
        save_ignore(&paths);
        self.invalidate_panels(&paths);
        self.probe_protected_paths(paths);
        self.render_body();
        self.show_toast(
            format!(
                "{} {added} {}",
                l.t("已添加", "Added"),
                l.t("条保护路径", "protected")
            ),
            ToastTone::Success,
        );
    }

    fn remove_protected_path(&self, idx: usize) {
        let l = language();
        if self.busy() {
            self.show_toast(
                l.t(
                    "请等待当前扫描或清理完成后再修改保护路径",
                    "Wait for active tasks before editing protected paths",
                ),
                ToastTone::Warning,
            );
            return;
        }
        let mut paths = ignored();
        if idx >= paths.len() {
            return;
        }
        let removed = paths.remove(idx);
        let name = removed
            .file_name()
            .unwrap_or(removed.as_os_str())
            .to_string_lossy()
            .into_owned();
        save_ignore(&paths);
        self.ivars().protected_probes.borrow_mut().remove(&removed);
        self.invalidate_panels(&paths);
        self.render_body();
        self.show_toast(
            format!("{} · {name}", l.t("已移除保护", "Unprotected")),
            ToastTone::Success,
        );
    }

    fn reveal_path(&self, path: PathBuf, missing_msg: &'static str, mark_protected_missing: bool) {
        let weak = objc2::rc::Weak::new(self);
        mistkit::app::background(
            self.mtm(),
            move || (path.exists(), path),
            move |(exists, path), _| {
                let Some(ctrl) = weak.load() else {
                    return;
                };
                if !exists {
                    if mark_protected_missing {
                        ctrl.ivars()
                            .protected_probes
                            .borrow_mut()
                            .insert(path, PathProbe::Missing);
                        if ctrl.ivars().panels.borrow().current.mode == Mode::Settings {
                            ctrl.render_body();
                        }
                    }
                    ctrl.show_toast(missing_msg, ToastTone::Warning);
                    return;
                }
                let url = NSURL::fileURLWithPath(&ns(&path.to_string_lossy()));
                NSWorkspace::sharedWorkspace()
                    .activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&[url]));
            },
        );
    }

    fn reveal_protected_path(&self, idx: usize) {
        let l = language();
        let Some(path) = ignored().get(idx).cloned() else {
            return;
        };
        self.reveal_path(
            path,
            l.t(
                "该路径当前已不存在（可点击右侧 × 移除保护）",
                "Path no longer exists (click × to remove)",
            ),
            true,
        );
    }

    fn render_toast(&self) {
        let v = self.ivars();
        let host = v
            .shell
            .borrow()
            .as_ref()
            .map(|shell| shell.toast_host.clone());
        let Some(host) = host else {
            return;
        };
        render::clear_subviews(&host);
        let Some((msg, tone)) = v.toast.borrow().clone() else {
            host.setHidden(true);
            return;
        };
        let pane_w = host.bounds().size.width;
        let pill = make_floating_toast(&msg, tone, pane_w, 4.0, self.mtm());
        host.addSubview(&pill);
        host.setHidden(false);
    }

    fn show_toast(&self, msg: impl Into<String>, tone: ToastTone) {
        let v = self.ivars();
        let seq = v.toast_seq.get().wrapping_add(1);
        v.toast_seq.set(seq);
        v.toast.replace(Some((msg.into(), tone)));
        self.render_toast();
        later(2600, move |c| {
            let v = c.ivars();
            if v.toast_seq.get() == seq {
                v.toast.replace(None);
                c.render_toast();
            }
        });
    }

    fn appearance(&self) {
        let a = unsafe {
            match pref("tidoTheme") {
                1 => NSAppearance::appearanceNamed(NSAppearanceNameAqua),
                2 => NSAppearance::appearanceNamed(NSAppearanceNameDarkAqua),
                _ => None,
            }
        };
        // Keep NSApplication following the system so NSStatusBarWindow always matches the menu bar.
        NSApplication::sharedApplication(self.mtm()).setAppearance(None);
        self.ivars().window.setAppearance(a.as_deref());
        if let Some(shell) = self.ivars().shell.borrow().as_ref() {
            let dark = is_dark_appearance(&shell.root);
            super::glass::update_window_backdrop_appearance(&shell.backdrop, dark);
            shell.root.setNeedsDisplay(true);
        }
        if let Some(mb) = self.ivars().menubar.borrow().as_ref() {
            mb.set_popover_appearance(a.as_deref());
        }
    }
    fn menu(&self) {
        let m = self.mtm();
        let l = language();
        updater_ui::set_english(l == Lang::En);
        let root = NSMenu::new(m);
        for (title, items) in [
            (
                "Tido",
                vec![
                    (
                        l.t("偏好设置…", "Settings…"),
                        sel!(tidoClick:),
                        ",",
                        Mode::Settings as isize,
                    ),
                    (
                        l.t("检查更新…", "Check for Updates…"),
                        sel!(tidoClick:),
                        "",
                        TAG_CHECK_UPDATES,
                    ),
                    (
                        l.t("关闭窗口", "Close Window"),
                        sel!(performClose:),
                        "w",
                        -1,
                    ),
                    (l.t("退出 Tido", "Quit Tido"), sel!(terminate:), "q", -1),
                ],
            ),
            (
                l.t("编辑", "Edit"),
                vec![
                    (l.t("撤销", "Undo"), sel!(undo:), "z", -1),
                    (l.t("剪切", "Cut"), sel!(cut:), "x", -1),
                    (l.t("复制", "Copy"), sel!(copy:), "c", -1),
                    (l.t("粘贴", "Paste"), sel!(paste:), "v", -1),
                    (l.t("全选", "Select All"), sel!(selectAll:), "a", -1),
                ],
            ),
            (
                l.t("操作", "Actions"),
                vec![
                    (
                        l.t("开始 / 重新扫描", "Scan / Rescan"),
                        sel!(tidoClick:),
                        "r",
                        TAG_SCAN,
                    ),
                    (
                        l.t("搜索列表", "Find in Results"),
                        sel!(tidoClick:),
                        "f",
                        TAG_FOCUS_SEARCH,
                    ),
                    (
                        l.t("复制路径", "Copy Path"),
                        sel!(tidoClick:),
                        "C",
                        TAG_COPY_SELECTED_PATHS,
                    ),
                ],
            ),
        ] {
            let item = NSMenuItem::new(m);
            root.addItem(&item);
            let sub = NSMenu::initWithTitle(NSMenu::alloc(m), &ns(title));
            item.setSubmenu(Some(&sub));
            for (name, action, key, tag) in items {
                unsafe {
                    let b = NSMenuItem::initWithTitle_action_keyEquivalent(
                        NSMenuItem::alloc(m),
                        &ns(name),
                        Some(action),
                        &ns(key),
                    );
                    if tag >= 0 {
                        b.setTag(tag);
                        b.setTarget(Some(self))
                    }
                    sub.addItem(&b)
                }
            }
        }
        NSApplication::sharedApplication(m).setMainMenu(Some(&root))
    }
    fn state(&self) -> std::cell::RefMut<'_, State> {
        std::cell::RefMut::map(self.ivars().panels.borrow_mut(), |p| &mut p.current)
    }
    fn busy(&self) -> bool {
        !self.ivars().jobs.borrow().0.is_empty()
    }
    fn current_busy(&self) -> bool {
        self.ivars()
            .jobs
            .borrow()
            .running(self.ivars().panels.borrow().current.mode)
    }
    fn indicate(&self, mode: Mode, state: InlineFeedbackState) {
        let v = self.ivars();
        if matches!(state, InlineFeedbackState::Idle) {
            v.indicator_states.borrow_mut().remove(&mode);
        } else {
            v.indicator_states.borrow_mut().insert(mode, state);
        }
        let section = NavSection::from_mode(mode);
        let state = section.feedback(&v.indicator_states.borrow());
        if let Some(shell) = v.shell.borrow().as_ref()
            && let Some(pill) = shell.nav_pills.iter().find(|r| r.section == section)
        {
            pill.indicator
                .setHidden(matches!(state, InlineFeedbackState::Idle));
            pill.indicator.apply_state(&state);
        }
    }
    fn progress(&self, mode: Mode, seq: u64) {
        let v = self.ivars();
        let jobs = v.jobs.borrow();
        let Some(job) = jobs.0.get(&mode) else { return };
        if job.seq != seq {
            return;
        }
        if v.panels.borrow().current.mode == mode
            && v.window.isVisible()
            && !v.window.isMiniaturized()
        {
            self.show_progress(job)
        }
        later(100, move |c| c.progress(mode, seq))
    }
    fn show_progress(&self, job: &Job) {
        let v = self.ivars();
        let body = v.body.borrow();
        if let Some(ctrl) = &body.controls {
            let l = language();
            let stopping = job.progress.stop();
            ctrl.cancel_btn
                .set_enabled(!stopping && !maintenance_finished(job.kind, &job.progress));
            let (status, step_opt) = format_progress_status(job.kind, &job.progress, l);
            let next_step = step_opt.unwrap_or(-1);
            if next_step != ctrl.last_bar_step.get() {
                ctrl.last_bar_step.set(next_step);
                let frame = ctrl.status.frame();
                if next_step < 0 {
                    ctrl.bar.setHidden(true);
                    if (frame.size.width - ctrl.status_w_full).abs() > 0.5 {
                        ctrl.status.setFrame(rect(
                            frame.origin.x,
                            frame.origin.y,
                            ctrl.status_w_full,
                            frame.size.height,
                        ));
                    }
                } else {
                    ctrl.bar.setHidden(false);
                    ctrl.bar.setDoubleValue(f64::from(next_step) * 0.1);
                    if (frame.size.width - ctrl.status_w_bar).abs() > 0.5 {
                        ctrl.status.setFrame(rect(
                            frame.origin.x,
                            frame.origin.y,
                            ctrl.status_w_bar,
                            frame.size.height,
                        ));
                    }
                }
            }
            let mut last = ctrl.last_status.borrow_mut();
            if *last != status {
                let done = job.progress.checked.load(Relaxed);
                for (i, label) in body.maintenance_steps.iter().enumerate() {
                    label.setStringValue(&ns(maintenance_step(i, done, stopping, l)));
                    let color = if i as u64 == done && !stopping {
                        NSColor::controlAccentColor()
                    } else {
                        NSColor::secondaryLabelColor()
                    };
                    label.setTextColor(Some(&color));
                }
                ctrl.status.setStringValue(&ns(&status));
                ctrl.status.setToolTip(Some(&ns(&status)));
                *last = status;
            }
        }
    }
}

fn finish_command_shutdown(c: &Controller) {
    if platform::stop_commands() {
        NSApplication::sharedApplication(c.mtm()).replyToApplicationShouldTerminate(true);
    } else {
        later(25, finish_command_shutdown);
    }
}

fn wait_for_close(c: &Controller) {
    let w = &c.ivars().window;
    if w.isVisible() || w.isMiniaturized() {
        return;
    }
    if updater_ui::busy() || c.busy() {
        later(500, wait_for_close)
    } else {
        NSApplication::sharedApplication(c.mtm()).terminate(None)
    }
}
pub(super) fn checking(state: InlineFeedbackState) {
    ACTIVE.with(|cell| {
        let Some(c) = cell.borrow().clone() else {
            return;
        };
        let v = c.ivars();
        let seq = v.update_seq.get() + 1;
        v.update_seq.set(seq);
        if let Some(slot) = &v.body.borrow().update_slot {
            slot.apply_state(&state)
        }
        if matches!(state, InlineFeedbackState::Confirmed { .. }) {
            later(1300, move |c| {
                if c.ivars().update_seq.get() == seq {
                    checking(InlineFeedbackState::Idle)
                }
            })
        }
    });
}
