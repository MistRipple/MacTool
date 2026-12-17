//! AppKit application delegate and target-action entry points.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use dispatch2::{DispatchQueue, DispatchTime};
use mistkit::memory::{ImageCache, PressureWatch};
use mistkit::ui::updater as updater_ui;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAnimatablePropertyContainer, NSAnimationContext, NSAppearance, NSAppearanceNameAqua,
    NSAppearanceNameDarkAqua, NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate,
    NSBackingStoreType, NSClipView, NSColor, NSControlTextEditingDelegate, NSEvent,
    NSEventModifierFlags, NSImage, NSMenu, NSMenuItem, NSPasteboard, NSPasteboardTypeString,
    NSScreen, NSScrollView, NSScrollerStyle, NSSearchField, NSSearchFieldDelegate, NSStatusBar,
    NSStatusItem, NSTextAlignment, NSTextField, NSTextFieldDelegate, NSVariableStatusItemLength,
    NSView, NSViewBoundsDidChangeNotification, NSVisualEffectBlendingMode, NSVisualEffectMaterial,
    NSVisualEffectState, NSVisualEffectView, NSWindow, NSWindowDelegate, NSWindowStyleMask,
    NSWindowTitleVisibility, NSWorkspace,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSNotification, NSNotificationCenter, NSObject, NSObjectProtocol, NSString, NSURL,
};

use crate::core::config::{AppConfig, home_dir};
use crate::core::i18n::{
    Lang, LanguagePref, ThemePref, current_lang, detect_system_lang, format_bytes,
    format_thousands, set_current_lang,
};
use crate::core::index::{IndexEngine, unix_now};
use crate::core::model::{HotKeySpec, ScopeFilter, SortColumn, SortOrder};
use crate::core::query::{
    DisplayRowData, HitRef, NarrowingCache, SearchOptions, TextNeedle, execute_search,
    materialize_row,
};
use crate::core::service::{IndexService, Notice, Request};
use crate::platform::actions::{
    SiftoQuickLookSource, copy_file_url, copy_path, current_phys_footprint_bytes, open_default,
    open_in_terminal, reveal_in_finder, trash_verified,
};
use crate::platform::fsevents::Changes;
use crate::platform::hotkey::HotKeyManager;
use crate::platform::volumes::open_full_disk_access_settings;
use crate::ui::inspector::{INSPECTOR_W, build_inspector_card, thumbnail_pixel_size};
use crate::ui::results::{ROW_HEIGHT, build_result_row, build_table_header, visible_row_range};
use crate::ui::settings::{SettingsLiveRefs, SettingsRenderState, build_settings_scroll};
use crate::ui::sidebar::{SIDEBAR_W, SidebarLiveRefs, SidebarRenderState, render_sidebar};
use crate::ui::widgets::*;

mod actions;
use actions::FileAction;
mod indexing;
mod layout;
mod menus;
mod results;
mod scope_counts;
mod search;
mod window;

const DEFAULT_WIN_W: f64 = 1180.0;
const DEFAULT_WIN_H: f64 = 726.0;
const MIN_WIN_W: f64 = 860.0;
const MIN_WIN_H: f64 = 560.0;
const THUMB_CACHE_BUDGET_BYTES: usize = 4 * 1024 * 1024; // 4 MiB hard cap

fn ns(s: &str) -> Retained<NSString> {
    NSString::from_str(s)
}

thread_local! {
    static ACTIVE_CONTROLLER: RefCell<Option<Retained<SiftoAppController>>> = const { RefCell::new(None) };
}

pub(crate) fn with_active_controller<R>(f: impl FnOnce(&SiftoAppController) -> R) -> Option<R> {
    ACTIVE_CONTROLLER.with(|cell| cell.borrow().as_ref().map(|c| f(c)))
}

pub(crate) fn dispatch_controller_action(action: Sel, sender: &AnyObject) {
    let ctrl = ACTIVE_CONTROLLER.with(|cell| cell.borrow().clone());
    if let Some(ctrl) = ctrl {
        unsafe {
            let _: () = msg_send![&*ctrl, performSelector: action, withObject: sender];
        }
    }
}

fn schedule_main(ms: u64, f: impl FnOnce(&SiftoAppController) + Send + 'static) {
    let delay = DispatchTime::try_from(Duration::from_millis(ms)).expect("bounded delay");
    let _ = DispatchQueue::main().after(delay, move || {
        let ctrl = ACTIVE_CONTROLLER.with(|c| c.borrow().clone());
        if let Some(c) = ctrl {
            f(&c);
        }
    });
}

// ---------------------------------------------------------------------------
// Custom Window Subclass for Responsive Native Keyboard Flow
// ---------------------------------------------------------------------------

define_class!(
    #[unsafe(super(NSWindow))]
    #[thread_kind = MainThreadOnly]
    struct SiftoWindow;

    unsafe impl NSObjectProtocol for SiftoWindow {}

    impl SiftoWindow {
        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            let key_code = event.keyCode();
            let mods = event.modifierFlags();
            let cmd = mods.contains(NSEventModifierFlags::Command);
            let opt = mods.contains(NSEventModifierFlags::Option);
            let handled = with_active_controller(|ctrl| ctrl.handle_window_key(key_code, cmd, opt))
                .unwrap_or(false);
            if !handled {
                let _: () = unsafe { msg_send![super(self), keyDown: event] };
            }
        }

        #[unsafe(method(performKeyEquivalent:))]
        fn perform_key_equivalent(&self, event: &NSEvent) -> bool {
            let key_code = event.keyCode();
            let mods = event.modifierFlags();
            let cmd = mods.contains(NSEventModifierFlags::Command);
            let opt = mods.contains(NSEventModifierFlags::Option);
            let handled = cmd
                && with_active_controller(|ctrl| ctrl.handle_window_key(key_code, cmd, opt))
                    .unwrap_or(false);
            if handled {
                true
            } else {
                unsafe { msg_send![super(self), performKeyEquivalent: event] }
            }
        }
    }
);

