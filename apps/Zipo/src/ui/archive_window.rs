mod browser;
mod welcome;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSApplication, NSBackingStoreType, NSButton, NSButtonType, NSColor, NSControlStateValueOff,
    NSControlStateValueOn, NSEvent, NSEventModifierFlags, NSFont, NSImageScaling, NSImageView,
    NSOpenPanel, NSScrollView, NSSearchField, NSTextAlignment, NSTextField, NSView,
    NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView,
    NSWindow, NSWindowDelegate, NSWindowStyleMask, NSWindowTitleVisibility,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSNotification, NSObject, NSObjectProtocol, NSString};

use zipo::core::archive::{extract_single_for_preview, list_archive};
use zipo::core::formats::{ArchiveFormat, format_bytes, format_ratio, format_unix_timestamp};
use zipo::core::i18n::{Lang, current_lang};
use zipo::core::model::{ArchiveEntry, ArchiveError, ArchiveListing, ExtractMode};

use crate::ui::app_delegate::{
    handle_dropped_paths, notify_window_closed, open_archive_panel, open_new_compress_panel,
    open_settings_window, with_settings_ctrl,
};
use crate::ui::settings_window::SettingsTab;
use crate::ui::sheets::{PasswordDialog, run_extract_with_progress};
use crate::ui::updater_ui::current_bundle_info;
use crate::ui::widgets::{
    InlineFeedbackSlot, SurfaceStyle, ZipoCardView, ZipoDropView, ZipoFlippedView,
    is_dark_appearance, make_icon_button, make_label, make_push_button, make_toolbar_button,
    sf_symbol, show_alert,
};
use crate::ui::{
    ExtensionStatus, open_with_default_app, preview_cache_root, query_extension_status,
};

#[derive(Clone, Debug)]
struct DisplayRow {
    /// Full normalized path inside archive (for folder, folder path without trailing slash).
    full_path: String,
    name: String,
    is_dir: bool,
    size: u64,
    modified_unix: Option<i64>,
    encrypted: bool,
    method: String,
}

// ---------------------------------------------------------------------------
// Interactive Archive List Row (`ArchiveRowView`)
// Single-click selects (with Cmd/Shift multi-select); double-click opens/previews.
// ---------------------------------------------------------------------------

pub struct ArchiveRowIvars {
    window_addr: usize,
    row_index: usize,
    odd: bool,
    selected: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ArchiveRowIvars]
    pub struct ArchiveRowView;

    unsafe impl NSObjectProtocol for ArchiveRowView {}

    impl ArchiveRowView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(wantsUpdateLayer))]
        fn wants_update_layer(&self) -> bool {
            true
        }

        #[unsafe(method(updateLayer))]
        fn update_layer(&self) {
            self.apply_row_style();
        }

        #[unsafe(method(viewDidMoveToWindow))]
        fn did_move_to_window(&self) {
            self.apply_row_style();
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn did_change_effective_appearance(&self) {
            self.setNeedsDisplay(true);
            self.apply_row_style();
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let clicks = event.clickCount();
            let mods = event.modifierFlags();
            let win_addr = self.ivars().window_addr;
            let row_idx = self.ivars().row_index;
            crate::ui::app_delegate::with_window_by_addr(win_addr, |w| {
                w.handle_row_mouse_down(row_idx, clicks, mods);
            });
        }
    }
);

