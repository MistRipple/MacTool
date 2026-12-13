use super::{updater_ui, widgets::*};
use crate::core::{i18n::Lang, scan::Scope, *};
use crate::platform;
use dispatch2::{DispatchQueue, DispatchTime};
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
    let mut t = std::mem::MaybeUninit::uninit();
    // SAFETY: localtime_r writes to t on success.
    unsafe {
        if libc::localtime_r(&secs, t.as_mut_ptr()).is_null() {
            return String::new();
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

struct State {
    mode: Mode,
    scope: Scope,
    report: Option<Report>,
    selected: BTreeSet<usize>,
    sort: sort::Sort,
    scroll_y: f64,
    review_y: f64,
    query: String,
    kind_filter: Option<Kind>,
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
            selected: BTreeSet::new(),
            sort: sort::Sort::initial(mode),
            scroll_y: 0.,
            review_y: 0.,
            query: String::new(),
            kind_filter: None,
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
            .unwrap_or(&self.scope.root)
    }
    fn navigate(&mut self, index: Option<usize>) {
        if let Some(r) = self.report.as_mut()
            && match index {
                Some(i) => r.enter(i),
                None => r.back(),
            }
        {
            self.reset()
        }
    }

    fn reset(&mut self) {
        self.scroll_y = 0.;
        self.review_y = 0.;
        self.selected.clear();
        self.query.clear();
        self.kind_filter = None;
        self.change_filter = ChangeFilter::All;
        self.review = false;
        self.message.clear()
    }
    fn offset(&mut self) -> &mut f64 {
        if self.review {
            &mut self.review_y
        } else {
            &mut self.scroll_y
        }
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
        let change_filter = self.change_filter;
        let is_changes = self.mode == Mode::Changes;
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
                change_ok
                    && kind_filter.is_none_or(|k| r.kind == k)
                    && (q.is_empty()
                        || r.path.to_string_lossy().to_lowercase().contains(&q)
                        || r.id.to_lowercase().contains(&q)
                        || r.kind.label(lang).to_lowercase().contains(&q))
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
        let changed = snapshot.is_some_and(|snap| snap.ignored != panel.scope.ignored);
        if let Some(snap) = snapshot {
            panel.scope.minimum = snap.minimum;
        }
        panel.reset();
        panel.report = None;
        changed
    }

    fn switch(&mut self, mode: Mode) {
        if self.current.mode == mode {
            return;
        }
        let next = self.parked.remove(&mode).unwrap_or_else(|| {
            State::new(
                self.current.scope.home.clone(),
                mode,
                self.current.scope.ignored.clone(),
            )
        });
        let old = std::mem::replace(&mut self.current, next);
        self.parked.insert(old.mode, old);
    }
    fn get_mut(&mut self, mode: Mode) -> Option<&mut State> {
        if self.current.mode == mode {
            Some(&mut self.current)
        } else {
            self.parked.get_mut(&mode)
        }
    }
    fn invalidate(&mut self, paths: &[PathBuf]) {
        for panel in self
            .parked
            .values_mut()
            .chain(std::iter::once(&mut self.current))
        {
            panel.scope.ignored = paths.to_vec();
            panel.reset();
            panel.report = None;
        }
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
    fn start(&mut self, mode: Mode, job: Job) -> bool {
        if self.running(mode)
            || self.0.values().any(|j| j.removing)
            || job.removing && !self.0.is_empty()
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
    scan_btn: Retained<TidoCapsuleButton>,
    spinner: Retained<NSProgressIndicator>,
    status: Retained<NSTextField>,
    bar: Retained<NSProgressIndicator>,
    cancel: Retained<TidoCapsuleButton>,
}
struct Vars {
    window: Retained<NSWindow>,
    panels: RefCell<Panels>,
    jobs: RefCell<Jobs>,
    indicators: RefCell<HashMap<Mode, Retained<InlineFeedbackSlot>>>,
    controls: RefCell<Option<Controls>>,
    list: RefCell<Option<render::ScrollList>>,
    seq: Cell<u64>,
    resize: Cell<u64>,
    update_slot: RefCell<Option<Retained<InlineFeedbackSlot>>>,
    update_seq: Cell<u64>,
    toast: RefCell<Option<(String, ToastTone)>>,
    toast_seq: Cell<u64>,
    toast_host: RefCell<Option<Retained<TidoFlippedView>>>,
}
define_class!(
 #[unsafe(super(NSObject))]
 #[thread_kind=MainThreadOnly]
 #[ivars=Vars]
 struct Controller;
 unsafe impl NSObjectProtocol for Controller{}
 unsafe impl NSWindowDelegate for Controller{
 #[unsafe(method(windowDidResize:))]
 fn resize(&self,_:&NSNotification){let v=self.ivars();let n=v.resize.get()+1;v.resize.set(n);later(40,move|c|if c.ivars().resize.get()==n{c.render()});}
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
         if s.mode.folder() {
             s.scope.root = root;
             s.reset();
             s.report = None;
         }
     }
 }
 let w=&self.ivars().window;
 w.setDelegate(Some(ProtocolObject::from_ref(self)));
 self.appearance();self.menu();self.render();w.center();w.makeKeyAndOrderFront(None);super::activate_tido_app(self.mtm());
 updater_ui::maybe_schedule_daily_auto_check();
 if (opts.auto_scan || self.state().mode == Mode::Changes) && !self.current_busy() {
     self.launch(vec![]);
 }
 }
 #[unsafe(method(applicationShouldTerminateAfterLastWindowClosed:))]
 fn close(&self,_:&NSApplication)->bool{
 if updater_ui::busy(){later(500,wait_for_close);false}else{!self.busy()}
 }
 #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
 fn reopen(&self,_:&NSApplication,_visible:bool)->bool{self.ivars().window.makeKeyAndOrderFront(None);true}
 }
 impl Controller{
 #[unsafe(method(tidoClick:))]
 fn click(&self,sender:&AnyObject){let tag:isize=unsafe{msg_send![sender,tag]};self.act(tag)}
 #[unsafe(method(tidoLang:))]
 fn lang_action(&self,sender:&NSButton){self.act(60+sender.tag())}
 #[unsafe(method(tidoTheme:))]
 fn theme_action(&self,sender:&NSButton){self.act(63+sender.tag())}
 #[unsafe(method(tidoSort:))]
 fn sort_action(&self,sender:&NSButton){self.act(36+sender.tag())}
 #[unsafe(method(tidoLargeMin:))]
 fn large_min_action(&self,sender:&NSButton){self.act(70+sender.tag())}
 #[unsafe(method(tidoViewMode:))]
 fn view_mode_action(&self,sender:&NSButton){self.act(73+sender.tag())}
 #[unsafe(method(tidoAutoUpdate:))]
 fn auto_update_action(&self,sender:&NSButton){self.act(75+sender.tag())}
 #[unsafe(method(tidoSmartFilter:))]
 fn smart_filter_action(&self,sender:&NSButton){self.act(77+sender.tag())}
 #[unsafe(method(tidoChangeFilter:))]
 fn change_filter_action(&self,sender:&NSButton){self.act(81+sender.tag())}
 #[unsafe(method(tidoAddProtected:))]
 fn add_protected_action(&self,_:&AnyObject){self.add_protected_paths()}
 #[unsafe(method(tidoRemoveProtected:))]
 fn remove_protected_action(&self,sender:&AnyObject){let idx:isize=unsafe{msg_send![sender,tag]};if idx>=0{self.remove_protected_path(idx as usize)}}
 #[unsafe(method(tidoRevealProtected:))]
 fn reveal_protected_action(&self,sender:&AnyObject){let idx:isize=unsafe{msg_send![sender,tag]};if idx>=0{self.reveal_protected_path(idx as usize)}}
 #[unsafe(method(tidoScrolled:))]
 fn scrolled(&self,_:&NSNotification){self.refresh_rows()}
 #[unsafe(method(tidoSearch:))]
 fn search(&self,sender:&NSSearchField){if !self.current_busy() {let mut s=self.state();s.query=sender.stringValue().to_string();s.scroll_y=0.;drop(s);self.render()}}
 }
);
pub fn run() {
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
        window,
        panels: RefCell::new(panels),
        jobs: RefCell::new(Jobs::default()),
        indicators: RefCell::new(HashMap::new()),
        controls: RefCell::new(None),
        list: RefCell::new(None),
        seq: Cell::new(0),
        resize: Cell::new(0),
        update_seq: Cell::new(0),
        update_slot: RefCell::new(None),
        toast: RefCell::new(None),
        toast_seq: Cell::new(0),
        toast_host: RefCell::new(None),
    });
    let ctrl: Retained<Controller> = unsafe { msg_send![super(obj), init] };
    ACTIVE.with(|c| c.replace(Some(ctrl.clone())));
    app.setDelegate(Some(ProtocolObject::from_ref(&*ctrl)));
    app.run();
}
impl Controller {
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
        self.ivars().panels.borrow_mut().invalidate(&paths);
        self.render();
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
        self.ivars().panels.borrow_mut().invalidate(&paths);
        self.render();
        self.show_toast(
            format!("{} · {name}", l.t("已移除保护", "Unprotected")),
            ToastTone::Success,
        );
    }

    fn reveal_protected_path(&self, idx: usize) {
        let l = language();
        let paths = ignored();
        let Some(path) = paths.get(idx) else {
            return;
        };
        if !path.exists() {
            self.show_toast(
                l.t(
                    "该路径当前已不存在（可点击右侧 × 移除保护）",
                    "Path no longer exists (click × to remove)",
                ),
                ToastTone::Warning,
            );
            return;
        }
        let url = NSURL::fileURLWithPath(&ns(&path.to_string_lossy()));
        NSWorkspace::sharedWorkspace()
            .activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&[url]));
    }

    fn render_toast(&self) {
        let v = self.ivars();
        let Some(host) = v.toast_host.borrow().clone() else {
            return;
        };
        let subviews = host.subviews();
        for i in (0..subviews.count()).rev() {
            subviews.objectAtIndex(i).removeFromSuperview();
        }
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
        updater_ui::set_update_language(l);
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
                        67,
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
    fn act(&self, tag: isize) {
        let v = self.ivars();
        let l = language();
        if (0..=9).contains(&tag) {
            let mode = MODES[tag as usize];
            v.panels.borrow_mut().switch(mode);
            self.render();
            if mode == Mode::Changes && !self.current_busy() {
                self.launch(vec![])
            }
            return;
        }
        if self.current_busy() {
            if tag == 21
                && let Some(job) = v.jobs.borrow().0.get(&v.panels.borrow().current.mode)
            {
                job.progress.cancel()
            }
            return;
        }
        let mut s = self.state();
        // Read-only workers may overlap. Keep destructive operations and changes to
        // the protection list exclusive so no result can outlive a changed policy.
        if self.busy() && (matches!(tag, 27 | 30) || (tag >= 100 && tag % 10 == 4)) {
            drop(s);
            show_alert(
                l.t("仍有后台任务", "Background tasks in progress"),
                l.t(
                    "请等待扫描完成或取消扫描，再移动文件或更改保护路径。",
                    "Finish or cancel scans before moving files or changing protected paths.",
                ),
                NSAlertStyle::Informational,
                l.t("好", "OK"),
                self.mtm(),
            );
            return;
        }
        match tag {
            20 => {
                drop(s);
                self.launch(vec![]);
                return;
            }
            22 => {
                let panel = NSOpenPanel::openPanel(self.mtm());
                panel.setCanChooseFiles(false);
                panel.setCanChooseDirectories(true);
                panel.setAllowsMultipleSelection(false);
                panel.setDirectoryURL(Some(&NSURL::fileURLWithPath(&ns(&s
                    .path()
                    .to_string_lossy()))));
                drop(s);
                if panel.runModal() == NSModalResponseOK
                    && let Some(p) = panel
                        .URL()
                        .and_then(|u| u.path())
                        .and_then(|p| PathBuf::from(p.to_string()).canonicalize().ok())
                {
                    let mut s = self.state();
                    s.scope.root = p;
                    s.reset();
                    s.report = None;
                    drop(s);
                    self.render();
                    self.launch(vec![]);
                }
                return;
            }
            23 => s.navigate(None),
            26 => {
                s.review = !s.review;
                s.review_y = 0.
            }
            27 => {
                let rows = s.chosen();
                if rows.is_empty() || !s.review {
                    return;
                }
                let bytes = size(rows.iter().map(|r| r.bytes).sum());
                let body=format!("{} · {bytes}\n\n{}",rows.len(),l.t("请确认已核对列表并退出相关应用。清倒废纸篓后才会释放空间。","Review the list and quit affected apps. Space is reclaimed after emptying Trash."));
                drop(s);
                if confirm_alert(
                    l.t(
                        "将已核对的项目移至废纸篓？",
                        "Move reviewed items to Trash?",
                    ),
                    &body,
                    l.t("移至废纸篓", "Move to Trash"),
                    l.t("取消", "Cancel"),
                    NSAlertStyle::Warning,
                    self.mtm(),
                ) {
                    self.launch(rows)
                }
                return;
            }
            28 => {
                s.selected.clear();
                s.review = false;
            }
            29 => {
                s.scope.minimum = match s.scope.minimum {
                    100_000_000 => 500_000_000,
                    500_000_000 => 1_000_000_000,
                    _ => 100_000_000,
                };
                s.reset();
                s.report = None
            }
            30 => {
                drop(s);
                if !confirm_alert(
                    l.t("清空所有受保护路径？", "Clear all protected paths?"),
                    l.t(
                        "下次扫描将重新包括这些项目。",
                        "These items will be included in future scans.",
                    ),
                    l.t("全部清空", "Clear All"),
                    l.t("取消", "Cancel"),
                    NSAlertStyle::Warning,
                    self.mtm(),
                ) {
                    return;
                }
                save_ignore(&[]);
                v.panels.borrow_mut().invalidate(&[]);
                self.render();
                self.show_toast(
                    l.t("已清空受保护路径列表", "Protected paths cleared"),
                    ToastTone::Success,
                );
                return;
            }
            36 | 37 => {
                s.sort.select(if tag == 36 {
                    sort::Field::Size
                } else {
                    sort::Field::Time
                });
                s.scroll_y = 0.;
                s.review_y = 0.;
            }
            38 => {
                let indices = s.visible(l);
                let all_sel = s.all_visible_selectable_selected(&indices);
                let state = &mut *s;
                if all_sel {
                    if let Some(report) = &state.report {
                        for &i in &indices {
                            let row = &report.rows[i];
                            if row.selectable() {
                                state.selected.remove(&i);
                            }
                        }
                    }
                    if state.selected.is_empty() {
                        state.review = false;
                    }
                } else if let Some(report) = &state.report {
                    for &i in &indices {
                        let row = &report.rows[i];
                        if row.selectable() && row.kind != Kind::Related {
                            state.selected.insert(i);
                        }
                    }
                }
            }
            70..=72 => {
                let next_min = match tag {
                    70 => 100_000_000,
                    71 => 500_000_000,
                    _ => 1_000_000_000,
                };
                if s.scope.minimum != next_min {
                    s.scope.minimum = next_min;
                    s.reset();
                    s.report = None;
                }
            }
            73 | 74 => {
                s.map = tag == 73;
            }
            75 | 76 => {
                let enabled = tag == 76;
                updater_ui::save_auto_check_pref(enabled);
                drop(s);
                self.render();
                self.show_toast(
                    if enabled {
                        l.t("已开启每日自动检查更新", "Daily update checks enabled")
                    } else {
                        l.t("已关闭自动检查更新", "Automatic update checks disabled")
                    },
                    ToastTone::Info,
                );
                return;
            }
            77..=80 => {
                let next = match tag {
                    78 => Some(Kind::Cache),
                    79 => Some(Kind::Log),
                    80 => Some(Kind::Installer),
                    _ => None,
                };
                if s.kind_filter != next {
                    s.kind_filter = next;
                    s.scroll_y = 0.;
                }
            }
            81..=83 => {
                let next = match tag {
                    82 => ChangeFilter::Grown,
                    83 => ChangeFilter::Shrunk,
                    _ => ChangeFilter::All,
                };
                if s.change_filter != next {
                    s.change_filter = next;
                    s.scroll_y = 0.;
                }
            }
            84 => {
                let scope = s.scope.clone();
                drop(s);
                if !confirm_alert(
                    l.t("清空所有本地快照历史？", "Clear all local snapshots?"),
                    l.t(
                        "仅清除本机保存的体积对比基线（usage.json），不会影响任何实际文件。",
                        "Removes only the local size baseline history (usage.json). Your files stay untouched.",
                    ),
                    l.t("清空快照", "Clear Snapshots"),
                    l.t("取消", "Cancel"),
                    NSAlertStyle::Warning,
                    self.mtm(),
                ) {
                    return;
                }
                match history::clear(&scope) {
                    Ok(()) => {
                        {
                            let mut s = self.state();
                            s.reset();
                            s.report = Some(Report::default());
                        }
                        self.render();
                        self.show_toast(
                            l.t(
                                "已清空历史快照，下次扫描将建立新基线",
                                "Snapshots cleared. Next scan sets a new baseline",
                            ),
                            ToastTone::Success,
                        );
                    }
                    Err(_) => {
                        self.show_toast(
                            l.t("清空快照失败，请检查文件权限", "Failed to clear snapshots"),
                            ToastTone::Warning,
                        );
                    }
                }
                return;
            }
            33..=35 => {
                let target_kind = [Kind::Cache, Kind::Log, Kind::Installer][tag as usize - 33];
                s.kind_filter = if s.kind_filter == Some(target_kind) {
                    None
                } else {
                    Some(target_kind)
                };
                s.scroll_y = 0.;
            }
            32 => {
                s.map = !s.map;
            }
            31 => {
                s.query.clear();
                s.kind_filter = None;
                s.change_filter = ChangeFilter::All;
                s.scroll_y = 0.
            }
            60..=62 => {
                set_pref("tidoLanguage", tag - 60);
                self.menu();
                s.message.clear();
                let next_l = language();
                drop(s);
                self.render();
                self.show_toast(
                    next_l.t("界面语言已切换为简体中文", "Language switched to English"),
                    ToastTone::Success,
                );
                return;
            }
            63..=65 => {
                set_pref("tidoTheme", tag - 63);
                self.appearance();
                drop(s);
                self.render();
                self.show_toast(
                    match tag - 63 {
                        1 => l.t("已切换为浅色外观", "Switched to Light appearance"),
                        2 => l.t("已切换为深色外观", "Switched to Dark appearance"),
                        _ => l.t("外观已设为跟随系统", "Appearance set to Auto"),
                    },
                    ToastTone::Info,
                );
                return;
            }
            66 => updater_ui::save_auto_check_pref(!updater_ui::load_auto_check_pref()),
            67 => {
                let show = s.mode != Mode::Settings;
                drop(s);
                if show {
                    self.act(9)
                }
                updater_ui::start_update_check(true);
                return;
            }
            68 => {
                platform::open_external_url(crate::core::updater::RELEASES_PAGE_URL);
                return;
            }
            69 => {
                let paths = ignored();
                drop(s);
                let body = if paths.is_empty() {
                    l.t(
                        "当前尚未添加受保护路径。你可以在扫描结果中点击盾牌图标保护重要文件或目录。",
                        "No protected paths yet. Click the shield icon on any scan result to protect it.",
                    )
                    .to_string()
                } else {
                    paths
                        .iter()
                        .map(|p| p.display().to_string())
                        .collect::<Vec<_>>()
                        .join("\n")
                };
                show_alert(
                    l.t("已保护的路径", "Protected Paths"),
                    &body,
                    NSAlertStyle::Informational,
                    l.t("好", "OK"),
                    self.mtm(),
                );
                return;
            }
            100.. => {
                let index = (tag as usize - 100) / 10;
                let Some(row) = s.report.as_ref().and_then(|r| r.rows.get(index)).cloned() else {
                    return;
                };
                match tag % 10 {
                    0 if row.selectable() => {
                        if !s.selected.remove(&index) {
                            if row.kind == Kind::Related {
                                let parent = s
                                    .report
                                    .as_ref()
                                    .unwrap()
                                    .rows
                                    .iter()
                                    .position(|r| r.kind == Kind::App && r.group == row.group);
                                if !parent.is_some_and(|i| s.selected.contains(&i)) {
                                    drop(s);
                                    self.render();
                                    self.show_toast(
                                        l.t("请先勾选所属应用", "Select the app first"),
                                        ToastTone::Warning,
                                    );
                                    return;
                                }
                            }
                            s.selected.insert(index);
                        } else if row.kind == Kind::App {
                            let mut selected = std::mem::take(&mut s.selected);
                            selected
                                .retain(|&i| s.report.as_ref().unwrap().rows[i].group != row.group);
                            s.selected = selected;
                        }
                        if s.selected.is_empty() {
                            s.review = false
                        }
                        s.message.clear();
                    }
                    1 => {
                        if !row.path.exists() {
                            drop(s);
                            self.show_toast(
                                l.t(
                                    "该路径当前已不存在（可能已被清理或移动）",
                                    "Path no longer exists on disk",
                                ),
                                ToastTone::Warning,
                            );
                            return;
                        }
                        let url = NSURL::fileURLWithPath(&ns(&row.path.to_string_lossy()));
                        NSWorkspace::sharedWorkspace()
                            .activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&[url]));
                        return;
                    }
                    7 if row.kind == Kind::Change => {
                        let target_dir = if row.path.is_dir() {
                            Some(row.path.clone())
                        } else {
                            row.path
                                .parent()
                                .filter(|p| p.is_dir())
                                .map(Path::to_path_buf)
                        };
                        let Some(dir) = target_dir.and_then(|p| p.canonicalize().ok()) else {
                            drop(s);
                            self.show_toast(
                                l.t(
                                    "目录已不存在，无法在空间分析中排查",
                                    "Folder no longer exists",
                                ),
                                ToastTone::Warning,
                            );
                            return;
                        };
                        drop(s);
                        self.inspect_snapshot(Mode::Space, Some(dir), None);
                        return;
                    }
                    8 if row.kind == Kind::Change => {
                        let Some(&mode) = MODES.get(row.group) else {
                            return;
                        };
                        let Some(snapshot) = row.snapshot else { return };
                        drop(s);
                        self.inspect_snapshot(
                            mode,
                            mode.folder().then(|| snapshot.root.clone()),
                            Some(&snapshot),
                        );
                        return;
                    }
                    2 if row.kind == Kind::Folder => s.navigate(Some(index)),
                    3 => {
                        let body = format!(
                            "{}\n{} · {}\n{}\n\n{}",
                            row.path.display(),
                            size(row.bytes),
                            row.id,
                            if row.modified > 0 {
                                now_date(row.modified)
                            } else {
                                String::new()
                            },
                            row.hold
                                .map_or_else(|| row.kind.impact(l), |hold| hold.reason(l))
                        );
                        let body = if let Some(path) = row.keeper_path() {
                            format!("{body}\n{}  {}", l.t("保留", "Keep"), path.display())
                        } else {
                            body
                        };
                        drop(s);
                        show_alert(
                            row.kind.label(l),
                            &body,
                            NSAlertStyle::Informational,
                            l.t("好", "OK"),
                            self.mtm(),
                        );
                        return;
                    }
                    4 if row.selectable() => {
                        let protected_name = row.name();
                        let mut paths = s.scope.ignored.clone();
                        if !paths.contains(&row.path) {
                            paths.push(row.path);
                        }
                        save_ignore(&paths);
                        drop(s);
                        v.panels.borrow_mut().invalidate(&paths);
                        self.render();
                        self.show_toast(
                            format!("{} · {protected_name}", l.t("已保护路径", "Protected")),
                            ToastTone::Success,
                        );
                        self.launch(vec![]);
                        return;
                    }
                    6 if row.kind == Kind::Copy && !s.review => {
                        let kept_name = row.name();
                        if let Some(report) = s.report.as_mut() {
                            report.keep_copy(index);
                        }
                        s.selected.remove(&index);
                        drop(s);
                        self.render();
                        self.show_toast(
                            format!("{} · {kept_name}", l.t("已锁定保留", "Keeping")),
                            ToastTone::Success,
                        );
                        return;
                    }
                    5 if row.kind == Kind::App => {
                        let choices = s
                            .report
                            .as_ref()
                            .unwrap()
                            .rows
                            .iter()
                            .enumerate()
                            .filter(|(_, r)| r.group == row.group && r.selectable())
                            .map(|(i, _)| i)
                            .collect::<Vec<_>>();
                        s.selected.extend(choices);
                        s.review = true;
                        s.review_y = 0.;
                    }
                    _ => return,
                }
            }
            _ => return,
        }
        drop(s);
        self.render()
    }
    fn inspect_snapshot(
        &self,
        mode: Mode,
        root: Option<PathBuf>,
        snapshot: Option<&history::Snapshot>,
    ) {
        let v = self.ivars();
        let l = language();
        let mut panels = v.panels.borrow_mut();
        if v.jobs.borrow().running(mode) {
            panels.switch(mode);
            drop(panels);
            self.render();
            self.show_toast(
                l.t(
                    "已返回正在扫描的目录，完成后可复查历史记录",
                    "Scan still running. Revisit this snapshot after it finishes.",
                ),
                ToastTone::Info,
            );
            return;
        }
        if root
            .as_ref()
            .is_some_and(|p| !p.is_dir() || p.canonicalize().ok().as_ref() != Some(p))
        {
            drop(panels);
            self.show_toast(
                l.t("原目录已变更，无法复查", "Original folder has changed"),
                ToastTone::Warning,
            );
            return;
        }
        let changed = panels.prepare_recheck(mode, root, snapshot);
        drop(panels);
        self.render();
        self.launch(vec![]);
        if changed {
            self.show_toast(
                l.t(
                    "保护路径已变化，本次使用当前保护规则",
                    "Protected paths changed. Using current protections.",
                ),
                ToastTone::Info,
            );
        }
    }
    fn launch(&self, rows: Vec<Row>) {
        let v = self.ivars();
        let mut s = self.state();
        let mode = s.mode;
        let scope = s.scope.clone();
        let restore = s.path().to_path_buf();
        let removing = !rows.is_empty();
        let p = Arc::new(Progress::default());
        let seq = v.seq.get() + 1;
        if !v.jobs.borrow_mut().start(
            mode,
            Job {
                seq,
                progress: p.clone(),
                removing,
            },
        ) {
            s.message = language()
                .t("请等待清理任务完成。", "Wait for cleanup to finish.")
                .into();
            drop(s);
            self.render();
            return;
        }
        v.seq.set(seq);
        s.seq = seq;
        drop(s);
        self.indicate(mode, InlineFeedbackState::Loading);
        self.progress(mode, seq);
        std::thread::spawn(move || {
            objc2::rc::autoreleasepool(|_| {
                let start = Instant::now();
                let (report, outcome) = if removing {
                    (None, Some(cleanup::apply(&rows, &scope, &p)))
                } else {
                    let mut r = scan::run(mode, &scope, &p);
                    // Keep a cancelled fast scan out of the on-disk history as well.
                    std::thread::sleep(Duration::from_millis(420).saturating_sub(start.elapsed()));
                    if !p.stop() && mode != Mode::Changes {
                        r.warning = history::record(&scope, mode, &r).is_err()
                    }
                    if !p.stop() && mode == Mode::Space {
                        r.restore_path(&restore)
                    }
                    (Some(r), None)
                };
                std::thread::sleep(Duration::from_millis(420).saturating_sub(start.elapsed()));
                later(0, move |c| {
                    let v = c.ivars();
                    if !v.jobs.borrow_mut().finish(mode, seq) {
                        return;
                    }
                    let l = language();
                    let mut panels = v.panels.borrow_mut();
                    let active = panels.current.mode == mode;
                    if removing {
                        panels.invalidate(&scope.ignored)
                    }
                    let Some(s) = panels.get_mut(mode) else {
                        return;
                    };
                    if !removing && s.scope != scope {
                        drop(panels);
                        c.indicate(mode, InlineFeedbackState::Idle);
                        if active {
                            c.render()
                        }
                        return;
                    }
                    let mut ok = !p.stop();
                    let mut problems = String::new();
                    let mut finish_toast: Option<(String, ToastTone)> = None;
                    if let Some(o) = outcome {
                        s.reset();
                        s.report = None;
                        let skipped = o.failed.len()
                            + rows.len().saturating_sub(o.moved.len() + o.failed.len());
                        s.message = format!(
                            "{} {} · {}  /  {} {}",
                            l.t("已移至废纸篓", "In Trash"),
                            o.moved.len(),
                            size(o.bytes),
                            l.t("跳过或失败", "Skipped or failed"),
                            skipped
                        );
                        finish_toast = Some((
                            format!(
                                "{} {} {} · {}",
                                l.t("已移至废纸篓", "Moved to Trash"),
                                o.moved.len(),
                                l.t("项", "items"),
                                size(o.bytes)
                            ),
                            if skipped == 0 {
                                ToastTone::Success
                            } else {
                                ToastTone::Warning
                            },
                        ));
                        ok &= o.failed.is_empty();
                        if !o.failed.is_empty() {
                            problems = o
                                .failed
                                .iter()
                                .take(6)
                                .map(|p| p.display().to_string())
                                .collect::<Vec<_>>()
                                .join("\n");
                        }
                    } else if ok {
                        // Changes refreshes on every visit. Keep the user's place and filter.
                        if mode == Mode::Changes {
                            s.message.clear();
                        } else {
                            s.reset();
                        }
                        s.report = report
                    } else {
                        s.message = l
                            .t("已取消，保留原有结果", "Cancelled. Previous results kept.")
                            .to_string();
                        finish_toast =
                            Some((l.t("已取消扫描", "Scan cancelled").into(), ToastTone::Info));
                    }
                    drop(panels);
                    if active || removing {
                        c.render()
                    }
                    if active && let Some((msg, tone)) = finish_toast {
                        c.show_toast(msg, tone);
                    }
                    if active && !problems.is_empty() && v.window.isVisible() {
                        show_alert(l.t("部分项目未移动","Some items were skipped"),&format!("{}\n\n{problems}",l.t("文件可能已改变、正在使用或没有权限。请重新扫描。最多显示六项。","Files may have changed, be in use or require access. Rescan to retry. Showing up to six.")),NSAlertStyle::Warning,l.t("好","OK"),c.mtm());
                    }
                    if ok && !active {
                        // Background scan completed in another panel: show brief green check in sidebar.
                        c.indicate(mode, InlineFeedbackState::Confirmed { seq, label: None });
                        later(1300, move |c| {
                            let v = c.ivars();
                            let panels = v.panels.borrow();
                            let panel = if panels.current.mode == mode {
                                Some(&panels.current)
                            } else {
                                panels.parked.get(&mode)
                            };
                            if panel.is_some_and(|p| p.seq == seq) {
                                c.indicate(mode, InlineFeedbackState::Idle);
                            }
                        });
                    } else {
                        c.indicate(mode, InlineFeedbackState::Idle);
                    }
                    if !v.window.isVisible()
                        && !v.window.isMiniaturized()
                        && !c.busy()
                        && !updater_ui::busy()
                    {
                        NSApplication::sharedApplication(c.mtm()).terminate(None)
                    }
                });
            })
        });
    }
    fn indicate(&self, mode: Mode, state: InlineFeedbackState) {
        if let Some(indicator) = self.ivars().indicators.borrow().get(&mode) {
            indicator.setHidden(matches!(state, InlineFeedbackState::Idle));
            indicator.apply_state(&state);
        }
    }
    fn progress(&self, mode: Mode, seq: u64) {
        let v = self.ivars();
        let jobs = v.jobs.borrow();
        let Some(job) = jobs.0.get(&mode) else { return };
        if job.seq != seq {
            return;
        }
        if v.panels.borrow().current.mode == mode {
            self.show_progress(job)
        }
        later(110, move |c| c.progress(mode, seq))
    }
    fn show_progress(&self, job: &Job) {
        let v = self.ivars();
        let p = &job.progress;
        if let Some(ctrl) = &*v.controls.borrow() {
            let l = language();
            ctrl.scan_btn.setHidden(true);
            ctrl.cancel.setHidden(false);
            unsafe { ctrl.spinner.startAnimation(None) };
            let total = p.total.load(Relaxed);
            let n = p.checked.load(Relaxed);
            let status = if p.stop() {
                l.t("正在取消…", "Cancelling…").into()
            } else if p.waiting.load(Relaxed) {
                ctrl.bar.setHidden(true);
                l.t("等待其他扫描完成…", "Waiting for a scan slot…").into()
            } else if total > 0 {
                ctrl.bar.setHidden(false);
                let percent = (100. * n as f64 / total as f64).min(100.);
                unsafe {
                    let animator: Retained<AnyObject> = msg_send![&*ctrl.bar, animator];
                    let _: () = msg_send![&*animator,setDoubleValue:percent];
                }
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
                ctrl.bar.setHidden(true);
                format!(
                    "{} {}  ·  {}",
                    l.t("已检查", "Checked"),
                    fmt_count(p.visited.load(Relaxed)),
                    l.t("正在扫描…", "Scanning…")
                )
            };
            ctrl.status.setStringValue(&ns(&status));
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
        if let Some(slot) = &*v.update_slot.borrow() {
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

#[cfg(test)]
mod tests {
    use super::*;
    fn panel_set() -> Panels {
        Panels {
            current: State::new("/example".into(), Mode::Space, vec![]),
            parked: HashMap::new(),
        }
    }
    fn job(seq: u64, removing: bool) -> Job {
        Job {
            seq,
            progress: Arc::new(Progress::default()),
            removing,
        }
    }
    #[test]
    fn background_completion_uses_its_own_panel_and_preserves_other_work() {
        let mut panels = panel_set();
        let mut jobs = Jobs::default();
        assert!(jobs.start(Mode::Space, job(1, false)));
        panels.current.map = false;
        panels.current.scope.root = "/example/dir".into();
        panels.switch(Mode::Large);
        panels.current.scroll_y = 307.5;
        panels.current.sort.select(sort::Field::Time);
        panels.current.query = "abc".into();
        panels.current.selected.insert(5);
        assert!(jobs.finish(Mode::Space, 1));
        panels.get_mut(Mode::Space).unwrap().report = Some(Report::default());
        assert_eq!(panels.current.mode, Mode::Large);
        assert!(panels.current.report.is_none());
        panels.switch(Mode::Space);
        assert!(panels.current.report.is_some());
        assert!(!panels.current.map);
        assert_eq!(panels.current.path(), Path::new("/example/dir"));
        panels.switch(Mode::Large);
        assert_eq!(panels.current.query, "abc");
        assert_eq!(panels.current.scroll_y, 307.5);
        assert_eq!(panels.current.sort.field, sort::Field::Time);
        assert!(panels.current.selected.contains(&5));
    }
    #[test]
    fn history_restores_its_threshold_and_keeps_current_protection() {
        let mut panels = panel_set();
        panels.current.scope.ignored = vec![PathBuf::from("/example/protected")];
        panels.current.scope.minimum = 99;
        panels.switch(Mode::Large);
        panels.current.report = Some(Report::default());
        panels.current.selected.insert(0);
        panels.switch(Mode::Space);
        let frame = history::Snapshot {
            root: "/example/other".into(),
            minimum: 1234,
            ignored: vec![],
        };
        assert!(panels.prepare_recheck(Mode::Large, Some(frame.root.clone()), Some(&frame)));
        assert_eq!(panels.current.scope.root, frame.root);
        assert_eq!(panels.current.scope.minimum, 1234);
        assert_eq!(
            panels.current.scope.ignored,
            vec![PathBuf::from("/example/protected")]
        );
        assert!(panels.current.report.is_none() && panels.current.selected.is_empty());
        panels.switch(Mode::Space);
        assert_eq!(panels.current.scope.minimum, 99);
    }
    #[test]
    fn review_scroll_is_independent_and_reset_clears_both_positions() {
        let mut panel = panel_set().current;
        *panel.offset() = 1550.;
        panel.review = true;
        assert_eq!(*panel.offset(), 0.);
        *panel.offset() = 245.;
        panel.review = false;
        assert_eq!(*panel.offset(), 1550.);
        panel.reset();
        assert_eq!(panel.scroll_y, 0.);
        assert_eq!(panel.review_y, 0.);
    }
    #[test]
    fn overlapping_scans_have_separate_cancellation_and_generation_guards() {
        let mut jobs = Jobs::default();
        assert!(jobs.start(Mode::Space, job(1, false)));
        assert!(!jobs.start(Mode::Space, job(2, false)));
        assert!(jobs.start(Mode::Duplicates, job(3, false)));
        jobs.0[&Mode::Space].progress.cancel();
        assert!(!jobs.0[&Mode::Duplicates].progress.stop());
        assert!(jobs.finish(Mode::Space, 1));
        assert!(jobs.start(Mode::Space, job(4, false)));
        assert!(!jobs.finish(Mode::Space, 1));
        assert!(jobs.running(Mode::Space) && jobs.running(Mode::Duplicates));
        assert!(jobs.finish(Mode::Space, 4));
        assert!(jobs.finish(Mode::Duplicates, 3));
        assert!(jobs.0.is_empty());
    }
    #[test]
    fn mutating_jobs_are_exclusive_but_not_navigation() {
        let mut panels = panel_set();
        let mut jobs = Jobs::default();
        assert!(jobs.start(Mode::Space, job(1, false)));
        assert!(!jobs.start(Mode::Smart, job(2, true)));
        assert!(jobs.finish(Mode::Space, 1));
        assert!(jobs.start(Mode::Smart, job(3, true)));
        panels.switch(Mode::Settings);
        assert_eq!(panels.current.mode, Mode::Settings);
        assert!(!jobs.start(Mode::Large, job(4, false)));
        assert!(jobs.finish(Mode::Smart, 3));
    }
    #[test]
    fn launch_options_ignore_mac_psn_and_parse_panel_and_scan() {
        let dir = std::env::temp_dir();
        let opts = parse_launch_options([
            "-psn_0_12345".into(),
            "--panel".into(),
            "duplicates".into(),
            "--path".into(),
            dir.to_string_lossy().into_owned(),
            "--scan".into(),
        ]);
        assert_eq!(opts.panel, Some(Mode::Duplicates));
        assert_eq!(opts.root.as_deref(), Some(dir.as_path()));
        assert!(opts.auto_scan);
    }
}