impl SiftoWindow {
    fn new(frame: CGRect, mtm: MainThreadMarker) -> Retained<Self> {
        let style = NSWindowStyleMask::Titled
            | NSWindowStyleMask::Closable
            | NSWindowStyleMask::Miniaturizable
            | NSWindowStyleMask::Resizable
            | NSWindowStyleMask::FullSizeContentView;
        let this = mtm.alloc::<Self>().set_ivars(());
        let win: Retained<Self> = unsafe {
            msg_send![
                super(this),
                initWithContentRect: frame,
                styleMask: style,
                backing: NSBackingStoreType::Buffered,
                defer: false
            ]
        };
        win.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        win.setTitlebarAppearsTransparent(true);
        win.setMovableByWindowBackground(true);
        win.setAcceptsMouseMovedEvents(true);
        unsafe { win.setReleasedWhenClosed(false) };
        win.setMinSize(CGSize::new(MIN_WIN_W, MIN_WIN_H));
        win.setTitle(&ns("Sifto"));
        win
    }
}

// ---------------------------------------------------------------------------
// Live Window View Hierarchy (Dropped Completely on Window Close!)
// ---------------------------------------------------------------------------

struct WindowViews {
    window: Retained<SiftoWindow>,
    sidebar_effect: Retained<NSVisualEffectView>,
    sidebar_host: Retained<MistFlippedView>,
    sidebar_live: Option<SidebarLiveRefs>,
    sidebar_divider: Retained<MistCardView>,
    content_canvas: Retained<MistCardView>,
    content_host: Retained<MistFlippedView>,
    search_field: Option<Retained<NSSearchField>>,
    stat_label: Option<Retained<NSTextField>>,
    empty: Option<Retained<MistFlippedView>>,
    empty_title: Option<&'static str>,
    inspector_content: Option<(Option<DisplayRowData>, Option<u32>)>,
    toolbar_refresh_slot: Option<Retained<SiftoToolbarRefreshSlot>>,
    settings_live: Option<SettingsLiveRefs>,
    scroll_view: Option<Retained<NSScrollView>>,
    clip_view: Option<Retained<NSClipView>>,
    doc_view: Option<Retained<SiftoResultList>>,
    inspector_host: Option<Retained<MistFlippedView>>,
    toast_host: Retained<MistFlippedView>,
    mounted_rows: HashMap<usize, Retained<SiftoResultRow>>,
}

struct SessionState {
    query: String,
    scope: ScopeFilter,
    volume_uuid: Option<String>,
    sort_col: SortColumn,
    sort_order: SortOrder,
    showing_settings: bool,
    selected_idx: Option<usize>,
    saved_scroll_y: f64,
    hits: Vec<HitRef>,
    version: Arc<IndexEngine>,
    limit: usize,
    invalid: bool,
    total_matched: usize,
    elapsed_us: u64,
    highlight_terms: Vec<TextNeedle>,
    count_context: Option<(SearchOptions, i64)>,
    toast: Option<(String, ToastTone)>,
    index_feedback: InlineFeedbackState,
    update_feedback: InlineFeedbackState,
    update_status: String,
}

impl Default for SessionState {
    fn default() -> Self {
        Self {
            query: String::new(),
            scope: ScopeFilter::All,
            volume_uuid: None,
            sort_col: SortColumn::Modified,
            sort_order: SortOrder::Desc,
            showing_settings: false,
            selected_idx: None,
            saved_scroll_y: 0.0,
            hits: Vec::new(),
            version: Arc::default(),
            limit: crate::core::query::INITIAL_RESULTS,
            invalid: false,
            total_matched: 0,
            elapsed_us: 0,
            highlight_terms: Vec::new(),
            count_context: None,
            toast: None,
            index_feedback: InlineFeedbackState::Idle,
            update_feedback: InlineFeedbackState::Idle,
            update_status: String::new(),
        }
    }
}

pub struct ControllerIvars {
    config: RefCell<AppConfig>,
    index: Arc<IndexService>,
    search_gen: Arc<AtomicU64>,
    search: RefCell<search::Queue>,
    scope_counts: RefCell<scope_counts::Queue>,
    scope_count_gen: Arc<AtomicU64>,

