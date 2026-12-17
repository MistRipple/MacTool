mod actions;
mod jobs;
#[cfg(test)]
mod tests;

use super::widgets::*;
use crate::core::{i18n::Lang, scan::Scope, *};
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
    NSArray, NSNotification, NSObject, NSObjectProtocol, NSString, NSURL, NSUserDefaults,
};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering::Relaxed},
    time::{Duration, Instant},
};
mod render;
use actions::*;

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
    NSUserDefaults::standardUserDefaults()
        .stringForKey(&ns("protectedPaths"))
        .and_then(|s| serde_json::from_str(&s.to_string()).ok())
        .unwrap_or_default()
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
#[derive(Debug, Clone, PartialEq, Eq)]
struct LaunchOptions {
    panel: Option<Mode>,
    root: Option<PathBuf>,
    auto_scan: bool,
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
        "settings" => Some(Mode::Settings),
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
    };
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        if arg == "--panel"
            && let Some(val) = it.next()
        {
            opts.panel = parse_launch_mode(&val);
        } else if let Some(val) = arg.strip_prefix("--panel=") {
            opts.panel = parse_launch_mode(val);
        } else if arg == "--scan" {
            opts.auto_scan = true;
        } else if arg == "--path"
            && let Some(val) = it.next()
        {
            let p = PathBuf::from(val);
            if p.is_dir() {
                opts.root = Some(p);
            }
        } else if !arg.starts_with('-') {
            let p = PathBuf::from(arg);
            if p.is_dir() {
                opts.root = Some(p);
            }
        }
    }
    opts
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChangeFilter {
    All,
    Grown,
    Shrunk,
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

struct State {
    mode: Mode,
    scope: Scope,
    report: Option<Report>,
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
    large_filter: LargeFilter,
    change_filter: ChangeFilter,
    review: bool,
    message: String,
    seq: u64,
    map: bool,
}
impl State {
    fn new(home: PathBuf, mode: Mode, ignored: Vec<PathBuf>) -> Self {
        let mut scope = Scope::local(home, mode);
        scope.ignored = ignored;
        Self {
            mode,
            scope,
            report: None,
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
            large_filter: LargeFilter::All,
            change_filter: ChangeFilter::All,
            review: false,
            message: String::new(),
            seq: 0,
            map: true,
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

    fn reset(&mut self) {
        self.unviewed = false;
        self.released_path = None;
        self.scroll_y = 0.;
        self.review_y = 0.;
        self.selected.clear();
        self.query.clear();
        self.kind_filter = None;
        self.large_filter = LargeFilter::All;
        self.change_filter = ChangeFilter::All;
        self.review = false;
        self.message.clear()
    }
    fn clear_report(&mut self) {
        self.reset();
        self.retained = 0;
        self.report = None;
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
        let large_filter = self.large_filter;
        let change_filter = self.change_filter;
        let is_changes = self.mode == Mode::Changes;
        let is_large = self.mode == Mode::Large;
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
                    };
                let large_ok = !is_large
                    || large_filter == LargeFilter::All
                    || large_category(&r.path) == large_filter;
                change_ok
                    && large_ok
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
            if row.selectable() && row.kind != Kind::Related {
                any = true;
                if !self.selected.contains(&i) {
                    return false;
                }
            }
        }
        any
    }
    /// Toggle all visible selectable rows, cascading hidden `Kind::Related` rows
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
                if row.selectable() {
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
            if self.selected.is_empty() {
                self.review = false;
            }
        } else {
            for &i in indices {
                let row = &report.rows[i];
                if row.selectable() && row.kind != Kind::Related {
                    self.selected.insert(i);
                }
            }
        }
    }
}
struct Panels {
    current: State,
    parked: HashMap<Mode, State>,
}
impl Panels {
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
        let mut next = self.parked.remove(&mode).unwrap_or_else(|| {
            State::new(
                self.current.scope.home.clone(),
                mode,
                self.current.scope.ignored.clone(),
            )
        });
        next.unviewed = false;
        self.current.last_visit = Instant::now();
        let old = std::mem::replace(&mut self.current, next);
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
    fn get_mut(&mut self, mode: Mode) -> Option<&mut State> {
        if self.current.mode == mode {
            Some(&mut self.current)
        } else {
            self.parked.get_mut(&mode)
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
            panel.retained = 0;
            if let Some(report) = panel.report.take() {
                dropped.push(report);
            }
        }
        dropped
    }
}
struct Job {
    seq: u64,
    progress: Arc<Progress>,
    removing: bool,
}
#[derive(Default)]
struct Jobs(HashMap<Mode, Job>);
impl Jobs {
    fn running(&self, mode: Mode) -> bool {
        self.0.contains_key(&mode)
    }
    fn removing(&self) -> bool {
        self.0.values().any(|j| j.removing)
    }
    fn start(&mut self, mode: Mode, job: Job) -> bool {
        if self.running(mode) || self.removing() || job.removing && !self.0.is_empty() {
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
    last_status: RefCell<String>,
    last_bar_step: Cell<i32>,
}
struct NavRow {
    mode: Mode,
    surface: Retained<TidoInteractiveRow>,
    icon: Retained<NSImageView>,
    label: Retained<NSTextField>,
    indicator: Retained<InlineFeedbackSlot>,
}
struct Shell {
    root: Retained<MistFlippedView>,
    sidebar_host: Retained<MistFlippedView>,
    divider: Retained<MistCardView>,
    body_host: Retained<MistFlippedView>,
    toast_host: Retained<MistFlippedView>,
    storage_host: Retained<MistFlippedView>,
    nav_rows: Vec<NavRow>,
}
struct HeaderSelect {
    checkbox: Retained<NSButton>,
    label: Retained<NSTextField>,
    selectable_indices: Vec<usize>,
}
/// View references owned by the currently rendered body pane; dropped together on body rebuild.
#[derive(Default)]
struct BodyViews {
    controls: Option<Controls>,
    update_slot: Option<Retained<InlineFeedbackSlot>>,
    search_field: Option<Retained<NSSearchField>>,
    sort_host: Option<Retained<MistFlippedView>>,
    scope_host: Option<Retained<MistFlippedView>>,
    results_host: Option<Retained<MistFlippedView>>,
    dock_host: Option<Retained<MistFlippedView>>,
    header_select: Option<HeaderSelect>,
    sunburst: Option<render::SunburstSync>,
    settings_clip: Option<Retained<NSClipView>>,
}
enum ReleasedReport {
    SpaceIndex(#[allow(dead_code)] space::ReleasedIndex),
    Full(Mode, #[allow(dead_code)] Report),
}

// Soft budget for parked background tab reports. Large enough to hold a full Home Space
// tree plus all other tabs concurrently; active, selected, review, running and unviewed
// panels stay protected.
const REPORT_BUDGET: usize = 160 * 1024 * 1024;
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
    icon_cache: RefCell<mistkit::memory::ImageCache<Retained<NSImage>>>,
    protected_probes: RefCell<HashMap<PathBuf, PathProbe>>,
    probe_seq: Cell<u64>,
    seq: Cell<u64>,
    resize: Cell<u64>,
    quit_pending: Cell<bool>,
    update_seq: Cell<u64>,
    toast: RefCell<Option<(String, ToastTone)>>,
    toast_seq: Cell<u64>,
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
 }
 unsafe impl NSApplicationDelegate for Controller{
 #[unsafe(method(applicationDidFinishLaunching:))]
 fn start(&self,_:&NSNotification){
 let app=NSApplication::sharedApplication(self.mtm());
 app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
 let opts = parse_launch_options(std::env::args().skip(1));
 {
     let v = self.ivars();
     if let Some(mode) = opts.panel {
         v.panels.borrow_mut().switch(mode);
     }
     if let Some(root) = opts.root.and_then(|p| p.canonicalize().ok()).filter(|p| p.is_dir()) {
         let mut s = self.state();
         if s.mode.folder() && scan::folder_supported(&s.scope, s.mode, &root) {
             s.scope.root = root;
             s.clear_report();
         }
     }
 }
 let w=&self.ivars().window;
 w.setDelegate(Some(ProtocolObject::from_ref(self)));
 self.appearance();self.menu();self.render_full();self.refresh_disk_space();w.center();w.makeKeyAndOrderFront(None);super::activate_tido_app(self.mtm());
 updater_ui::maybe_schedule_daily_auto_check();
 if (opts.auto_scan || self.state().mode == Mode::Changes) && !self.current_busy() {
     self.launch(vec![]);
 }
 }
 #[unsafe(method(applicationShouldTerminateAfterLastWindowClosed:))]
 fn close(&self,_:&NSApplication)->bool{
 if updater_ui::busy(){later(500,wait_for_close);false}else{!self.busy()}
 }
 #[unsafe(method(applicationShouldTerminate:))]
 fn should_terminate(&self,_:&NSApplication)->NSApplicationTerminateReply{
 let v = self.ivars();
 if v.jobs.borrow().removing() {
     let l = language();
     if confirm_alert(
         l.t("正在将文件移至废纸篓", "Moving Files to Trash"),
         l.t(
             "当前仍有清理任务正在执行。建议等待完成；若选择取消剩余项目，Tido 会在当前文件安全结束后自动退出。",
             "A Trash operation is still in progress. Waiting is recommended; cancelling stops remaining items safely before quitting.",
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
     self.show_toast(
         l.t(
             "正在安全停止剩余移动，完成后将自动退出",
             "Stopping remaining moves safely before quitting…",
         ),
         ToastTone::Info,
     );
     return NSApplicationTerminateReply::TerminateCancel;
 }
 for job in v.jobs.borrow().0.values() {
     job.progress.cancel();
 }
 NSApplicationTerminateReply::TerminateNow
 }
 #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
 fn reopen(&self,_:&NSApplication,_visible:bool)->bool{self.ivars().window.makeKeyAndOrderFront(None);true}
 }
 impl Controller{
 #[unsafe(method(tidoClick:))]
 fn click(&self,sender:&AnyObject){let tag:isize=unsafe{msg_send![sender,tag]};self.act(tag)}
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
 #[unsafe(method(tidoChangeFilter:))]
 fn change_filter_action(&self,sender:&NSButton){self.act(TAG_CHANGE_FILTER_BASE+sender.tag())}
 #[unsafe(method(tidoAddProtected:))]
 fn add_protected_action(&self,_:&AnyObject){self.add_protected_paths()}
 #[unsafe(method(tidoRemoveProtected:))]
 fn remove_protected_action(&self,sender:&AnyObject){let idx:isize=unsafe{msg_send![sender,tag]};if idx>=0{self.remove_protected_path(idx as usize)}}
 #[unsafe(method(tidoRevealProtected:))]
 fn reveal_protected_action(&self,sender:&AnyObject){let idx:isize=unsafe{msg_send![sender,tag]};if idx>=0{self.reveal_protected_path(idx as usize)}}
 #[unsafe(method(tidoBreadcrumb:))]
 fn breadcrumb_action(&self,sender:&AnyObject){let depth:isize=unsafe{msg_send![sender,tag]};if depth>=0{self.jump_breadcrumb(depth as usize)}}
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
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    window.setMinSize(CGSize::new(960., 640.));
    window.setTitle(&ns("Tido"));
    window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    window.setTitlebarAppearsTransparent(true);
    window.setMovableByWindowBackground(true);
    let home = std::env::home_dir()
        .expect("Home directory")
        .canonicalize()
        .expect("Home directory");
    let panels = Panels {
        current: State::new(home, Mode::Smart, ignored()),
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
        icon_cache: RefCell::new(mistkit::memory::ImageCache::new(ICON_CACHE_BUDGET)),
        protected_probes: RefCell::new(HashMap::new()),
        probe_seq: Cell::new(0),
        seq: Cell::new(0),
        resize: Cell::new(0),
        quit_pending: Cell::new(false),
        update_seq: Cell::new(0),
        toast: RefCell::new(None),
        toast_seq: Cell::new(0),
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
    fn drop_off_main<T: Send + 'static>(&self, value: T) {
        mistkit::app::background(
            self.mtm(),
            move || drop(value),
            |(), _| mistkit::memory::release_unused_pages(),
        );
    }
    fn invalidate_panels(&self, paths: &[PathBuf]) {
        let dropped = self.ivars().panels.borrow_mut().invalidate(paths);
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
    fn refresh_disk_space(&self) {
        let home = self.ivars().panels.borrow().current.scope.home.clone();
        let weak = objc2::rc::Weak::new(self);
        mistkit::app::background(
            self.mtm(),
            move || platform::disk(&home),
            move |space, _| {
                if let Some(ctrl) = weak.load() {
                    ctrl.ivars().disk_space.replace(space);
                    ctrl.render_storage_well();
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
        let mut paths = ignored();
        let mut added = 0usize;
        for i in 0..urls.count() {
            let url = urls.objectAtIndex(i);
            if let Some(p) = url
                .path()
                .and_then(|s| PathBuf::from(s.to_string()).canonicalize().ok())
                && !paths.contains(&p)
            {
                paths.push(p);
                added += 1;
            }
        }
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
        NSApplication::sharedApplication(self.mtm()).setAppearance(a.as_deref());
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
                    (l.t("偏好设置…", "Settings…"), sel!(tidoClick:), ",", 9),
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
            v.indicator_states.borrow_mut().insert(mode, state.clone());
        }
        if let Some(shell) = v.shell.borrow().as_ref()
            && let Some(row) = shell.nav_rows.iter().find(|r| r.mode == mode)
        {
            row.indicator
                .setHidden(matches!(state, InlineFeedbackState::Idle));
            row.indicator.apply_state(&state);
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
        later(200, move |c| c.progress(mode, seq))
    }
    fn show_progress(&self, job: &Job) {
        let v = self.ivars();
        let p = &job.progress;
        if let Some(ctrl) = &v.body.borrow().controls {
            let l = language();
            let total = p.total.load(Relaxed);
            let n = p.checked.load(Relaxed);
            let mut next_step = -1i32;
            let status = if p.stop() {
                l.t("正在取消…", "Cancelling…").into()
            } else if p.waiting.load(Relaxed) {
                l.t("等待其他扫描完成…", "Waiting for a scan slot…").into()
            } else if total > 0 {
                let percent = (100. * n as f64 / total as f64).clamp(0., 100.);
                next_step = (percent * 2.0).round() as i32;
                format!(
                    "{} {} / {}",
                    if job.removing {
                        l.t("正在移动", "Moving")
                    } else {
                        l.t("正在校验", "Verifying")
                    },
                    fmt_count(n),
                    fmt_count(total),
                )
            } else {
                format!(
                    "{} {}  ·  {}",
                    l.t("已检查", "Checked"),
                    fmt_count(p.visited.load(Relaxed)),
                    l.t("正在扫描…", "Scanning…")
                )
            };
            if next_step != ctrl.last_bar_step.get() {
                ctrl.last_bar_step.set(next_step);
                if next_step < 0 {
                    ctrl.bar.setHidden(true);
                } else {
                    ctrl.bar.setHidden(false);
                    ctrl.bar.setDoubleValue(f64::from(next_step) * 0.5);
                }
            }
            let mut last = ctrl.last_status.borrow_mut();
            if *last != status {
                ctrl.status.setStringValue(&ns(&status));
                *last = status;
            }
        }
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
