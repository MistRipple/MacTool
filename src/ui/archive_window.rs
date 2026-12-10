use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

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
    is_dark_appearance, make_label, make_push_button, make_toolbar_button, sf_symbol, show_alert,
};
use crate::ui::{ExtensionStatus, open_with_default_app, preview_cache_root, query_extension_status};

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
    listing: RefCell<Option<ArchiveListing>>,
    password: RefCell<Option<String>>,
    current_dir: RefCell<String>,
    search_query: RefCell<String>,
    selected_paths: RefCell<HashSet<String>>,
    anchor_row: Cell<Option<usize>>,
    rows: RefCell<Vec<DisplayRow>>,
    row_controls: RefCell<Vec<(Retained<ArchiveRowView>, Retained<NSButton>)>>,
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
            self.ivars().is_closed.set(true);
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
                listing.archive_path,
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
                listing.archive_path,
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
                listing.archive_path,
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
            password: RefCell::new(None),
            current_dir: RefCell::new(String::new()),
            search_query: RefCell::new(String::new()),
            selected_paths: RefCell::new(HashSet::new()),
            anchor_row: Cell::new(None),
            rows: RefCell::new(Vec::new()),
            row_controls: RefCell::new(Vec::new()),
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
    }

    pub fn is_welcome_empty(&self) -> bool {
        self.ivars().listing.borrow().is_none()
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

        let mut visible_selected = 0usize;
        for (i, (row_view, chk)) in controls.iter().enumerate() {
            let is_sel = rows
                .get(i)
                .is_some_and(|r| selected.contains(&r.full_path));
            if is_sel {
                visible_selected += 1;
            }
            row_view.set_selected(is_sel);
            chk.setState(if is_sel {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
        }

        if let Some(ref all_chk) = *self.ivars().select_all_chk.borrow() {
            let all_selected = !rows.is_empty() && visible_selected == rows.len();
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
        let lang = current_lang();
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "Archive".to_string());
        self.ivars()
            .window
            .setTitle(&NSString::from_str(&format!("Zipo — {name}")));

        match list_archive(&path, password.as_deref()) {
            Ok(listing) => {
                *self.ivars().listing.borrow_mut() = Some(listing);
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
                        win_addr,
                        path,
                        pw,
                    );
                });
            }
            Err(ArchiveError::WrongPassword) => {
                let win_addr = self.window_addr();
                let hint = lang.pick("密码不正确，请重试", "Incorrect password, please try again");
                PasswordDialog::show(&name, Some(hint), mtm, move |pw| {
                    crate::ui::app_delegate::reload_window_archive_with_password(
                        win_addr,
                        path,
                        pw,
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
        std::thread::spawn(move || {
            let started = std::time::Instant::now();
            let cache_root = preview_cache_root().join(format!("{}", std::process::id()));
            let res = extract_single_for_preview(
                &archive_path,
                &entry_owned,
                pw.as_deref(),
                &cache_root,
            );
            crate::ui::ensure_min_loading_ms(started, 260);

            DispatchQueue::main().exec_async(move || {
                let Some(mtm) = MainThreadMarker::new() else {
                    return;
                };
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
                        let hint = lang.pick("密码不正确，请重试", "Incorrect password, please try again");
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

    fn build_welcome_ui(&self, rect: CGRect, mtm: MainThreadMarker) {
        let lang = current_lang();
        let w = rect.size.width;
        let h = rect.size.height;
        let (ver, _, _) = current_bundle_info();

        let root = ZipoCardView::new(rect, SurfaceStyle::Canvas, mtm);

        // Top subtle titlebar header (y: 0..42, clears macOS traffic lights cleanly)
        let app_title = make_label(
            "Zipo",
            CGRect::new(CGPoint::new((w - 120.0) * 0.5, 11.0), CGSize::new(120.0, 20.0)),
            &NSFont::systemFontOfSize_weight(13.5, 0.4),
            &NSColor::secondaryLabelColor(),
            NSTextAlignment::Center,
            mtm,
        );
        let gear_btn = make_toolbar_button(
            "",
            "gearshape",
            lang.pick("偏好设置 (⌘,)", "Settings (⌘,)"),
            CGRect::new(CGPoint::new(w - 46.0, 8.0), CGSize::new(30.0, 26.0)),
            self,
            objc2::sel!(zipoOpenSettingsBtn:),
            false,
            mtm,
        );
        root.addSubview(&app_title);
        root.addSubview(&gear_btn);

        // Main Elevated Drop Card (fills balanced center area with crisp margin)
        let card_x = 24.0;
        let card_y = 44.0;
        let card_w = w - 48.0;
        let card_h = (h - 44.0 - 44.0).max(300.0);
        let drop_card_rect = CGRect::new(CGPoint::new(card_x, card_y), CGSize::new(card_w, card_h));
        let drop_card = ZipoCardView::new(
            drop_card_rect,
            SurfaceStyle::DropHighlight { active: false },
            mtm,
        );

        let cx = card_w * 0.5;
        let content_top = ((card_h - 270.0) * 0.5).max(26.0);

        // 84x84 Liquid Glass Zipo App Icon (or merged 52pt SF Symbol fallback)
        let hero_icon = NSImageView::initWithFrame(
            NSImageView::alloc(mtm),
            CGRect::new(CGPoint::new(cx - 42.0, content_top), CGSize::new(84.0, 84.0)),
        );
        hero_icon.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        if let Some(app_icon) = NSApplication::sharedApplication(mtm).applicationIconImage() {
            hero_icon.setImage(Some(&app_icon));
        } else if let Some(img) = sf_symbol(
            "archivebox.fill",
            52.0,
            0.2,
            Some(&NSColor::controlAccentColor()),
        ) {
            hero_icon.setImage(Some(&img));
        }

        let title = make_label(
            lang.pick(
                "拖入压缩包预览，或拖入文件开始压缩",
                "Drop Archives to Preview, or Files to Compress",
            ),
            CGRect::new(CGPoint::new(28.0, content_top + 98.0), CGSize::new(card_w - 56.0, 26.0)),
            &NSFont::systemFontOfSize_weight(18.0, 0.5),
            &NSColor::labelColor(),
            NSTextAlignment::Center,
            mtm,
        );
        let subtitle = make_label(
            lang.pick(
                "不解压直接浏览内容 · 智能防套娃解压 · 自动修复 Windows 中文乱码",
                "Preview without extracting · Smart extract · Automatic Windows GBK filename repair",
            ),
            CGRect::new(CGPoint::new(28.0, content_top + 128.0), CGSize::new(card_w - 56.0, 20.0)),
            &NSFont::systemFontOfSize(12.5),
            &NSColor::secondaryLabelColor(),
            NSTextAlignment::Center,
            mtm,
        );

        // 4 Clean Format Capability Chips
        let chips: [(&str, f64); 4] = [
            ("ZIP · AES-256", 104.0),
            (lang.pick("7z · 隐藏文件名", "7z · Hidden Names"), 118.0),
            ("TAR.GZ / ZST / XZ", 128.0),
            (lang.pick("RAR 只读预览", "RAR Read-Only"), 102.0),
        ];
        let chip_gap = 8.0;
        let total_chips_w: f64 =
            chips.iter().map(|(_, cw)| *cw).sum::<f64>() + chip_gap * ((chips.len() - 1) as f64);
        let mut chip_x = cx - total_chips_w * 0.5;
        let chip_y = content_top + 162.0;
        for (label, cw) in chips {
            let chip = ZipoCardView::new(
                CGRect::new(CGPoint::new(chip_x, chip_y), CGSize::new(cw, 24.0)),
                SurfaceStyle::TagChip,
                mtm,
            );
            let chip_lbl = make_label(
                label,
                CGRect::new(CGPoint::new(4.0, 4.0), CGSize::new(cw - 8.0, 16.0)),
                &NSFont::systemFontOfSize_weight(11.0, 0.2),
                &NSColor::secondaryLabelColor(),
                NSTextAlignment::Center,
                mtm,
            );
            chip.addSubview(&chip_lbl);
            drop_card.addSubview(&chip);
            chip_x += cw + chip_gap;
        }

        // 2 Balanced Core Action Buttons (clear primary + secondary hierarchy)
        let btn_w = 152.0;
        let btn_gap = 14.0;
        let btn_y = content_top + 210.0;
        let open_btn = make_toolbar_button(
            lang.pick("打开压缩包…", "Open Archive…"),
            "folder",
            lang.pick("选择压缩包进行预览或解压 (⌘O)", "Open an archive to preview or extract (⌘O)"),
            CGRect::new(CGPoint::new(cx - btn_w - btn_gap * 0.5, btn_y), CGSize::new(btn_w, 34.0)),
            self,
            objc2::sel!(zipoOpenArchiveBtn:),
            true,
            mtm,
        );
        let compress_btn = make_toolbar_button(
            lang.pick("新建加密压缩…", "New Archive…"),
            "lock.doc",
            lang.pick("选择文件或文件夹创建加密压缩包 (⌘N)", "Compress files with AES-256 encryption (⌘N)"),
            CGRect::new(CGPoint::new(cx + btn_gap * 0.5, btn_y), CGSize::new(btn_w, 34.0)),
            self,
            objc2::sel!(zipoNewCompressBtn:),
            false,
            mtm,
        );

        drop_card.addSubview(&hero_icon);
        drop_card.addSubview(&title);
        drop_card.addSubview(&subtitle);
        drop_card.addSubview(&open_btn);
        drop_card.addSubview(&compress_btn);
        root.addSubview(&drop_card);

        // Bottom Footer Bar (anchored cleanly to bottom edge — zero white gap!)
        let ext_enabled = self.ivars().ext_enabled.get().unwrap_or(true);
        let dot = ZipoCardView::new(
            CGRect::new(CGPoint::new(28.0, h - 24.0), CGSize::new(8.0, 8.0)),
            SurfaceStyle::StatusDot { active: ext_enabled },
            mtm,
        );
        let ext_btn = NSButton::initWithFrame(
            NSButton::alloc(mtm),
            CGRect::new(CGPoint::new(42.0, h - 29.0), CGSize::new(w - 140.0, 18.0)),
        );
        ext_btn.setBordered(false);
        ext_btn.setAlignment(NSTextAlignment::Left);
        ext_btn.setFont(Some(&NSFont::systemFontOfSize(11.5)));
        ext_btn.setTitle(&NSString::from_str(if ext_enabled {
            lang.pick(
                "访达右键扩展已启用 · 右键文件即可一键压缩或智能解压",
                "Finder Extension Active · Right-click any file to compress or smart extract",
            )
        } else {
            lang.pick(
                "访达右键扩展未启用 · 点击此处前往一键启用 →",
                "Finder Extension Inactive · Click here to enable →",
            )
        }));
        unsafe {
            ext_btn.setTarget(Some(self));
            ext_btn.setAction(Some(objc2::sel!(zipoOpenFinderTabBtn:)));
        }

        let ver_lbl = make_label(
            &format!("v{ver}"),
            CGRect::new(CGPoint::new(w - 92.0, h - 28.0), CGSize::new(66.0, 16.0)),
            &NSFont::monospacedDigitSystemFontOfSize_weight(11.0, 0.0),
            &NSColor::tertiaryLabelColor(),
            NSTextAlignment::Right,
            mtm,
        );

        root.addSubview(&dot);
        root.addSubview(&ext_btn);
        root.addSubview(&ver_lbl);

        let drop_overlay = ZipoDropView::new(
            rect,
            Some(drop_card),
            |paths| {
                if let Some(mtm2) = MainThreadMarker::new() {
                    handle_dropped_paths(paths, mtm2);
                }
            },
            mtm,
        );
        drop_overlay.addSubview(&root);

        *self.ivars().search_field.borrow_mut() = None;
        *self.ivars().status_slot.borrow_mut() = None;
        *self.ivars().status_label.borrow_mut() = None;
        self.ivars().row_controls.borrow_mut().clear();
        *self.ivars().select_all_chk.borrow_mut() = None;
        *self.ivars().extract_sel_btn.borrow_mut() = None;

        self.ivars().window.setContentView(Some(&drop_overlay));
    }

    fn build_archive_browser_ui(&self, listing: &ArchiveListing, rect: CGRect, mtm: MainThreadMarker) {
        let lang = current_lang();
        let w = rect.size.width;
        let h = rect.size.height;

        let root = ZipoCardView::new(rect, SurfaceStyle::Canvas, mtm);

        // 1. Frosted Top Toolbar (y: 0..84, leaving 28pt for macOS traffic lights)
        let toolbar = NSVisualEffectView::initWithFrame(
            NSVisualEffectView::alloc(mtm),
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w, 84.0)),
        );
        toolbar.setMaterial(NSVisualEffectMaterial::HeaderView);
        toolbar.setBlendingMode(NSVisualEffectBlendingMode::WithinWindow);
        toolbar.setState(NSVisualEffectState::FollowsWindowActiveState);
        let tb_inner = ZipoFlippedView::new(
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w, 84.0)),
            mtm,
        );

        let archive_name = listing
            .archive_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "Archive".to_string());
        let win_title = make_label(
            &archive_name,
            CGRect::new(CGPoint::new(120.0, 10.0), CGSize::new((w - 300.0).max(200.0), 20.0)),
            &NSFont::systemFontOfSize_weight(13.5, 0.45),
            &NSColor::labelColor(),
            NSTextAlignment::Center,
            mtm,
        );

        // Format badge pill (+ ReadOnly or Encrypted badge)
        let badge_text = if listing.format == ArchiveFormat::Rar {
            lang.pick("RAR · 只读", "RAR · Read-Only")
        } else {
            listing.format.display_name()
        };
        let badge_w = if listing.format == ArchiveFormat::Rar { 92.0 } else { 64.0 };
        let fmt_pill = ZipoCardView::new(
            CGRect::new(CGPoint::new(w - badge_w - 18.0, 8.0), CGSize::new(badge_w, 20.0)),
            SurfaceStyle::PillBadge,
            mtm,
        );
        let fmt_lbl = make_label(
            badge_text,
            CGRect::new(CGPoint::new(4.0, 2.0), CGSize::new(badge_w - 8.0, 16.0)),
            &NSFont::systemFontOfSize_weight(10.5, 0.35),
            &NSColor::controlAccentColor(),
            NSTextAlignment::Center,
            mtm,
        );
        fmt_pill.addSubview(&fmt_lbl);
        tb_inner.addSubview(&fmt_pill);

        if listing.has_encrypted_entries || listing.headers_encrypted {
            let enc_w = 76.0;
            let lock_pill = ZipoCardView::new(
                CGRect::new(
                    CGPoint::new(w - badge_w - enc_w - 26.0, 8.0),
                    CGSize::new(enc_w, 20.0),
                ),
                SurfaceStyle::LockBadge,
                mtm,
            );
            let lock_lbl = make_label(
                lang.pick("已加密", "Encrypted"),
                CGRect::new(CGPoint::new(4.0, 2.0), CGSize::new(enc_w - 8.0, 16.0)),
                &NSFont::systemFontOfSize_weight(10.5, 0.35),
                &NSColor::systemOrangeColor(),
                NSTextAlignment::Center,
                mtm,
            );
            lock_pill.addSubview(&lock_lbl);
            tb_inner.addSubview(&lock_pill);
        }

        // Toolbar action buttons (y: 42)
        let btn_y = 42.0;
        let smart_btn = make_toolbar_button(
            lang.pick("智能解压", "Smart Extract"),
            "tray.and.arrow.up.fill",
            lang.pick("自动判断根目录结构并解压到当前目录 (⌘E)", "Smart extract next to archive (⌘E)"),
            CGRect::new(CGPoint::new(16.0, btn_y), CGSize::new(112.0, 30.0)),
            self,
            objc2::sel!(zipoSmartExtract:),
            true,
            mtm,
        );
        let extract_to_btn = make_toolbar_button(
            lang.pick("解压到…", "Extract To…"),
            "folder.badge.plus",
            lang.pick("选择目标文件夹解压全部文件", "Choose destination folder"),
            CGRect::new(CGPoint::new(136.0, btn_y), CGSize::new(98.0, 30.0)),
            self,
            objc2::sel!(zipoExtractToFolder:),
            false,
            mtm,
        );
        let selected_count = self.ivars().selected_paths.borrow().len();
        let sel_btn_title = if selected_count > 0 {
            format!("{} ({selected_count})", lang.pick("提取选中", "Extract"))
        } else {
            lang.pick("提取选中", "Extract Selected").to_string()
        };
        let extract_sel_btn = make_toolbar_button(
            &sel_btn_title,
            "checkmark.circle",
            lang.pick("仅解压列表中已选中的项目", "Extract only selected items"),
            CGRect::new(CGPoint::new(242.0, btn_y), CGSize::new(112.0, 30.0)),
            self,
            objc2::sel!(zipoExtractSelected:),
            false,
            mtm,
        );
        extract_sel_btn.setEnabled(selected_count > 0);
        *self.ivars().extract_sel_btn.borrow_mut() = Some(extract_sel_btn.clone());
        let new_btn = make_toolbar_button(
            lang.pick("加密压缩", "Compress"),
            "lock.doc",
            lang.pick("新建压缩包 (⌘N)", "Create new archive (⌘N)"),
            CGRect::new(CGPoint::new(362.0, btn_y), CGSize::new(96.0, 30.0)),
            self,
            objc2::sel!(zipoNewCompressBtn:),
            false,
            mtm,
        );

        let search_w = (w - 520.0).clamp(140.0, 260.0);
        let search_field = NSSearchField::initWithFrame(
            NSSearchField::alloc(mtm),
            CGRect::new(CGPoint::new(w - search_w - 52.0, btn_y + 2.0), CGSize::new(search_w, 26.0)),
        );
        search_field.setPlaceholderString(Some(&NSString::from_str(
            lang.pick("搜索包内文件…", "Search entries…"),
        )));
        search_field.setStringValue(&NSString::from_str(&self.ivars().search_query.borrow()));
        unsafe {
            search_field.setTarget(Some(self));
            search_field.setAction(Some(objc2::sel!(zipoSearchChanged:)));
        }
        *self.ivars().search_field.borrow_mut() = Some(search_field.clone());

        let gear_btn = make_toolbar_button(
            "",
            "gearshape",
            lang.pick("偏好设置 (⌘,)", "Settings (⌘,)"),
            CGRect::new(CGPoint::new(w - 44.0, btn_y), CGSize::new(30.0, 30.0)),
            self,
            objc2::sel!(zipoOpenSettingsBtn:),
            false,
            mtm,
        );

        tb_inner.addSubview(&win_title);
        tb_inner.addSubview(&smart_btn);
        tb_inner.addSubview(&extract_to_btn);
        tb_inner.addSubview(&extract_sel_btn);
        tb_inner.addSubview(&new_btn);
        tb_inner.addSubview(&search_field);
        tb_inner.addSubview(&gear_btn);
        toolbar.addSubview(&tb_inner);

        let sep_top = ZipoCardView::new(
            CGRect::new(CGPoint::new(0.0, 84.0), CGSize::new(w, 0.5)),
            SurfaceStyle::Hairline,
            mtm,
        );

        // 2. Breadcrumb & Column Header (y: 85..144)
        let cur_dir = self.ivars().current_dir.borrow().clone();
        let query = self.ivars().search_query.borrow().clone();
        let up_btn = make_push_button(
            lang.pick("← 上级", "← Up"),
            CGRect::new(CGPoint::new(16.0, 92.0), CGSize::new(72.0, 24.0)),
            self,
            objc2::sel!(zipoNavigateUp:),
            false,
            mtm,
        );
        up_btn.setEnabled(!cur_dir.is_empty());

        let breadcrumb_text = if !query.trim().is_empty() {
            match lang {
                Lang::Zh => format!("搜索结果：“{}”", query.trim()),
                Lang::En => format!("Search results for \"{}\"", query.trim()),
            }
        } else if cur_dir.is_empty() {
            lang.pick("根目录 /", "Root /").to_string()
        } else {
            format!("/ {cur_dir}")
        };
        let breadcrumb_lbl = make_label(
            &breadcrumb_text,
            CGRect::new(CGPoint::new(96.0, 95.0), CGSize::new(w - 116.0, 18.0)),
            &NSFont::systemFontOfSize_weight(12.0, 0.2),
            &NSColor::secondaryLabelColor(),
            NSTextAlignment::Left,
            mtm,
        );

        // Shared pixel-aligned column layout between header bar and list rows
        let list_w = w - 28.0;
        let row_origin_x = 14.0; // scroll_view.x (10) + row_view.x (4)
        let size_x_in_row = list_w - 332.0;
        let method_x_in_row = list_w - 242.0;
        let date_x_in_row = list_w - 140.0;

        // Column header bar (y: 120..144) with Select-All checkbox
        let select_all_chk = NSButton::initWithFrame(
            NSButton::alloc(mtm),
            CGRect::new(CGPoint::new(row_origin_x + 8.0, 121.0), CGSize::new(18.0, 18.0)),
        );
        select_all_chk.setButtonType(NSButtonType::Switch);
        select_all_chk.setTitle(&NSString::from_str(""));
        select_all_chk.setToolTip(Some(&NSString::from_str(
            lang.pick("全选 / 取消全选", "Select All / Deselect All"),
        )));
        unsafe {
            select_all_chk.setTarget(Some(self));
            select_all_chk.setAction(Some(objc2::sel!(zipoToggleSelectAll:)));
        }
        *self.ivars().select_all_chk.borrow_mut() = Some(select_all_chk.clone());

        let col_name = make_label(
            lang.pick("名称", "Name"),
            CGRect::new(CGPoint::new(row_origin_x + 50.0, 122.0), CGSize::new(w - 400.0, 16.0)),
            &NSFont::systemFontOfSize_weight(11.0, 0.3),
            &NSColor::tertiaryLabelColor(),
            NSTextAlignment::Left,
            mtm,
        );
        let col_size = make_label(
            lang.pick("大小", "Size"),
            CGRect::new(
                CGPoint::new(row_origin_x + size_x_in_row, 122.0),
                CGSize::new(82.0, 16.0),
            ),
            &NSFont::systemFontOfSize_weight(11.0, 0.3),
            &NSColor::tertiaryLabelColor(),
            NSTextAlignment::Right,
            mtm,
        );
        let col_method = make_label(
            lang.pick("算法", "Method"),
            CGRect::new(
                CGPoint::new(row_origin_x + method_x_in_row, 122.0),
                CGSize::new(96.0, 16.0),
            ),
            &NSFont::systemFontOfSize_weight(11.0, 0.3),
            &NSColor::tertiaryLabelColor(),
            NSTextAlignment::Left,
            mtm,
        );
        let col_date = make_label(
            lang.pick("修改时间", "Modified"),
            CGRect::new(
                CGPoint::new(row_origin_x + date_x_in_row, 122.0),
                CGSize::new(112.0, 16.0),
            ),
            &NSFont::systemFontOfSize_weight(11.0, 0.3),
            &NSColor::tertiaryLabelColor(),
            NSTextAlignment::Right,
            mtm,
        );
        let sep_hdr = ZipoCardView::new(
            CGRect::new(CGPoint::new(14.0, 142.0), CGSize::new(w - 28.0, 0.5)),
            SurfaceStyle::Hairline,
            mtm,
        );

        // 3. Scrollable Entries Table (y: 145 .. h - 38)
        let rows = build_display_rows(&listing.entries, &cur_dir, &query);
        *self.ivars().rows.borrow_mut() = rows.clone();
        self.ivars().row_controls.borrow_mut().clear();

        let scroll_h = (h - 145.0 - 38.0).max(160.0);
        let scroll_view = NSScrollView::initWithFrame(
            NSScrollView::alloc(mtm),
            CGRect::new(CGPoint::new(10.0, 145.0), CGSize::new(w - 20.0, scroll_h)),
        );
        scroll_view.setHasVerticalScroller(true);
        scroll_view.setDrawsBackground(false);

        let row_h = 30.0;
        let doc_h = ((rows.len() as f64) * row_h + 12.0).max(scroll_h);
        let doc_view = ZipoFlippedView::new(
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(list_w, doc_h)),
            mtm,
        );

        let win_addr = self.window_addr();
        let selected_set = self.ivars().selected_paths.borrow().clone();
        let mut new_controls = Vec::with_capacity(rows.len());
        if rows.is_empty() {
            let empty_lbl = make_label(
                lang.pick("当前目录为空或无匹配项", "No matching items in this folder"),
                CGRect::new(CGPoint::new(20.0, 48.0), CGSize::new(list_w - 40.0, 22.0)),
                &NSFont::systemFontOfSize(13.0),
                &NSColor::tertiaryLabelColor(),
                NSTextAlignment::Center,
                mtm,
            );
            doc_view.addSubview(&empty_lbl);
        } else {
            for (idx, row) in rows.iter().enumerate() {
                let y = 4.0 + (idx as f64) * row_h;
                let checked = selected_set.contains(&row.full_path);
                let row_view = ArchiveRowView::new(
                    CGRect::new(CGPoint::new(4.0, y), CGSize::new(list_w - 8.0, row_h - 2.0)),
                    win_addr,
                    idx,
                    idx % 2 == 1,
                    checked,
                    mtm,
                );

                // Selection checkbox
                let chk = NSButton::initWithFrame(
                    NSButton::alloc(mtm),
                    CGRect::new(CGPoint::new(8.0, 5.0), CGSize::new(18.0, 18.0)),
                );
                chk.setButtonType(NSButtonType::Switch);
                chk.setTitle(&NSString::from_str(""));
                chk.setTag(idx as isize);
                chk.setState(if checked {
                    NSControlStateValueOn
                } else {
                    NSControlStateValueOff
                });
                unsafe {
                    chk.setTarget(Some(self));
                    chk.setAction(Some(objc2::sel!(zipoToggleRowCheck:)));
                }

                // Icon (folder vs file vs locked)
                let icon_name = if row.is_dir {
                    "folder.fill"
                } else if row.encrypted {
                    "lock.doc.fill"
                } else {
                    "doc"
                };
                let icon_tint = if row.is_dir {
                    NSColor::controlAccentColor()
                } else if row.encrypted {
                    NSColor::systemOrangeColor()
                } else {
                    NSColor::secondaryLabelColor()
                };
                let icon_iv = NSImageView::initWithFrame(
                    NSImageView::alloc(mtm),
                    CGRect::new(CGPoint::new(30.0, 6.0), CGSize::new(16.0, 16.0)),
                );
                icon_iv.setImageScaling(NSImageScaling::ScaleProportionallyDown);
                if let Some(img) = sf_symbol(icon_name, 13.0, 0.15, Some(&icon_tint)) {
                    icon_iv.setImage(Some(&img));
                }

                // Filename label (row handles single-click select & double-click open/preview)
                let name_w = (list_w - 386.0).max(160.0);
                let name_lbl = make_label(
                    &row.name,
                    CGRect::new(CGPoint::new(50.0, 6.0), CGSize::new(name_w, 17.0)),
                    &NSFont::systemFontOfSize_weight(12.5, if row.is_dir { 0.25 } else { 0.0 }),
                    &NSColor::labelColor(),
                    NSTextAlignment::Left,
                    mtm,
                );

                let size_str = if row.is_dir {
                    "—".to_string()
                } else {
                    format_bytes(row.size)
                };
                let size_lbl = make_label(
                    &size_str,
                    CGRect::new(CGPoint::new(size_x_in_row, 6.0), CGSize::new(82.0, 16.0)),
                    &NSFont::monospacedDigitSystemFontOfSize_weight(11.5, 0.0),
                    &NSColor::secondaryLabelColor(),
                    NSTextAlignment::Right,
                    mtm,
                );

                let method_lbl = make_label(
                    if row.is_dir {
                        lang.pick("文件夹", "Folder")
                    } else {
                        &row.method
                    },
                    CGRect::new(CGPoint::new(method_x_in_row, 6.0), CGSize::new(96.0, 16.0)),
                    &NSFont::systemFontOfSize(11.0),
                    &NSColor::tertiaryLabelColor(),
                    NSTextAlignment::Left,
                    mtm,
                );

                let date_lbl = make_label(
                    &format_unix_timestamp(row.modified_unix),
                    CGRect::new(CGPoint::new(date_x_in_row, 6.0), CGSize::new(112.0, 16.0)),
                    &NSFont::monospacedDigitSystemFontOfSize_weight(11.0, 0.0),
                    &NSColor::tertiaryLabelColor(),
                    NSTextAlignment::Right,
                    mtm,
                );

                row_view.addSubview(&chk);
                row_view.addSubview(&icon_iv);
                row_view.addSubview(&name_lbl);
                row_view.addSubview(&size_lbl);
                row_view.addSubview(&method_lbl);
                row_view.addSubview(&date_lbl);
                doc_view.addSubview(&row_view);
                new_controls.push((row_view, chk));
            }
        }
        *self.ivars().row_controls.borrow_mut() = new_controls;
        scroll_view.setDocumentView(Some(&doc_view));
        self.sync_selection_visuals();

        // 4. Bottom Status Bar (y: h - 36 .. h)
        let sep_btm = ZipoCardView::new(
            CGRect::new(CGPoint::new(0.0, h - 36.0), CGSize::new(w, 0.5)),
            SurfaceStyle::Hairline,
            mtm,
        );
        let status_slot = InlineFeedbackSlot::new(
            CGRect::new(CGPoint::new(16.0, h - 27.0), CGSize::new(16.0, 16.0)),
            "archivebox",
            mtm,
        );
        let status_label = make_label(
            &build_status_summary(listing),
            CGRect::new(CGPoint::new(40.0, h - 26.0), CGSize::new(w - 56.0, 16.0)),
            &NSFont::systemFontOfSize(11.5),
            &NSColor::secondaryLabelColor(),
            NSTextAlignment::Left,
            mtm,
        );
        root.addSubview(status_slot.view());
        root.addSubview(&status_label);
        *self.ivars().status_slot.borrow_mut() = Some(status_slot);
        *self.ivars().status_label.borrow_mut() = Some(status_label);

        root.addSubview(&toolbar);
        root.addSubview(&sep_top);
        root.addSubview(&up_btn);
        root.addSubview(&breadcrumb_lbl);
        root.addSubview(&select_all_chk);
        root.addSubview(&col_name);
        root.addSubview(&col_size);
        root.addSubview(&col_method);
        root.addSubview(&col_date);
        root.addSubview(&sep_hdr);
        root.addSubview(&scroll_view);
        root.addSubview(&sep_btm);

        let drop_overlay = ZipoDropView::new(
            rect,
            None,
            |paths| {
                if let Some(mtm2) = MainThreadMarker::new() {
                    handle_dropped_paths(paths, mtm2);
                }
            },
            mtm,
        );
        drop_overlay.addSubview(&root);
        self.ivars().window.setContentView(Some(&drop_overlay));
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
            folders.entry(full_folder.clone()).or_insert_with(|| DisplayRow {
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
            folders.entry(full_folder.clone()).or_insert_with(|| DisplayRow {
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