    window_epoch: Cell<u64>,
    menu_target: RefCell<Option<DisplayRowData>>,
    actions: RefCell<actions::ActionQueue>,
    thumb_running: Cell<bool>,
    thumb_request: RefCell<Option<ThumbnailRequest>>,
    session: RefCell<SessionState>,
    views: RefCell<Option<WindowViews>>,
    status_item: RefCell<Option<Retained<NSStatusItem>>>,
    hotkey: RefCell<Option<HotKeyManager>>,
    quick_look: Retained<SiftoQuickLookSource>,
    thumb_cache: RefCell<ImageCache<Retained<NSImage>>>,
    // The visible image has its own lifetime. In particular, an unusually large
    // decoded image may be too expensive for the bounded cache but still display.
    active_thumbnail: RefCell<Option<(ThumbnailRequest, Retained<NSImage>)>>,
    thumb_seq: Cell<u64>,
    toast_seq: Cell<u64>,
    feedback_seq: Cell<u64>,
    last_scroll_at: Cell<Option<Instant>>,
    last_live_refresh_at: Cell<Option<Instant>>,
    live_refresh_pending: Cell<bool>,
    deferred_refresh: Cell<bool>,
    _pressure_watch: RefCell<Option<PressureWatch>>,
    home_prefix: Option<String>,
}