impl ArchiveRowView {
    pub fn new(
        frame: CGRect,
        window_addr: usize,
        row_index: usize,
        odd: bool,
        selected: bool,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(ArchiveRowIvars {
            window_addr,
            row_index,
            odd,
            selected: Cell::new(selected),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);
        view.apply_row_style();
        view
    }

    pub fn set_selected(&self, selected: bool) {
        if self.ivars().selected.get() != selected {
            self.ivars().selected.set(selected);
            self.setNeedsDisplay(true);
            self.apply_row_style();
        }
    }

    fn apply_row_style(&self) {
        let Some(layer) = self.layer() else {
            return;
        };
        let dark = is_dark_appearance(self);
        layer.setCornerRadius(6.0);
        if self.ivars().selected.get() {
            layer.setBorderWidth(0.5);
            let bg = NSColor::controlAccentColor().colorWithAlphaComponent(if dark {
                0.28
            } else {
                0.15
            });
            let border = NSColor::controlAccentColor().colorWithAlphaComponent(0.35);
            layer.setBackgroundColor(Some(&bg.CGColor()));
            layer.setBorderColor(Some(&border.CGColor()));
        } else {
            layer.setBorderWidth(0.0);
            let bg = if self.ivars().odd {
                if dark {
                    NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.025)
                } else {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.0, 0.0, 0.024)
                }
            } else {
                NSColor::clearColor()
            };
            layer.setBackgroundColor(Some(&bg.CGColor()));
        }
    }
}