#[derive(Clone, PartialEq, Eq)]
struct ThumbnailRequest {
    key: String,
    pixels: u32,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ControllerIvars]
    pub struct SiftoAppController;

    unsafe impl NSObjectProtocol for SiftoAppController {}

    unsafe impl NSApplicationDelegate for SiftoAppController {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn did_finish_launching(&self, _note: &NSNotification) {
            self.on_launch();
        }

        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn should_handle_reopen(&self, _app: &NSApplication, has_visible: bool) -> bool {
            if !has_visible {
                self.show_or_create_window();
            } else {
                self.focus_window_and_search();
            }
            true
        }

        #[unsafe(method(applicationWillTerminate:))]
        fn will_terminate(&self, _note: &NSNotification) {
            self.ivars().index.stop();
            *self.ivars().hotkey.borrow_mut() = None;
            self.teardown_window();
        }
    }

    unsafe impl NSWindowDelegate for SiftoAppController {
        #[unsafe(method(windowDidBecomeKey:))]
        fn window_became_key(&self, _note: &NSNotification) {
            self.sync_scope_hover();
            self.update_result_hover();
        }

        #[unsafe(method(windowDidResignKey:))]
        fn window_resigned_key(&self, _note: &NSNotification) {
            self.sync_scope_hover();
            self.update_result_hover();
        }
        #[unsafe(method(windowWillClose:))]
        fn window_will_close(&self, _note: &NSNotification) {
            // Strictly obey `engineering.md`: closing the window tears down the heavy view tree,
            // mounted rows, tracking areas and decoded thumbnail cache while retaining the menu
            // bar item, global hotkey, FSEvents watcher, and mmap index.
            self.teardown_window();
        }

        #[unsafe(method(windowDidChangeOcclusionState:))]
        fn window_occlusion_changed(&self, _note: &NSNotification) {
            // AppKit can send this synchronously inside makeKeyAndOrderFront:.
            let epoch = self.ivars().window_epoch.get();
            schedule_main(0, move |ctrl| {
                if ctrl.ivars().window_epoch.get() == epoch {
                    ctrl.resume_visible_results();
                }
            });
        }

        #[unsafe(method(windowDidResize:))]
        fn window_did_resize(&self, _note: &NSNotification) {
            self.relayout_window();
        }

        #[unsafe(method(windowDidChangeBackingProperties:))]
        fn window_backing_changed(&self, _note: &NSNotification) {
            let epoch = self.ivars().window_epoch.get();
            schedule_main(0, move |ctrl| {
                if ctrl.ivars().window_epoch.get() == epoch {
                    ctrl.refresh_inspector();
                }
            });
        }
    }

    unsafe impl NSControlTextEditingDelegate for SiftoAppController {
        #[unsafe(method(controlTextDidChange:))]
        fn control_text_did_change(&self, note: &NSNotification) {
            if let Some(obj) = note.object()
                && let Ok(sf) = obj.downcast::<NSSearchField>()
            {
                if let Some(editor) = sf.currentEditor()
                    && unsafe { msg_send![&*editor, hasMarkedText] }
                {
                    return;
                }
                let text = sf.stringValue().to_string();
                let mut sess = self.ivars().session.borrow_mut();
                if sess.query != text {
                    sess.query = text;
                    sess.saved_scroll_y = 0.0;
                    drop(sess);
                    self.dispatch_search(true);
                }
            }
        }

        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn control_do_command(
            &self,
            _control: &objc2_app_kit::NSControl,
            _text_view: &objc2_app_kit::NSTextView,
            command: Sel,
        ) -> bool {
            if command == sel!(moveDown:) {
                self.move_selection(1);
                true
            } else if command == sel!(moveUp:) {
                self.move_selection(-1);
                true
            } else if command == sel!(insertNewline:) {
                let mods = NSEvent::modifierFlags_class();
                if mods.contains(NSEventModifierFlags::Command) {
                    self.perform_file_action(FileAction::Reveal);
                } else {
                    self.perform_file_action(FileAction::Open);
                }
                true
            } else if command == sel!(cancelOperation:) {
                self.handle_escape();
                true
            } else {
                false
            }
        }
    }

    unsafe impl NSTextFieldDelegate for SiftoAppController {}
    unsafe impl NSSearchFieldDelegate for SiftoAppController {}

    impl SiftoAppController {
        #[unsafe(method(siftoSummon:))]
        fn act_summon(&self, _sender: Option<&AnyObject>) {
            self.show_or_create_window();
        }

        #[unsafe(method(siftoQuit:))]
        fn act_quit(&self, _sender: Option<&AnyObject>) {
            NSApplication::sharedApplication(self.mtm()).terminate(None);
        }

        #[unsafe(method(siftoClearFilters:))]
        fn act_clear_filters(&self, _sender: Option<&AnyObject>) {
            {
                let mut sess = self.ivars().session.borrow_mut();
                sess.query.clear();
                sess.scope = ScopeFilter::All;
                sess.volume_uuid = None;
                sess.invalid = false;
            }
            self.rebuild_content_pane();
            self.rebuild_sidebar();
            self.dispatch_search(true);
            self.focus_window_and_search();
        }
        #[unsafe(method(siftoShowSyntax:))]
        fn act_help(&self, _sender: Option<&AnyObject>) {
            let l = current_lang();
            show_alert(l.pick("搜索语法与快捷键","Search syntax and shortcuts"),l.pick(
                "bx fp ext:pdf   查找“报销发票”等 PDF\nsize:>10MB dm:7d   近 7 天的大文件\ndm:today   今天修改的文件\nin:Downloads !draft   排除草稿\nfile:   仅文件      folder:   仅文件夹\nA|B   任一关键词      /[0-9]+/   正则匹配\n\n↩ 打开    ⌘↩ 访达定位    Space 预览    ⌘I 详情",
                "bx fp ext:pdf   Match PDF names by Pinyin initials\nsize:>10MB dm:7d   Large files from the last 7 days\ndm:today   Modified today\nin:Downloads !draft   Exclude drafts\nfile:   Files only      folder:   Folders only\nA|B   Either term      /[0-9]+/   Regular expression\n\n↩ Open    ⌘↩ Reveal    Space Preview    ⌘I Details"
            ),objc2_app_kit::NSAlertStyle::Informational,l.pick("知道了","Done"),self.mtm());
        }

        #[unsafe(method(siftoSelectScope:))]
        fn act_select_scope(&self, sender: &AnyObject) {
            let tag: isize = unsafe { msg_send![sender, tag] };
            let next = ScopeFilter::from_tag(tag);
            {
                let mut sess = self.ivars().session.borrow_mut();
                sess.showing_settings = false;
                sess.scope = next;
                sess.saved_scroll_y = 0.0;
            }
            self.rebuild_content_pane();
            self.rebuild_sidebar();
            self.dispatch_search(true);
        }

        #[unsafe(method(siftoSelectVolume:))]
        fn act_select_volume(&self, sender: &AnyObject) {
            let idx: isize = unsafe { msg_send![sender, tag] };
            if idx < 0 {
                return;
            }
            let id = self
                .ivars()
                .views
                .borrow()
                .as_ref()
                .and_then(|vw| vw.sidebar_live.as_ref())
                .and_then(|live| live.volume_ids.get(idx as usize))
                .cloned();
            let Some(id) = id else {
                return;
            };
            if !self
                .ivars()
                .index
                .view()
                .volumes
                .iter()
                .any(|v| v.meta.uuid == id)
            {
                return;
            }
            {
                let mut sess = self.ivars().session.borrow_mut();
                sess.showing_settings = false;
                sess.volume_uuid = (sess.volume_uuid.as_ref() != Some(&id)).then_some(id);
                sess.saved_scroll_y = 0.0;
            }
            self.rebuild_content_pane();
            self.rebuild_sidebar();
            self.dispatch_search(true);
        }

        #[unsafe(method(siftoOpenSettings:))]
        fn act_open_settings(&self, _sender: Option<&AnyObject>) {
            self.show_or_create_window();
            {
                let mut sess = self.ivars().session.borrow_mut();
                sess.showing_settings = true;
            }
            self.rebuild_sidebar();
            self.rebuild_content_pane();
        }

        #[unsafe(method(siftoSortSegment:))]
        fn act_sort_segment(&self, sender: &AnyObject) {
            let idx: isize = unsafe { msg_send![sender, tag] };
            let target_col = match idx {
                0 => SortColumn::Relevance,
                1 => SortColumn::Size,
                _ => SortColumn::Modified,
            };
            {
                let mut sess = self.ivars().session.borrow_mut();
                if sess.sort_col == target_col {
                    sess.sort_order = sess.sort_order.toggled();
                } else {
                    sess.sort_col = target_col;
                    sess.sort_order = SortOrder::Desc;
                }
                sess.saved_scroll_y = 0.0;
            }
            self.rebuild_content_pane();
            self.dispatch_search(true);
        }

        #[unsafe(method(siftoToggleHidden:))]
        fn act_toggle_hidden(&self, _sender: Option<&AnyObject>) {
            let show = {
                let mut cfg = self.ivars().config.borrow_mut();
                cfg.show_hidden = !cfg.show_hidden;
                cfg.save();
                cfg.show_hidden
            };
            self.rebuild_content_pane();
            self.dispatch_search(true);
            let lang = current_lang();
            self.show_toast(
                if show {
                    lang.pick("已显示隐藏文件", "Showing hidden files")
                } else {
                    lang.pick("已隐藏系统与点文件", "Hiding hidden files")
                },
                ToastTone::Info,
            );
        }

        #[unsafe(method(siftoToggleInspector:))]
        fn act_toggle_inspector(&self, _sender: Option<&AnyObject>) {
            let open = {
                let mut cfg = self.ivars().config.borrow_mut();
                cfg.inspector_open = !cfg.inspector_open;
                cfg.save();
                cfg.inspector_open
            };
            if !open {
                self.discard_thumbnails();
            }
            self.rebuild_content_pane();
            self.mount_visible_rows();
            self.refresh_inspector();
        }

        #[unsafe(method(siftoRebuildIndex:))]
        fn act_rebuild_index(&self, _sender: Option<&AnyObject>) {
            self.request_index(Request::Manual);
        }

        #[unsafe(method(siftoCopyDiagnostics:))]
        fn copy_diagnostics(&self, _sender: Option<&AnyObject>) {
            let lang = current_lang();
            let (message, tone) = if copy_plain_text(&self.ivars().index.diagnostics()) {
                (lang.pick("已复制索引诊断摘要", "Index diagnostics copied"), ToastTone::Success)
            } else {
                (lang.pick("无法复制索引诊断摘要", "Unable to copy index diagnostics"), ToastTone::Warning)
            };
            self.show_toast(message, tone);
        }

        #[unsafe(method(siftoTableScrolled:))]
        fn act_table_scrolled(&self, _note: &NSNotification) {
            self.ivars().last_scroll_at.set(Some(Instant::now()));
            let y = self.ivars().views.try_borrow().ok().and_then(|v| {
                v.as_ref()
                    .and_then(|vw| vw.clip_view.as_ref().map(|c| c.bounds().origin.y))
            });
            if let Some(y) = y
                && let Ok(mut sess) = self.ivars().session.try_borrow_mut()
            {
                sess.saved_scroll_y = y;
            }
            self.mount_visible_rows();
            self.extend_if_needed();
        }

        // Resolve the sender through its mounted row, even after live reordering.
        #[unsafe(method(siftoRowQuickLook:))]
        fn act_row_quick_look(&self, sender: &AnyObject) {
            if self.select_sender(sender) {
                self.perform_file_action(FileAction::Preview);
            }
        }

        #[unsafe(method(siftoRowReveal:))]
        fn act_row_reveal(&self, sender: &AnyObject) {
            if self.select_sender(sender) {
                self.perform_file_action(FileAction::Reveal);
            }
        }

        #[unsafe(method(siftoRowTerminal:))]
        fn act_row_terminal(&self, sender: &AnyObject) {
            if self.select_sender(sender) {
                self.perform_file_action(FileAction::Terminal);
            }
        }

        // Context menu & inspector actions (operate on currently selected row)
        #[unsafe(method(siftoCtxOpen:))]
        fn act_ctx_open(&self, _sender: Option<&AnyObject>) {
            self.perform_file_action(FileAction::Open);
        }

        #[unsafe(method(siftoCtxQuickLook:))]
        fn act_ctx_ql(&self, _sender: Option<&AnyObject>) {
            self.perform_file_action(FileAction::Preview);
        }

        #[unsafe(method(siftoCtxReveal:))]
        fn act_ctx_reveal(&self, _sender: Option<&AnyObject>) {
            self.perform_file_action(FileAction::Reveal);
        }

        #[unsafe(method(siftoCtxTerminal:))]
        fn act_ctx_terminal(&self, _sender: Option<&AnyObject>) {
            self.perform_file_action(FileAction::Terminal);
        }

        #[unsafe(method(siftoCtxCopyPath:))]
        fn act_ctx_copy_path(&self, _sender: Option<&AnyObject>) {
            self.action_copy_path_selected();
        }

        #[unsafe(method(siftoCtxCopyFile:))]
        fn act_ctx_copy_file(&self, _sender: Option<&AnyObject>) {
            self.perform_file_action(FileAction::Copy);
        }

        #[unsafe(method(siftoCtxTrash:))]
        fn act_ctx_trash(&self, _sender: Option<&AnyObject>) {
            self.perform_file_action(FileAction::Trash);
        }

        // Settings actions
        #[unsafe(method(siftoSetLanguage:))]
        fn act_set_language(&self, sender: &AnyObject) {
            let idx: isize = unsafe { msg_send![sender, tag] };
            let pref = LanguagePref::from_int(idx);
            {
                let mut cfg = self.ivars().config.borrow_mut();
                cfg.language = pref;
                cfg.save();
            }
            self.apply_language_and_menus();
            self.rebuild_sidebar();
            self.rebuild_content_pane();
            self.mount_visible_rows();
        }

        #[unsafe(method(siftoSetTheme:))]
        fn act_set_theme(&self, sender: &AnyObject) {
            let idx: isize = unsafe { msg_send![sender, tag] };
            let pref = ThemePref::from_int(idx);
            {
                let mut cfg = self.ivars().config.borrow_mut();
                cfg.theme = pref;
                cfg.save();
            }
            self.apply_appearance();
            self.rebuild_sidebar();
            self.rebuild_content_pane();
            self.mount_visible_rows();
        }

        #[unsafe(method(siftoSetHotkeyPreset:))]
        fn act_set_hotkey_preset(&self, sender: &AnyObject) {
            let idx: isize = unsafe { msg_send![sender, tag] };
            let Some((_, spec)) = HotKeySpec::PRESETS.get(idx as usize) else {
                return;
            };
            let res = {
                let mut hk = self.ivars().hotkey.borrow_mut();
                match hk.as_mut() {
                    Some(mgr) => mgr.rebind(*spec),
                    None => Ok(()),
                }
            };
            let lang = current_lang();
            match res {
                Ok(()) => {
                    let mut cfg = self.ivars().config.borrow_mut();
                    cfg.hotkey = *spec;
                    cfg.save();
                    self.rebuild_status_item_menu();
                    self.rebuild_content_pane();
                    self.show_toast(
                        format!(
                            "{} {}",
                            lang.pick("全局快捷键已更新为", "Shortcut updated to"),
                            spec.display_string()
                        ),
                        ToastTone::Success,
                    );
                }
                Err(err) => {
                    self.show_toast(
                        format!(
                            "{}: {err}",
                            lang.pick("快捷键已被其他应用占用", "Shortcut conflict")
                        ),
                        ToastTone::Warning,
                    );
                }
            }
        }

        #[unsafe(method(siftoTogglePinyin:))]
        fn act_toggle_pinyin(&self, _sender: Option<&AnyObject>) {
            self.change_scope(|cfg| cfg.pinyin_enabled = !cfg.pinyin_enabled);
        }

        #[unsafe(method(siftoToggleRemovable:))]
        fn act_toggle_removable(&self, _sender: Option<&AnyObject>) {
            self.change_scope(|cfg| cfg.index_removable = !cfg.index_removable);
        }

        #[unsafe(method(siftoToggleOffline:))]
        fn act_offline(&self, _sender: Option<&AnyObject>) {
            self.change_scope(|cfg| cfg.search_offline = !cfg.search_offline);
        }
        #[unsafe(method(siftoAddExcluded:))]
        fn act_exclude(&self, _sender: Option<&AnyObject>) {
            use objc2_app_kit::{NSModalResponseOK, NSOpenPanel};
            let panel = NSOpenPanel::openPanel(self.mtm());
            let lang = current_lang();
            panel.setCanChooseFiles(false);
            panel.setCanChooseDirectories(true);
            panel.setAllowsMultipleSelection(true);
            panel.setPrompt(Some(&ns(lang.pick("排除", "Exclude"))));
            if panel.runModal() != NSModalResponseOK {
                return;
            }
            let roots = self.ivars().index.view();
            let mut excluded = self.ivars().config.borrow().excluded_paths.clone();
            let urls = panel.URLs();
            for n in 0..urls.count() {
                let Some(path) = urls.objectAtIndex(n).path() else {
                    continue;
                };
                let path = std::path::PathBuf::from(path.to_string());
                if !path.is_absolute()
                    || path.parent().is_none()
                    || roots.volumes.iter().any(|v| v.meta.mount_point == path)
                {
                    continue;
                }
                if !self
                    .ivars()
                    .config
                    .borrow()
                    .effective_exclusions()
                    .iter()
                    .any(|e| path.starts_with(e))
                {
                    excluded.push(path);
                }
            }
            excluded.sort();
            excluded.dedup();
            if excluded == self.ivars().config.borrow().excluded_paths {
                self.show_toast(
                    lang.pick(
                        "请选择未被排除的子文件夹",
                        "Choose a subfolder that is not already excluded",
                    ),
                    ToastTone::Info,
                );
                return;
            }
            self.change_scope(|cfg| cfg.excluded_paths = excluded);
        }
        #[unsafe(method(siftoIncludeFolder:))]
        fn act_include(&self, sender: &AnyObject) {
            let tag: isize = unsafe { msg_send![sender, tag] };
            let path = self
                .ivars()
                .views
                .borrow()
                .as_ref()
                .and_then(|v| v.settings_live.as_ref())
                .and_then(|live| live.exclusions.get(tag as usize))
                .cloned();
            if let Some(path) = path {
                self.change_scope(|cfg| cfg.excluded_paths.retain(|p| *p != path));
            }
        }
        #[unsafe(method(siftoForgetVolume:))]
        fn act_forget(&self, sender: &AnyObject) {
            let tag: isize = unsafe { msg_send![sender, tag] };
            let selected = self
                .ivars()
                .views
                .borrow()
                .as_ref()
                .and_then(|v| v.settings_live.as_ref())
                .and_then(|live| live.offline.get(tag as usize))
                .cloned();
            let Some(vol) = selected else {
                return;
            };
            let lang = current_lang();
            if confirm_alert(
                lang.pick("移除离线索引？", "Remove offline index?"),
                &format!(
                    "{} · {}\n{}",
                    vol.name,
                    vol.uuid,
                    lang.pick(
                        "只移除本机的搜索记录，磁盘中的文件不受影响。",
                        "Only the local search index will be removed. Files on the drive stay intact."
                    )
                ),
                lang.pick("移除", "Remove"),
                lang.pick("取消", "Cancel"),
                objc2_app_kit::NSAlertStyle::Warning,
                self.mtm(),
            ) {
                self.ivars().index.forget(vol.uuid);
            }
        }

        #[unsafe(method(siftoOpenFdaSettings:))]
        fn act_open_fda(&self, _sender: Option<&AnyObject>) {
            open_full_disk_access_settings();
            self.show_toast(
                current_lang().pick(
                    "已打开系统设置，授权后点“重建索引”即可生效",
                    "Opened System Settings — rebuild index after granting access",
                ),
                ToastTone::Info,
            );
        }

        #[unsafe(method(siftoCheckUpdates:))]
        fn act_check_updates(&self, _sender: Option<&AnyObject>) {
            updater_ui::start_update_check(true);
        }

        #[unsafe(method(siftoToggleAutoUpdate:))]
        fn act_toggle_auto_update(&self, _sender: Option<&AnyObject>) {
            let next = !mistkit::preferences::load_auto_check_pref();
            updater_ui::save_auto_check_pref(next);
            self.rebuild_content_pane();
            let lang = current_lang();
            self.show_toast(
                if next {
                    lang.pick("已开启每日自动检查更新", "Daily update checks enabled")
                } else {
                    lang.pick("已关闭每日自动检查更新", "Daily update checks disabled")
                },
                ToastTone::Info,
            );
        }
    }
);

impl SiftoAppController {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let cfg = AppConfig::load();
        let resolved_lang = cfg.language.resolve(detect_system_lang());
        set_current_lang(resolved_lang);

        let home_prefix = home_dir().map(|p| p.to_string_lossy().into_owned());
        let this = mtm.alloc::<Self>().set_ivars(ControllerIvars {
            config: RefCell::new(cfg),
            index: Arc::default(),
            search_gen: Arc::default(),
            search: RefCell::default(),
            scope_counts: RefCell::default(),
            scope_count_gen: Arc::default(),

            window_epoch: Cell::new(0),
            menu_target: RefCell::default(),
            actions: RefCell::default(),
            thumb_running: Cell::new(false),
            thumb_request: RefCell::default(),
            session: RefCell::new(SessionState::default()),
            views: RefCell::new(None),
            status_item: RefCell::new(None),
            hotkey: RefCell::new(None),
            quick_look: SiftoQuickLookSource::new(mtm),
            thumb_cache: RefCell::new(ImageCache::new(THUMB_CACHE_BUDGET_BYTES)),
            active_thumbnail: RefCell::new(None),
            thumb_seq: Cell::new(0),
            toast_seq: Cell::new(0),
            feedback_seq: Cell::new(0),
            last_scroll_at: Cell::new(None),
            last_live_refresh_at: Cell::new(None),
            live_refresh_pending: Cell::new(false),
            deferred_refresh: Cell::new(false),
            _pressure_watch: RefCell::new(None),
            home_prefix,
        });
        unsafe { msg_send![super(this), init] }
    }

    fn on_launch(&self) {
        let mtm = self.mtm();
        self.apply_appearance();
        self.apply_language_and_menus();
        self.setup_status_item();
        self.setup_global_hotkey();

        // Install macOS system memory pressure responder (`engineering.md`).
        let watch = PressureWatch::new(mtm, || {
            with_active_controller(|ctrl| ctrl.handle_memory_pressure());
        });
        *self.ivars()._pressure_watch.borrow_mut() = Some(watch);

        // Open main window immediately so cold launch feels instant.
        self.show_or_create_window();

        // Load saved mmap snapshots & start live FSEvents + initial scan off the main thread.
        self.bootstrap_index_async();

        // Schedule opt-in daily update check (default OFF per `engineering.md`).
        updater_ui::maybe_schedule_daily_auto_check();
    }

    fn handle_memory_pressure(&self) {
        self.discard_thumbnails();
        clear_symbol_cache();
        self.ivars().search.borrow_mut().cache.clear();

        self.ivars().index.release_pages();
    }

    // -----------------------------------------------------------------------
    // Floating MistRipple Toast
    // -----------------------------------------------------------------------

    fn render_toast(&self) {
        let host = {
            let guard = self.ivars().views.borrow();
            let Some(ref vw) = *guard else {
                return;
            };
            vw.toast_host.clone()
        };
        let subs: Vec<Retained<NSView>> = host.subviews().to_vec();
        for s in subs {
            s.removeFromSuperview();
        }
        let Some((msg, tone)) = self.ivars().session.borrow().toast.clone() else {
            host.setHidden(true);
            return;
        };
        let pane_w = host.bounds().size.width;
        let pill = make_floating_toast(&msg, tone, pane_w, 4.0, self.mtm());
        pill.setAlphaValue(0.0);
        host.addSubview(&pill);
        host.setHidden(false);
        NSAnimationContext::beginGrouping();
        let ctx = NSAnimationContext::currentContext();
        ctx.setDuration(0.16);
        ctx.setAllowsImplicitAnimation(true);
        pill.animator().setAlphaValue(1.0);
        NSAnimationContext::endGrouping();
    }

    fn show_toast(&self, msg: impl Into<String>, tone: ToastTone) {
        let seq = self.ivars().toast_seq.get().wrapping_add(1);
        self.ivars().toast_seq.set(seq);
        self.ivars().session.borrow_mut().toast = Some((msg.into(), tone));
        self.render_toast();
        schedule_main(2400, move |ctrl| {
            if ctrl.ivars().toast_seq.get() == seq {
                ctrl.ivars().session.borrow_mut().toast = None;
                ctrl.render_toast();
            }
        });
    }
}