pub struct ArchiveWindowIvars {
    window: Retained<NSWindow>,
    listing: RefCell<Option<std::rc::Rc<ArchiveListing>>>,
    loading: RefCell<Option<PathBuf>>,
    work: RefCell<Arc<AtomicBool>>,
    password: RefCell<Option<String>>,
    current_dir: RefCell<String>,
    search_query: RefCell<String>,
    selected_paths: RefCell<HashSet<String>>,
    anchor_row: Cell<Option<usize>>,
    rows: RefCell<Vec<DisplayRow>>,
    viewport: RefCell<Option<Retained<objc2_app_kit::NSClipView>>>,
    row_controls: RefCell<BTreeMap<usize, table::RowControl>>,
    select_all_chk: RefCell<Option<Retained<NSButton>>>,
    extract_sel_btn: RefCell<Option<Retained<NSButton>>>,
    search_field: RefCell<Option<Retained<NSSearchField>>>,
    status_slot: RefCell<Option<InlineFeedbackSlot>>,
    status_label: RefCell<Option<Retained<NSTextField>>>,
    ext_enabled: Cell<Option<bool>>,
    is_closed: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ArchiveWindowIvars]
    pub struct ZipoWindowController;

    unsafe impl NSObjectProtocol for ZipoWindowController {}

    unsafe impl NSWindowDelegate for ZipoWindowController {
        #[unsafe(method(windowWillClose:))]
        fn window_will_close(&self, _notification: &NSNotification) {
            self.detach_table();
            self.ivars().is_closed.set(true);
            self.ivars().work.borrow().store(true,Ordering::Release);
            let addr = (&*self.ivars().window as *const NSWindow) as usize;
            notify_window_closed(addr);
        }

        #[unsafe(method(windowDidResize:))]
        fn window_did_resize(&self, _notification: &NSNotification) {
            if !self.ivars().is_closed.get()
                && let Some(mtm) = MainThreadMarker::new()
            {
                self.rebuild_ui(mtm);
            }
        }
    }

    impl ZipoWindowController {
        #[unsafe(method(zipoTableScrolled:))]
        fn on_table_scroll(&self,_:&NSNotification){self.mount_rows()}

        #[unsafe(method(zipoOpenArchiveBtn:))]
        fn act_open_archive(&self, _sender: Option<&AnyObject>) {
            if let Some(mtm) = MainThreadMarker::new() {
                open_archive_panel(mtm);
            }
        }

        #[unsafe(method(zipoNewCompressBtn:))]
        fn act_new_compress(&self, _sender: Option<&AnyObject>) {
            if let Some(mtm) = MainThreadMarker::new() {
                open_new_compress_panel(mtm);
            }
        }

        #[unsafe(method(zipoOpenSettingsBtn:))]
        fn act_open_settings(&self, _sender: Option<&AnyObject>) {
            if let Some(mtm) = MainThreadMarker::new() {
                open_settings_window(mtm);
            }
        }

        #[unsafe(method(zipoOpenFinderTabBtn:))]
        fn act_open_finder_tab(&self, _sender: Option<&AnyObject>) {
            if let Some(mtm) = MainThreadMarker::new() {
                open_settings_window(mtm);
                with_settings_ctrl(|c| c.switch_tab(SettingsTab::Finder, mtm));
            }
        }

        #[unsafe(method(zipoSmartExtract:))]
        fn act_smart_extract(&self, _sender: Option<&AnyObject>) {
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            let Some(listing) = self.ivars().listing.borrow().clone() else {
                return;
            };
            let dest = listing
                .archive_path
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .to_path_buf();
            let pw = self.ivars().password.borrow().clone();
            run_extract_with_progress(
                listing.archive_path.clone(),
                dest,
                ExtractMode::Smart,
                pw,
                None,
                mtm,
            );
        }

        #[unsafe(method(zipoExtractToFolder:))]
        fn act_extract_to(&self, _sender: Option<&AnyObject>) {
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            let Some(listing) = self.ivars().listing.borrow().clone() else {
                return;
            };
            let Some(dest) = pick_destination_folder(mtm) else {
                return;
            };
            let pw = self.ivars().password.borrow().clone();
            run_extract_with_progress(
                listing.archive_path.clone(),
                dest,
                ExtractMode::Smart,
                pw,
                None,
                mtm,
            );
        }

        #[unsafe(method(zipoExtractSelected:))]
        fn act_extract_selected(&self, _sender: Option<&AnyObject>) {
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            let lang = current_lang();
            let Some(listing) = self.ivars().listing.borrow().clone() else {
                return;
            };
            let selected: Vec<String> = self
                .ivars()
                .selected_paths
                .borrow()
                .iter()
                .cloned()
                .collect();
            if selected.is_empty() {
                show_alert(
                    Some(&self.ivars().window),
                    lang.pick("请先勾选要提取的文件", "No Items Selected"),
                    lang.pick(
                        "请在文件列表中勾选至少一个文件或文件夹，再点击「提取选中」。",
                        "Check at least one file or folder in the list before extracting selected items.",
                    ),
                    false,
                    mtm,
                );
                return;
            }
            let Some(dest) = pick_destination_folder(mtm) else {
                return;
            };
            let pw = self.ivars().password.borrow().clone();
            run_extract_with_progress(
                listing.archive_path.clone(),
                dest,
                ExtractMode::Direct,
                pw,
                Some(selected),
                mtm,
            );
        }

        #[unsafe(method(zipoNavigateUp:))]
        fn act_navigate_up(&self, _sender: Option<&AnyObject>) {
            let cur = self.ivars().current_dir.borrow().clone();
            if cur.is_empty() {
                return;
            }
            let parent = match cur.rsplit_once('/') {
                Some((p, _)) => p.to_string(),
                None => String::new(),
            };
            *self.ivars().current_dir.borrow_mut() = parent;
            if let Some(mtm) = MainThreadMarker::new() {
                self.rebuild_ui(mtm);
            }
        }

        #[unsafe(method(zipoSearchChanged:))]
        fn act_search_changed(&self, _sender: Option<&AnyObject>) {
            let q = self
                .ivars()
                .search_field
                .borrow()
                .as_ref()
                .map(|sf| sf.stringValue().to_string())
                .unwrap_or_default();
            *self.ivars().search_query.borrow_mut() = q;
            if let Some(mtm) = MainThreadMarker::new() {
                self.rebuild_ui(mtm);
            }
        }

        #[unsafe(method(zipoToggleRowCheck:))]
        fn act_toggle_row_check(&self, sender: Option<&AnyObject>) {
            let Some(obj) = sender else {
                return;
            };
            let btn: &NSButton = unsafe { &*(obj as *const AnyObject as *const NSButton) };
            let idx = btn.tag() as usize;
            let row_path = self.ivars().rows.borrow().get(idx).map(|r| r.full_path.clone());
            if let Some(path) = row_path {
                {
                    let mut set = self.ivars().selected_paths.borrow_mut();
                    if btn.state() == NSControlStateValueOn {
                        set.insert(path);
                    } else {
                        set.remove(&path);
                    }
                }
                self.ivars().anchor_row.set(Some(idx));
                self.sync_selection_visuals();
            }
        }

        #[unsafe(method(zipoToggleSelectAll:))]
        fn act_toggle_select_all(&self, sender: Option<&AnyObject>) {
            let Some(obj) = sender else {
                return;
            };
            let btn: &NSButton = unsafe { &*(obj as *const AnyObject as *const NSButton) };
            let select_all = btn.state() == NSControlStateValueOn;
            {
                let rows = self.ivars().rows.borrow();
                let mut set = self.ivars().selected_paths.borrow_mut();
                if select_all {
                    for r in rows.iter() {
                        set.insert(r.full_path.clone());
                    }
                } else {
                    for r in rows.iter() {
                        set.remove(&r.full_path);
                    }
                }
            }
            self.sync_selection_visuals();
        }
    }
);