fn open_external_url(url: &str) -> bool {
    let Some(u) = NSURL::URLWithString(&ns(url)) else {
        return false;
    };
    NSWorkspace::sharedWorkspace().openURL(&u)
}

fn copy_plain_text(text: &str) -> bool {
    let pb = NSPasteboard::generalPasteboard();
    pb.clearContents();
    pb.setString_forType(&ns(text), unsafe { NSPasteboardTypeString })
}

fn activate_sifto_app(mtm: MainThreadMarker) {
    let app = NSApplication::sharedApplication(mtm);
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
    with_active_controller(|ctrl| ctrl.show_or_create_window());
}

fn handle_updater_feedback(fb: updater_ui::Feedback) {
    with_active_controller(|ctrl| {
        let lang = current_lang();
        match fb {
            updater_ui::Feedback::Checking => {
                let text = lang
                    .pick("正在检查更新…", "Checking for updates…")
                    .to_string();
                ctrl.set_update_feedback(InlineFeedbackState::Loading, text);
            }
            updater_ui::Feedback::Idle => {
                ctrl.set_update_feedback(InlineFeedbackState::Idle, String::new());
            }
            updater_ui::Feedback::Confirmed(msg) => {
                let text = msg.to_string();
                let seq = ctrl.ivars().feedback_seq.get().wrapping_add(1);
                ctrl.ivars().feedback_seq.set(seq);
                ctrl.set_update_feedback(
                    InlineFeedbackState::Confirmed {
                        seq,
                        label: Some(lang.pick("✓ 已检查", "✓ Checked").to_string()),
                    },
                    text.clone(),
                );
                ctrl.show_toast(text, ToastTone::Info);
                schedule_main(2200, move |c| {
                    let matches_seq = matches!(
                        c.ivars().session.borrow().update_feedback,
                        InlineFeedbackState::Confirmed { seq: cur, .. } if cur == seq
                    );
                    if matches_seq {
                        let status = c.ivars().session.borrow().update_status.clone();
                        c.set_update_feedback(InlineFeedbackState::Idle, status);
                    }
                });
            }
        }
    });
}