impl ZipoWindowController {
    pub fn new_welcome(mtm: MainThreadMarker) -> Retained<Self> {
        let ctrl = Self::create_empty(mtm);
        ctrl.rebuild_ui(mtm);
        ctrl.show();
        ctrl
    }

    pub fn new_for_archive(path: PathBuf, mtm: MainThreadMarker) -> Retained<Self> {
        let ctrl = Self::create_empty(mtm);
        ctrl.load_archive(path, None, mtm);
        ctrl.show();
        ctrl
    }

    fn create_empty(mtm: MainThreadMarker) -> Retained<Self> {
        let rect = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(740.0, 500.0));
        let style = NSWindowStyleMask::Titled
            | NSWindowStyleMask::Closable
            | NSWindowStyleMask::Miniaturizable
            | NSWindowStyleMask::Resizable
            | NSWindowStyleMask::FullSizeContentView;
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                rect,
                style,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        window.setMinSize(CGSize::new(660.0, 440.0));
        window.setTitle(&NSString::from_str("Zipo"));
        window.setTitlebarAppearsTransparent(true);
        window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        window.setMovableByWindowBackground(true);
        unsafe { window.setReleasedWhenClosed(false) };
        window.center();

        let this = mtm.alloc::<Self>().set_ivars(ArchiveWindowIvars {
            window: window.clone(),
            listing: RefCell::new(None),
            loading: RefCell::new(None),
            work: RefCell::new(Arc::default()),
            password: RefCell::new(None),
            current_dir: RefCell::new(String::new()),
            search_query: RefCell::new(String::new()),
            selected_paths: RefCell::new(HashSet::new()),
            anchor_row: Cell::new(None),
            rows: RefCell::new(Vec::new()),
            viewport: RefCell::new(None),
            row_controls: RefCell::default(),
            select_all_chk: RefCell::new(None),
            extract_sel_btn: RefCell::new(None),
            search_field: RefCell::new(None),
            status_slot: RefCell::new(None),
            status_label: RefCell::new(None),
            ext_enabled: Cell::new(None),
            is_closed: Cell::new(false),
        });
        let ctrl: Retained<Self> = unsafe { msg_send![super(this), init] };
        let delegate_proto: &objc2::runtime::ProtocolObject<dyn NSWindowDelegate> =
            objc2::runtime::ProtocolObject::from_ref(&*ctrl);
        window.setDelegate(Some(delegate_proto));
        let win_addr = ctrl.window_addr();
        std::thread::spawn(move || {
            let enabled = query_extension_status() == ExtensionStatus::Enabled;
            DispatchQueue::main().exec_async(move || {
                let Some(mtm2) = MainThreadMarker::new() else {
                    return;
                };
                crate::ui::app_delegate::with_window_by_addr(win_addr, |w| {
                    w.ivars().ext_enabled.set(Some(enabled));
                    if w.is_welcome_empty() && !w.ivars().is_closed.get() {
                        w.rebuild_ui(mtm2);
                    }
                });
            });
        });
        ctrl
    }

    pub fn window_addr(&self) -> usize {
        (&*self.ivars().window as *const NSWindow) as usize
    }

    pub fn archive_path(&self) -> Option<PathBuf> {
        self.ivars()
            .listing
            .borrow()
            .as_ref()
            .map(|l| l.archive_path.clone())
            .or_else(|| self.ivars().loading.borrow().as_ref().cloned())
    }

    pub fn is_welcome_empty(&self) -> bool {
        self.archive_path().is_none()
    }

    pub fn show(&self) {
        self.ivars().window.makeKeyAndOrderFront(None);
    }

    pub fn cascade_by(&self, offset_index: usize) {
        if offset_index == 0 {
            return;
        }
        let slot = (offset_index % 6) as f64;
        let mut frame = self.ivars().window.frame();
        frame.origin.x += slot * 28.0;
        frame.origin.y -= slot * 28.0;
        self.ivars().window.setFrameOrigin(frame.origin);
    }

    pub fn refresh_for_language(&self, mtm: MainThreadMarker) {
        if !self.ivars().is_closed.get() {
            self.rebuild_ui(mtm);
        }
    }

    pub fn handle_row_mouse_down(
        &self,
        idx: usize,
        click_count: isize,
        mods: NSEventModifierFlags,
    ) {
        let Some(row) = self.ivars().rows.borrow().get(idx).cloned() else {
            return;
        };

        if click_count >= 2 {
            // Ensure double-clicked row is selected visually, then open folder or preview file
            {
                let mut set = self.ivars().selected_paths.borrow_mut();
                if !set.contains(&row.full_path) {
                    set.clear();
                    set.insert(row.full_path.clone());
                }
            }
            self.ivars().anchor_row.set(Some(idx));
            self.sync_selection_visuals();

            if row.is_dir {
                *self.ivars().current_dir.borrow_mut() = row.full_path;
                *self.ivars().search_query.borrow_mut() = String::new();
                self.ivars().selected_paths.borrow_mut().clear();
                self.ivars().anchor_row.set(None);
                if let Some(mtm) = MainThreadMarker::new() {
                    self.rebuild_ui(mtm);
                }
            } else {
                self.preview_entry(&row.full_path);
            }
            return;
        }

        // Single click: Finder-native selection (plain single-select, Cmd toggle, Shift range)
        let shift = mods.contains(NSEventModifierFlags::Shift);
        let cmd = mods.contains(NSEventModifierFlags::Command);
        {
            let rows = self.ivars().rows.borrow();
            let mut set = self.ivars().selected_paths.borrow_mut();
            if shift && let Some(anchor) = self.ivars().anchor_row.get() {
                if !cmd {
                    set.clear();
                }
                let lo = anchor.min(idx);
                let hi = anchor.max(idx).min(rows.len().saturating_sub(1));
                for r in &rows[lo..=hi] {
                    set.insert(r.full_path.clone());
                }
            } else if cmd {
                if !set.insert(row.full_path.clone()) {
                    set.remove(&row.full_path);
                }
                self.ivars().anchor_row.set(Some(idx));
            } else {
                set.clear();
                set.insert(row.full_path.clone());
                self.ivars().anchor_row.set(Some(idx));
            }
        }
        self.sync_selection_visuals();
    }

    fn sync_selection_visuals(&self) {
        let rows = self.ivars().rows.borrow();
        let selected = self.ivars().selected_paths.borrow();
        let controls = self.ivars().row_controls.borrow();

        for (&i, (row_view, chk)) in controls.iter() {
            let is_sel = rows.get(i).is_some_and(|r| selected.contains(&r.full_path));
            row_view.set_selected(is_sel);
            chk.setState(if is_sel {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
        }

        if let Some(ref all_chk) = *self.ivars().select_all_chk.borrow() {
            let all_selected = !rows.is_empty()
                && selected.len() >= rows.len()
                && rows.iter().all(|r| selected.contains(&r.full_path));
            all_chk.setState(if all_selected {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
        }

        if let Some(ref btn) = *self.ivars().extract_sel_btn.borrow() {
            let lang = current_lang();
            let count = selected.len();
            let label = if count > 0 {
                format!("{} ({count})", lang.pick("提取选中", "Extract"))
            } else {
                lang.pick("提取选中", "Extract Selected").to_string()
            };
            btn.setTitle(&NSString::from_str(&label));
            btn.setEnabled(count > 0);
        }
    }

    pub fn load_archive(&self, path: PathBuf, password: Option<String>, mtm: MainThreadMarker) {
        let cancel = Arc::new(AtomicBool::new(false));
        let addr = self.window_addr();
        self.ivars()
            .work
            .replace(cancel.clone())
            .store(true, Ordering::Release);
        self.ivars().loading.replace(Some(path.clone()));
        self.ivars().listing.replace(None);
        self.rebuild_ui(mtm);
        let lang = current_lang();
        self.ivars().window.setTitle(&NSString::from_str(
            lang.pick("正在读取归档…", "Reading archive…"),
        ));
        std::thread::spawn(move || {
            let result = list_archive(&path, password.as_deref(), &cancel);
            DispatchQueue::main().exec_async(move || {
                let Some(mtm) = MainThreadMarker::new() else {
                    return;
                };
                crate::ui::app_delegate::with_window_by_addr(addr, |w| {
                    if !cancel.load(Ordering::Acquire)
                        && Arc::ptr_eq(&w.ivars().work.borrow(), &cancel)
                    {
                        w.ivars().loading.replace(None);
                        w.finish_loading(path, password, result, mtm);
                    }
                });
            });
        });
    }

    fn finish_loading(
        &self,
        path: PathBuf,
        password: Option<String>,
        result: Result<ArchiveListing, ArchiveError>,
        mtm: MainThreadMarker,
    ) {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let lang = current_lang();
        self.ivars()
            .window
            .setTitle(&NSString::from_str(&format!("Zipo — {name}")));
        match result {
            Ok(listing) => {
                *self.ivars().listing.borrow_mut() = Some(std::rc::Rc::new(listing));
                *self.ivars().password.borrow_mut() = password;
                *self.ivars().current_dir.borrow_mut() = String::new();
                *self.ivars().search_query.borrow_mut() = String::new();
                self.ivars().selected_paths.borrow_mut().clear();
                self.rebuild_ui(mtm);
            }
            Err(ArchiveError::PasswordRequired) => {
                let win_addr = self.window_addr();
                PasswordDialog::show(&name, None, mtm, move |pw| {
                    crate::ui::app_delegate::reload_window_archive_with_password(
                        win_addr, path, pw,
                    );
                });
            }
            Err(ArchiveError::WrongPassword) => {
                let win_addr = self.window_addr();
                let hint = lang.pick("密码不正确，请重试", "Incorrect password, please try again");
                PasswordDialog::show(&name, Some(hint), mtm, move |pw| {
                    crate::ui::app_delegate::reload_window_archive_with_password(
                        win_addr, path, pw,
                    );
                });
            }
            Err(err) => {
                self.rebuild_ui(mtm);
                show_alert(
                    Some(&self.ivars().window),
                    lang.pick("无法打开压缩包", "Failed to Open Archive"),
                    &err.to_string(),
                    true,
                    mtm,
                );
            }
        }
    }

    fn preview_entry(&self, entry_path: &str) {
        let Some(listing) = self.ivars().listing.borrow().clone() else {
            return;
        };
        let pw = self.ivars().password.borrow().clone();
        let entry_owned = entry_path.to_string();
        let archive_path = listing.archive_path.clone();
        let archive_name = archive_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();

        let seq = self
            .ivars()
            .status_slot
            .borrow()
            .as_ref()
            .map(|s| s.set_loading())
            .unwrap_or(0);
        let lang = current_lang();
        if let Some(ref lbl) = *self.ivars().status_label.borrow() {
            lbl.setStringValue(&NSString::from_str(
                lang.pick("正在准备预览…", "Preparing preview…"),
            ));
        }

        let win_addr = self.window_addr();
        let cancel = Arc::new(AtomicBool::new(false));
        self.ivars()
            .work
            .replace(cancel.clone())
            .store(true, Ordering::Release);
        std::thread::spawn(move || {
            let started = std::time::Instant::now();
            let cache_root = preview_cache_root().join(format!("{}", std::process::id()));
            let res = extract_single_for_preview(
                &archive_path,
                &entry_owned,
                pw.as_deref(),
                &cache_root,
                &cancel,
            );
            crate::ui::ensure_min_loading_ms(started, 260);

            DispatchQueue::main().exec_async(move || {
                let Some(mtm) = MainThreadMarker::new() else {
                    return;
                };
                if cancel.load(Ordering::Acquire) {
                    return;
                }
                let lang = current_lang();
                match res {
                    Ok(extracted_file) => {
                        open_with_default_app(&extracted_file);
                        crate::ui::app_delegate::with_window_by_addr(win_addr, |w| {
                            if let Some(ref slot) = *w.ivars().status_slot.borrow() {
                                let waddr = win_addr;
                                slot.set_confirmed_auto_restore(seq, move || {
                                    crate::ui::app_delegate::with_window_by_addr(waddr, |w2| {
                                        if let Some(ref s2) = *w2.ivars().status_slot.borrow() {
                                            s2.set_idle_if_seq(seq);
                                        }
                                        w2.restore_status_summary();
                                    });
                                });
                            }
                            if let Some(ref lbl) = *w.ivars().status_label.borrow() {
                                lbl.setStringValue(&NSString::from_str(
                                    lang.pick("已打开预览", "Preview opened"),
                                ));
                            }
                        });
                    }
                    Err(ArchiveError::PasswordRequired) => {
                        crate::ui::app_delegate::with_window_by_addr(win_addr, |w| {
                            if let Some(ref slot) = *w.ivars().status_slot.borrow() {
                                slot.set_idle();
                            }
                            w.restore_status_summary();
                        });
                        PasswordDialog::show(&archive_name, None, mtm, move |new_pw| {
                            crate::ui::app_delegate::with_window_by_addr(win_addr, |w| {
                                *w.ivars().password.borrow_mut() = Some(new_pw);
                                w.preview_entry(&entry_owned);
                            });
                        });
                    }
                    Err(ArchiveError::WrongPassword) => {
                        crate::ui::app_delegate::with_window_by_addr(win_addr, |w| {
                            if let Some(ref slot) = *w.ivars().status_slot.borrow() {
                                slot.set_idle();
                            }
                            w.restore_status_summary();
                        });
                        let hint =
                            lang.pick("密码不正确，请重试", "Incorrect password, please try again");
                        PasswordDialog::show(&archive_name, Some(hint), mtm, move |new_pw| {
                            crate::ui::app_delegate::with_window_by_addr(win_addr, |w| {
                                *w.ivars().password.borrow_mut() = Some(new_pw);
                                w.preview_entry(&entry_owned);
                            });
                        });
                    }
                    Err(err) => {
                        crate::ui::app_delegate::with_window_by_addr(win_addr, |w| {
                            if let Some(ref slot) = *w.ivars().status_slot.borrow() {
                                slot.set_idle();
                            }
                            w.restore_status_summary();
                        });
                        show_alert(
                            None,
                            lang.pick("无法预览该文件", "Preview Failed"),
                            &err.to_string(),
                            true,
                            mtm,
                        );
                    }
                }
            });
        });
    }

    fn restore_status_summary(&self) {
        if let Some(ref listing) = *self.ivars().listing.borrow()
            && let Some(ref lbl) = *self.ivars().status_label.borrow()
        {
            lbl.setStringValue(&NSString::from_str(&build_status_summary(listing)));
        }
    }

    fn rebuild_ui(&self, mtm: MainThreadMarker) {
        self.detach_table();
        let win_size = self.ivars().window.frame().size;
        let w = win_size.width.max(660.0);
        let h = win_size.height.max(440.0);
        let full_rect = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w, h));

        let listing_opt = self.ivars().listing.borrow().clone();
        if let Some(listing) = listing_opt {
            self.build_archive_browser_ui(&listing, full_rect, mtm);
        } else {
            self.build_welcome_ui(full_rect, mtm);
        }
    }
}

fn build_status_summary(listing: &ArchiveListing) -> String {
    let lang = current_lang();
    let files = listing.file_count();
    let total_uncomp = listing.total_uncompressed();
    let ratio = format_ratio(listing.archive_file_size, total_uncomp);
    match lang {
        Lang::Zh => format!(
            "共 {} 个文件 · 原始大小 {} · 归档 {}（压缩率 {}）· 单击选中，双击预览/进入目录",
            files,
            format_bytes(total_uncomp),
            format_bytes(listing.archive_file_size),
            ratio
        ),
        Lang::En => format!(
            "{} files · Uncompressed {} · Archive {} ({}) · Click to select, double-click to open",
            files,
            format_bytes(total_uncomp),
            format_bytes(listing.archive_file_size),
            ratio
        ),
    }
}

fn build_display_rows(entries: &[ArchiveEntry], current_dir: &str, query: &str) -> Vec<DisplayRow> {
    let q = query.trim().to_ascii_lowercase();
    if !q.is_empty() {
        let mut matched: Vec<DisplayRow> = entries
            .iter()
            .filter(|e| e.path.to_ascii_lowercase().contains(&q))
            .map(|e| DisplayRow {
                full_path: e.path.clone(),
                name: e.path.clone(),
                is_dir: e.is_dir,
                size: e.uncompressed_size,
                modified_unix: e.modified_unix,
                encrypted: e.encrypted,
                method: e.method.clone(),
            })
            .collect();
        matched.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| natord::compare(&a.name, &b.name))
        });
        return matched;
    }

    let prefix = if current_dir.is_empty() {
        String::new()
    } else {
        format!("{}/", current_dir.trim_matches('/'))
    };

    let mut folders: BTreeMap<String, DisplayRow> = BTreeMap::new();
    let mut files: Vec<DisplayRow> = Vec::new();

    for e in entries {
        let clean = e.path.trim_matches('/');
        if clean.is_empty() {
            continue;
        }
        let rest = if prefix.is_empty() {
            clean
        } else if let Some(stripped) = clean.strip_prefix(&prefix) {
            stripped
        } else {
            continue;
        };
        if rest.is_empty() {
            continue;
        }

        if let Some((dir_name, _tail)) = rest.split_once('/') {
            let full_folder = if prefix.is_empty() {
                dir_name.to_string()
            } else {
                format!("{prefix}{dir_name}")
            };
            folders
                .entry(full_folder.clone())
                .or_insert_with(|| DisplayRow {
                    full_path: full_folder,
                    name: dir_name.to_string(),
                    is_dir: true,
                    size: 0,
                    modified_unix: e.modified_unix,
                    encrypted: false,
                    method: String::new(),
                });
        } else if e.is_dir {
            let full_folder = clean.to_string();
            folders
                .entry(full_folder.clone())
                .or_insert_with(|| DisplayRow {
                    full_path: full_folder,
                    name: rest.to_string(),
                    is_dir: true,
                    size: 0,
                    modified_unix: e.modified_unix,
                    encrypted: false,
                    method: String::new(),
                });
        } else {
            files.push(DisplayRow {
                full_path: clean.to_string(),
                name: rest.to_string(),
                is_dir: false,
                size: e.uncompressed_size,
                modified_unix: e.modified_unix,
                encrypted: e.encrypted,
                method: e.method.clone(),
            });
        }
    }

    let mut out: Vec<DisplayRow> = folders.into_values().collect();
    out.sort_by(|a, b| natord::compare(&a.name, &b.name));
    files.sort_by(|a, b| natord::compare(&a.name, &b.name));
    out.extend(files);
    out
}

pub fn pick_destination_folder(mtm: MainThreadMarker) -> Option<PathBuf> {
    let lang = current_lang();
    let panel = NSOpenPanel::openPanel(mtm);
    panel.setCanChooseFiles(false);
    panel.setCanChooseDirectories(true);
    panel.setAllowsMultipleSelection(false);
    panel.setCanCreateDirectories(true);
    panel.setPrompt(Some(&NSString::from_str(
        lang.pick("解压到此目录", "Extract Here"),
    )));
    if panel.runModal() == objc2_app_kit::NSModalResponseOK
        && let Some(url) = panel.URL()
        && let Some(path) = url.path()
    {
        return Some(PathBuf::from(path.to_string()));
    }
    None
}

mod table;