pub fn run() {
    use crate::core::updater as product;

    updater_ui::configure(updater_ui::Configuration {
        name: "Sifto",
        slug: env!("CARGO_PKG_NAME"),
        version: env!("CARGO_PKG_VERSION"),
        key: product::UPDATE_PUBLIC_KEY_HEX,
        channel: &product::CHANNEL,
        latest: product::LATEST_MANIFEST_URL,
        releases: product::RELEASES_PAGE_URL,
        brew: product::HOMEBREW_UPGRADE_CMD,
        activate: activate_sifto_app,
        open: open_external_url,
        copy: copy_plain_text,
        format_size: |n| format_bytes(n.max(0) as u64),
        feedback: Some(handle_updater_feedback),
    });

    let mtm = MainThreadMarker::new().expect("Sifto UI must run on main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);

    let controller = SiftoAppController::new(mtm);
    ACTIVE_CONTROLLER.with(|cell| {
        *cell.borrow_mut() = Some(controller.clone());
    });

    let delegate = ProtocolObject::from_ref(&*controller);
    app.setDelegate(Some(delegate));
    app.run();
}

/// Preserves the user's selected item by `(volume_idx, node_id)` identity on background live
/// refreshes (`reset_scroll == false`) instead of hijacking selection back to row 0.
fn resolve_next_selection(
    new_hits: &[HitRef],
    prev_hit: Option<HitRef>,
    reset_scroll: bool,
) -> Option<usize> {
    if new_hits.is_empty() {
        return None;
    }
    if reset_scroll {
        return Some(0);
    }
    if let Some(prev) = prev_hit
        && let Some(pos) = new_hits.iter().position(|h| {
            h.revision == prev.revision
                && h.volume_idx == prev.volume_idx
                && h.node_id == prev.node_id
        })
    {
        return Some(pos);
    }
    None
}

/// Keeps the user's scroll position untouched on background refreshes, clamping only if the list
/// shrank below the previous offset.
fn compute_scroll_after_refresh(
    current_y: f64,
    doc_h: f64,
    viewport_h: f64,
    reset_scroll: bool,
) -> f64 {
    if reset_scroll {
        0.0
    } else {
        let max_y = (doc_h - viewport_h).max(0.0);
        current_y.clamp(0.0, max_y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_diagnostics_menu_action_is_registered() {
        use objc2::ClassType;
        assert!(
            SiftoAppController::class()
                .instance_method(sel!(siftoCopyDiagnostics:))
                .is_some()
        );
    }

    #[test]
    fn background_refresh_preserves_scroll_and_selected_identity() {
        let hits = vec![
            HitRef {
                revision: 1,
                volume_idx: 0,
                score: 100,
                node_id: 10,
            },
            HitRef {
                revision: 1,
                volume_idx: 0,
                score: 100,
                node_id: 20,
            },
            HitRef {
                revision: 1,
                volume_idx: 0,
                score: 100,
                node_id: 30,
            },
        ];
        // Background refresh (`reset_scroll = false`) preserves scroll offset and item identity.
        assert_eq!(
            compute_scroll_after_refresh(4800.0, 24_000.0, 600.0, false),
            4800.0
        );
        assert_eq!(resolve_next_selection(&hits, Some(hits[2]), false), Some(2));
        assert_eq!(
            resolve_next_selection(&hits[..2], Some(hits[2]), false),
            None
        );
        assert_eq!(
            resolve_next_selection(
                &hits,
                Some(HitRef {
                    revision: 2,
                    ..hits[0]
                }),
                false
            ),
            None
        );

        // User-initiated query change (`reset_scroll = true`) resets to top and row 0.
        assert_eq!(
            compute_scroll_after_refresh(4800.0, 24_000.0, 600.0, true),
            0.0
        );
        assert_eq!(resolve_next_selection(&hits, Some(hits[2]), true), Some(0));
    }
}
