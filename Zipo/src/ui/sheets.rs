use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSApplication, NSBackingStoreType, NSBeep, NSButton, NSButtonType, NSColor,
    NSControlStateValueOff, NSControlStateValueOn, NSFont, NSImageScaling, NSImageView,
    NSPopUpButton, NSProgressIndicator, NSProgressIndicatorStyle, NSSavePanel, NSSecureTextField,
    NSSegmentStyle, NSSegmentedControl, NSTextAlignment, NSTextField, NSWindow, NSWindowDelegate,
    NSWindowStyleMask, NSWindowTitleVisibility,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSNotification, NSObject, NSObjectProtocol, NSString};

use zipo::core::archive::{compress_archive, extract_archive, suggest_output_archive_path};
use zipo::core::config::load_config;
use zipo::core::formats::{ArchiveFormat, format_bytes};
use zipo::core::i18n::current_lang;
use zipo::core::model::{
    ArchiveError, CompressOptions, CompressionLevel, EncryptionMode, ExtractMode, ExtractOptions,
    ProgressUpdate,
};
use zipo::core::safety::DEFAULT_MAX_EXTRACT_BYTES;

use crate::ui::widgets::{
    SurfaceStyle, ZipoCardView, ZipoDropView, make_label, make_push_button, sf_symbol, show_alert,
};
use crate::ui::{
    begin_background_task, dispatch_main_after, end_background_task, reveal_in_finder,
};

thread_local! {
    static ACTIVE_PROGRESS_WINDOWS: RefCell<Vec<Retained<TaskProgressWindow>>> =
        const { RefCell::new(Vec::new()) };
    static ACTIVE_COMPRESS_DIALOG: RefCell<Option<Retained<CompressDialog>>> =
        const { RefCell::new(None) };
    static ACTIVE_PASSWORD_DIALOGS: RefCell<Vec<Retained<PasswordDialog>>> =
        const { RefCell::new(Vec::new()) };
}

// ---------------------------------------------------------------------------
// 1. Determinate Progress Task Window (Extract / Compress)
// ---------------------------------------------------------------------------

pub struct ProgressWindowIvars {
    window: Retained<NSWindow>,
    status_label: Retained<NSTextField>,
    detail_label: Retained<NSTextField>,
    bar: Retained<NSProgressIndicator>,
    cancel_btn: Retained<NSButton>,
    icon_view: Retained<NSImageView>,
    cancel_flag: Arc<AtomicBool>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ProgressWindowIvars]
    pub struct TaskProgressWindow;

    unsafe impl NSObjectProtocol for TaskProgressWindow {}

    unsafe impl NSWindowDelegate for TaskProgressWindow {
        #[unsafe(method(windowWillClose:))]
        fn window_will_close(&self, _notification: &NSNotification) {
            self.ivars().cancel_flag.store(true, Ordering::SeqCst);
            let addr = (&*self.ivars().window as *const NSWindow) as usize;
            ACTIVE_PROGRESS_WINDOWS.with(|list| {
                list.borrow_mut()
                    .retain(|w| (&*w.ivars().window as *const NSWindow) as usize != addr);
            });
        }
    }

    impl TaskProgressWindow {
        #[unsafe(method(zipoCancelTask:))]
        fn act_cancel(&self, _sender: Option<&AnyObject>) {
            self.ivars().cancel_flag.store(true, Ordering::SeqCst);
            let lang = current_lang();
            self.ivars()
                .status_label
                .setStringValue(&NSString::from_str(lang.pick("正在取消…", "Cancelling…")));
            self.ivars().cancel_btn.setEnabled(false);
        }
    }
);

impl TaskProgressWindow {
    pub fn show(
        title: &str,
        symbol: &str,
        cancel_flag: Arc<AtomicBool>,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let lang = current_lang();
        let rect = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(430.0, 174.0));
        let style = NSWindowStyleMask::Titled
            | NSWindowStyleMask::Closable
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
        window.setTitle(&NSString::from_str(title));
        window.setTitlebarAppearsTransparent(true);
        window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        window.setMovableByWindowBackground(true);
        unsafe { window.setReleasedWhenClosed(false) };
        window.center();

        let root = ZipoCardView::new(rect, SurfaceStyle::Canvas, mtm);

        let win_bar_title = make_label(
            "Zipo",
            CGRect::new(CGPoint::new(80.0, 10.0), CGSize::new(270.0, 18.0)),
            &NSFont::systemFontOfSize_weight(13.0, 0.4),
            &NSColor::labelColor(),
            NSTextAlignment::Center,
            mtm,
        );
        let sep = ZipoCardView::new(
            CGRect::new(CGPoint::new(0.0, 36.0), CGSize::new(430.0, 0.5)),
            SurfaceStyle::Hairline,
            mtm,
        );

        let icon_view = NSImageView::initWithFrame(
            NSImageView::alloc(mtm),
            CGRect::new(CGPoint::new(22.0, 48.0), CGSize::new(34.0, 34.0)),
        );
        icon_view.setImageScaling(NSImageScaling::ScaleProportionallyDown);
        if let Some(img) = sf_symbol(symbol, 24.0, 0.2, Some(&NSColor::controlAccentColor())) {
            icon_view.setImage(Some(&img));
        }

        let status_label = make_label(
            title,
            CGRect::new(CGPoint::new(66.0, 46.0), CGSize::new(340.0, 20.0)),
            &NSFont::systemFontOfSize_weight(13.5, 0.35),
            &NSColor::labelColor(),
            NSTextAlignment::Left,
            mtm,
        );
        let detail_label = make_label(
            lang.pick("准备中…", "Preparing…"),
            CGRect::new(CGPoint::new(66.0, 68.0), CGSize::new(340.0, 18.0)),
            &NSFont::systemFontOfSize(11.5),
            &NSColor::secondaryLabelColor(),
            NSTextAlignment::Left,
            mtm,
        );

        let bar = NSProgressIndicator::initWithFrame(
            NSProgressIndicator::alloc(mtm),
            CGRect::new(CGPoint::new(24.0, 98.0), CGSize::new(382.0, 18.0)),
        );
        bar.setStyle(NSProgressIndicatorStyle::Bar);
        bar.setIndeterminate(false);
        bar.setMinValue(0.0);
        bar.setMaxValue(100.0);
        bar.setDoubleValue(0.0);

        let placeholder_btn = NSButton::initWithFrame(
            NSButton::alloc(mtm),
            CGRect::new(CGPoint::new(324.0, 130.0), CGSize::new(82.0, 28.0)),
        );

        let this = mtm.alloc::<Self>().set_ivars(ProgressWindowIvars {
            window: window.clone(),
            status_label: status_label.clone(),
            detail_label: detail_label.clone(),
            bar: bar.clone(),
            cancel_btn: placeholder_btn,
            icon_view: icon_view.clone(),
            cancel_flag,
        });
        let ctrl: Retained<Self> = unsafe { msg_send![super(this), init] };

        let cancel_btn = make_push_button(
            lang.pick("取消", "Cancel"),
            CGRect::new(CGPoint::new(324.0, 130.0), CGSize::new(82.0, 28.0)),
            &ctrl,
            objc2::sel!(zipoCancelTask:),
            false,
            mtm,
        );

        // Wire target/action onto the stored button
        ctrl.ivars()
            .cancel_btn
            .setTitle(&NSString::from_str(lang.pick("取消", "Cancel")));
        ctrl.ivars()
            .cancel_btn
            .setBezelStyle(objc2_app_kit::NSBezelStyle::Push);
        ctrl.ivars()
            .cancel_btn
            .setButtonType(NSButtonType::MomentaryPushIn);
        unsafe {
            ctrl.ivars().cancel_btn.setTarget(Some(&ctrl));
            ctrl.ivars()
                .cancel_btn
                .setAction(Some(objc2::sel!(zipoCancelTask:)));
        }
        let _ = cancel_btn;

        root.addSubview(&win_bar_title);
        root.addSubview(&sep);
        root.addSubview(&icon_view);
        root.addSubview(&status_label);
        root.addSubview(&detail_label);
        root.addSubview(&bar);
        root.addSubview(&ctrl.ivars().cancel_btn);

        window.setContentView(Some(&root));
        let delegate_proto: &objc2::runtime::ProtocolObject<dyn NSWindowDelegate> =
            objc2::runtime::ProtocolObject::from_ref(&*ctrl);
        window.setDelegate(Some(delegate_proto));

        // Cascade concurrent progress windows so parallel tasks never stack identically
        let existing_count = ACTIVE_PROGRESS_WINDOWS.with(|list| list.borrow().len());
        if existing_count > 0 {
            let slot = (existing_count % 5) as f64;
            let mut f = window.frame();
            f.origin.x += slot * 26.0;
            f.origin.y -= slot * 28.0;
            window.setFrameOrigin(f.origin);
        }
        window.makeKeyAndOrderFront(None);

        ACTIVE_PROGRESS_WINDOWS.with(|list| list.borrow_mut().push(ctrl.clone()));
        ctrl
    }

    pub fn update(&self, update: &ProgressUpdate) {
        let pct = (update.fraction() * 100.0).clamp(0.0, 100.0);
        self.ivars().bar.setDoubleValue(pct);
        let detail = if !update.current_item.is_empty() {
            if update.total_bytes > 0 {
                format!(
                    "{:.0}% · {} ({} / {})",
                    pct,
                    update.current_item,
                    format_bytes(update.completed_bytes),
                    format_bytes(update.total_bytes)
                )
            } else {
                format!("{:.0}% · {}", pct, update.current_item)
            }
        } else {
            format!("{pct:.0}%")
        };
        self.ivars()
            .detail_label
            .setStringValue(&NSString::from_str(&detail));
    }

    pub fn finish_success(&self, summary: &str) {
        self.ivars().bar.setDoubleValue(100.0);
        self.ivars()
            .status_label
            .setStringValue(&NSString::from_str(summary));
        self.ivars().cancel_btn.setHidden(true);
        if let Some(img) = sf_symbol(
            "checkmark.circle.fill",
            26.0,
            0.25,
            Some(&NSColor::systemGreenColor()),
        ) {
            self.ivars().icon_view.setImage(Some(&img));
        }
        let ptr_addr = (&*self.ivars().window as *const NSWindow) as usize;
        dispatch_main_after(900, move || {
            close_progress_window_by_addr(ptr_addr);
        });
    }
}

fn close_progress_window_by_addr(addr: usize) {
    ACTIVE_PROGRESS_WINDOWS.with(|list| {
        let mut guard = list.borrow_mut();
        if let Some(pos) = guard
            .iter()
            .position(|w| (&*w.ivars().window as *const NSWindow) as usize == addr)
        {
            let w = guard.remove(pos);
            w.ivars().window.close();
        }
    });
}

// ---------------------------------------------------------------------------
// 2. Password Prompt Dialog (for Encrypted ZIP / 7z / RAR)
// ---------------------------------------------------------------------------

type PasswordSubmitCallback = Box<dyn FnOnce(String)>;

pub struct PasswordDialogIvars {
    archive_key: String,
    window: Retained<NSWindow>,
    secure_field: Retained<NSSecureTextField>,
    plain_field: Retained<NSTextField>,
    error_label: Retained<NSTextField>,
    showing_plain: Cell<bool>,
    on_submit: RefCell<Option<PasswordSubmitCallback>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = PasswordDialogIvars]
    pub struct PasswordDialog;

    unsafe impl NSObjectProtocol for PasswordDialog {}

    unsafe impl NSWindowDelegate for PasswordDialog {
        #[unsafe(method(windowWillClose:))]
        fn window_will_close(&self, _notification: &NSNotification) {
            let _ = self.ivars().on_submit.borrow_mut().take();
            let addr = (&*self.ivars().window as *const NSWindow) as usize;
            ACTIVE_PASSWORD_DIALOGS.with(|list| {
                list.borrow_mut()
                    .retain(|d| (&*d.ivars().window as *const NSWindow) as usize != addr);
            });
        }
    }

    impl PasswordDialog {
        #[unsafe(method(zipoTogglePasswordVisible:))]
        fn act_toggle_visible(&self, _sender: Option<&AnyObject>) {
            let show = !self.ivars().showing_plain.get();
            self.ivars().showing_plain.set(show);
            if show {
                let text = self.ivars().secure_field.stringValue();
                self.ivars().plain_field.setStringValue(&text);
                self.ivars().secure_field.setHidden(true);
                self.ivars().plain_field.setHidden(false);
                self.ivars()
                    .window
                    .makeFirstResponder(Some(&self.ivars().plain_field));
            } else {
                let text = self.ivars().plain_field.stringValue();
                self.ivars().secure_field.setStringValue(&text);
                self.ivars().plain_field.setHidden(true);
                self.ivars().secure_field.setHidden(false);
                self.ivars()
                    .window
                    .makeFirstResponder(Some(&self.ivars().secure_field));
            }
        }

        #[unsafe(method(zipoConfirmPassword:))]
        fn act_confirm(&self, _sender: Option<&AnyObject>) {
            let pw = if self.ivars().showing_plain.get() {
                self.ivars().plain_field.stringValue().to_string()
            } else {
                self.ivars().secure_field.stringValue().to_string()
            };
            if pw.is_empty() {
                NSBeep();
                let lang = current_lang();
                self.ivars().error_label.setStringValue(&NSString::from_str(
                    lang.pick("请输入密码", "Please enter a password"),
                ));
                return;
            }
            let cb = self.ivars().on_submit.borrow_mut().take();
            // Run callback BEFORE closing this window so zero-residency never terminates the app
            // between dismissing PasswordDialog and presenting the next TaskProgressWindow.
            begin_background_task();
            if let Some(cb) = cb {
                cb(pw);
            }
            self.close_self();
            end_background_task();
        }

        #[unsafe(method(zipoCancelPassword:))]
        fn act_cancel(&self, _sender: Option<&AnyObject>) {
            let _ = self.ivars().on_submit.borrow_mut().take();
            self.close_self();
        }
    }
);

impl PasswordDialog {
    pub fn show(
        archive_name: &str,
        error_hint: Option<&str>,
        mtm: MainThreadMarker,
        on_submit: impl FnOnce(String) + 'static,
    ) {
        // Deduplicate password prompts per archive so duplicate alerts never stack
        let existing = ACTIVE_PASSWORD_DIALOGS.with(|list| {
            list.borrow()
                .iter()
                .find(|d| d.ivars().archive_key == archive_name)
                .cloned()
        });
        if let Some(dialog) = existing {
            if let Some(hint) = error_hint {
                NSBeep();
                dialog
                    .ivars()
                    .error_label
                    .setStringValue(&NSString::from_str(hint));
                dialog
                    .ivars()
                    .secure_field
                    .setStringValue(&NSString::from_str(""));
                dialog
                    .ivars()
                    .plain_field
                    .setStringValue(&NSString::from_str(""));
            }
            *dialog.ivars().on_submit.borrow_mut() = Some(Box::new(on_submit));
            dialog.ivars().window.makeKeyAndOrderFront(None);
            #[allow(deprecated)]
            NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
            return;
        }

        if error_hint.is_some() {
            NSBeep();
        }

        let lang = current_lang();
        let rect = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(410.0, 214.0));
        let style = NSWindowStyleMask::Titled
            | NSWindowStyleMask::Closable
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
        window.setTitle(&NSString::from_str(
            lang.pick("输入归档密码", "Enter Archive Password"),
        ));
        window.setTitlebarAppearsTransparent(true);
        window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        window.setMovableByWindowBackground(true);
        unsafe { window.setReleasedWhenClosed(false) };
        window.center();

        let root = ZipoCardView::new(rect, SurfaceStyle::Canvas, mtm);

        let win_bar_title = make_label(
            lang.pick("输入归档密码", "Enter Archive Password"),
            CGRect::new(CGPoint::new(80.0, 10.0), CGSize::new(250.0, 18.0)),
            &NSFont::systemFontOfSize_weight(13.0, 0.4),
            &NSColor::labelColor(),
            NSTextAlignment::Center,
            mtm,
        );
        let sep = ZipoCardView::new(
            CGRect::new(CGPoint::new(0.0, 36.0), CGSize::new(410.0, 0.5)),
            SurfaceStyle::Hairline,
            mtm,
        );

        let lock_icon = NSImageView::initWithFrame(
            NSImageView::alloc(mtm),
            CGRect::new(CGPoint::new(22.0, 48.0), CGSize::new(30.0, 30.0)),
        );
        lock_icon.setImageScaling(NSImageScaling::ScaleProportionallyDown);
        if let Some(img) = sf_symbol(
            "lock.shield.fill",
            24.0,
            0.2,
            Some(&NSColor::systemOrangeColor()),
        ) {
            lock_icon.setImage(Some(&img));
        }

        let title = make_label(
            lang.pick("此压缩包已加密", "This Archive Is Encrypted"),
            CGRect::new(CGPoint::new(62.0, 46.0), CGSize::new(324.0, 20.0)),
            &NSFont::systemFontOfSize_weight(13.5, 0.4),
            &NSColor::labelColor(),
            NSTextAlignment::Left,
            mtm,
        );
        let subtitle = make_label(
            archive_name,
            CGRect::new(CGPoint::new(62.0, 68.0), CGSize::new(324.0, 18.0)),
            &NSFont::systemFontOfSize(11.5),
            &NSColor::secondaryLabelColor(),
            NSTextAlignment::Left,
            mtm,
        );

        let field_rect = CGRect::new(CGPoint::new(24.0, 98.0), CGSize::new(302.0, 28.0));
        let secure_field =
            NSSecureTextField::initWithFrame(NSSecureTextField::alloc(mtm), field_rect);
        secure_field.setPlaceholderString(Some(&NSString::from_str(
            lang.pick("输入密码…", "Enter password…"),
        )));
        let plain_field = NSTextField::initWithFrame(NSTextField::alloc(mtm), field_rect);
        plain_field.setPlaceholderString(Some(&NSString::from_str(
            lang.pick("输入密码…", "Enter password…"),
        )));
        plain_field.setHidden(true);

        let error_label = make_label(
            error_hint.unwrap_or(""),
            CGRect::new(CGPoint::new(24.0, 132.0), CGSize::new(362.0, 20.0)),
            &NSFont::systemFontOfSize_weight(12.0, 0.35),
            &NSColor::systemRedColor(),
            NSTextAlignment::Left,
            mtm,
        );

        let this = mtm.alloc::<Self>().set_ivars(PasswordDialogIvars {
            archive_key: archive_name.to_string(),
            window: window.clone(),
            secure_field: secure_field.clone(),
            plain_field: plain_field.clone(),
            error_label: error_label.clone(),
            showing_plain: Cell::new(false),
            on_submit: RefCell::new(Some(Box::new(on_submit))),
        });
        let ctrl: Retained<Self> = unsafe { msg_send![super(this), init] };
        let delegate_proto: &objc2::runtime::ProtocolObject<dyn NSWindowDelegate> =
            objc2::runtime::ProtocolObject::from_ref(&*ctrl);
        window.setDelegate(Some(delegate_proto));

        let toggle_btn = make_push_button(
            lang.pick("显示", "Show"),
            CGRect::new(CGPoint::new(332.0, 98.0), CGSize::new(54.0, 28.0)),
            &ctrl,
            objc2::sel!(zipoTogglePasswordVisible:),
            false,
            mtm,
        );
        let cancel_btn = make_push_button(
            lang.pick("取消", "Cancel"),
            CGRect::new(CGPoint::new(216.0, 166.0), CGSize::new(80.0, 30.0)),
            &ctrl,
            objc2::sel!(zipoCancelPassword:),
            false,
            mtm,
        );
        let ok_btn = make_push_button(
            lang.pick("解锁", "Unlock"),
            CGRect::new(CGPoint::new(304.0, 166.0), CGSize::new(82.0, 30.0)),
            &ctrl,
            objc2::sel!(zipoConfirmPassword:),
            true,
            mtm,
        );

        root.addSubview(&win_bar_title);
        root.addSubview(&sep);
        root.addSubview(&lock_icon);
        root.addSubview(&title);
        root.addSubview(&subtitle);
        root.addSubview(&secure_field);
        root.addSubview(&plain_field);
        root.addSubview(&toggle_btn);
        root.addSubview(&error_label);
        root.addSubview(&cancel_btn);
        root.addSubview(&ok_btn);

        window.setContentView(Some(&root));
        window.makeFirstResponder(Some(&secure_field));
        window.makeKeyAndOrderFront(None);
        #[allow(deprecated)]
        NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);

        ACTIVE_PASSWORD_DIALOGS.with(|list| list.borrow_mut().push(ctrl));
    }

    fn close_self(&self) {
        let addr = (&*self.ivars().window as *const NSWindow) as usize;
        self.ivars().window.close();
        ACTIVE_PASSWORD_DIALOGS.with(|list| {
            list.borrow_mut()
                .retain(|d| (&*d.ivars().window as *const NSWindow) as usize != addr);
        });
    }
}

// ---------------------------------------------------------------------------
// 3. Compress Options Dialog (with AES-256 Encryption & 7z Header Encryption)
// ---------------------------------------------------------------------------

pub struct CompressDialogIvars {
    window: Retained<NSWindow>,
    sources: RefCell<Vec<PathBuf>>,
    subheader_label: Retained<NSTextField>,
    output_path: RefCell<PathBuf>,
    format_popup: Retained<NSPopUpButton>,
    level_seg: Retained<NSSegmentedControl>,
    pw_field: Retained<NSSecureTextField>,
    pw_confirm_field: Retained<NSSecureTextField>,
    pw_plain_field: Retained<NSTextField>,
    pw_confirm_plain_field: Retained<NSTextField>,
    showing_pw: Cell<bool>,
    encrypt_headers_chk: Retained<NSButton>,
    exclude_junk_chk: Retained<NSButton>,
    output_label: Retained<NSTextField>,
    enc_hint_label: Retained<NSTextField>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = CompressDialogIvars]
    pub struct CompressDialog;

    unsafe impl NSObjectProtocol for CompressDialog {}

    unsafe impl NSWindowDelegate for CompressDialog {
        #[unsafe(method(windowWillClose:))]
        fn window_will_close(&self, _notification: &NSNotification) {
            ACTIVE_COMPRESS_DIALOG.with(|slot| {
                let is_self = slot
                    .borrow()
                    .as_ref()
                    .is_some_and(|d| {
                        std::ptr::eq(&*d.ivars().window, &*self.ivars().window)
                    });
                if is_self {
                    *slot.borrow_mut() = None;
                }
            });
        }
    }

    impl CompressDialog {
        #[unsafe(method(zipoFormatChanged:))]
        fn act_format_changed(&self, _sender: Option<&AnyObject>) {
            let fmt = self.selected_format();
            let current = self.ivars().output_path.borrow().clone();
            let parent = current.parent().unwrap_or_else(|| Path::new("."));
            let stem = ArchiveFormat::strip_archive_extension(&current);
            let updated = parent.join(format!("{stem}.{}", fmt.extension()));
            *self.ivars().output_path.borrow_mut() = updated.clone();
            self.ivars()
                .output_label
                .setStringValue(&NSString::from_str(&updated.to_string_lossy()));
            self.sync_encryption_controls();
        }

        #[unsafe(method(zipoToggleCompressPw:))]
        fn act_toggle_pw(&self, _sender: Option<&AnyObject>) {
            let show = !self.ivars().showing_pw.get();
            self.ivars().showing_pw.set(show);
            if show {
                self.ivars()
                    .pw_plain_field
                    .setStringValue(&self.ivars().pw_field.stringValue());
                self.ivars()
                    .pw_confirm_plain_field
                    .setStringValue(&self.ivars().pw_confirm_field.stringValue());
                self.ivars().pw_field.setHidden(true);
                self.ivars().pw_confirm_field.setHidden(true);
                self.ivars().pw_plain_field.setHidden(false);
                self.ivars().pw_confirm_plain_field.setHidden(false);
            } else {
                self.ivars()
                    .pw_field
                    .setStringValue(&self.ivars().pw_plain_field.stringValue());
                self.ivars()
                    .pw_confirm_field
                    .setStringValue(&self.ivars().pw_confirm_plain_field.stringValue());
                self.ivars().pw_plain_field.setHidden(true);
                self.ivars().pw_confirm_plain_field.setHidden(true);
                self.ivars().pw_field.setHidden(false);
                self.ivars().pw_confirm_field.setHidden(false);
            }
        }

        #[unsafe(method(zipoBrowseOutput:))]
        fn act_browse_output(&self, _sender: Option<&AnyObject>) {
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            let panel = NSSavePanel::savePanel(mtm);
            let cur = self.ivars().output_path.borrow().clone();
            if let Some(name) = cur.file_name() {
                panel.setNameFieldStringValue(&NSString::from_str(&name.to_string_lossy()));
            }
            if let Some(parent) = cur.parent() {
                let url = objc2_foundation::NSURL::fileURLWithPath(&NSString::from_str(
                    &parent.to_string_lossy(),
                ));
                panel.setDirectoryURL(Some(&url));
            }
            if panel.runModal() == objc2_app_kit::NSModalResponseOK
                && let Some(url) = panel.URL()
                && let Some(path) = url.path()
            {
                let pb = PathBuf::from(path.to_string());
                *self.ivars().output_path.borrow_mut() = pb.clone();
                self.ivars()
                    .output_label
                    .setStringValue(&NSString::from_str(&pb.to_string_lossy()));
            }
        }

        #[unsafe(method(zipoStartCompress:))]
        fn act_start(&self, _sender: Option<&AnyObject>) {
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            let lang = current_lang();
            let fmt = self.selected_format();
            let (pw, pw_confirm) = if self.ivars().showing_pw.get() {
                (
                    self.ivars().pw_plain_field.stringValue().to_string(),
                    self.ivars().pw_confirm_plain_field.stringValue().to_string(),
                )
            } else {
                (
                    self.ivars().pw_field.stringValue().to_string(),
                    self.ivars().pw_confirm_field.stringValue().to_string(),
                )
            };

            let password = if fmt.can_encrypt() && !pw.is_empty() {
                if pw != pw_confirm {
                    show_alert(
                        Some(&self.ivars().window),
                        lang.pick("两次输入的密码不一致", "Passwords Do Not Match"),
                        lang.pick("请确认加密密码和确认密码完全相同。", "Please make sure both password fields match."),
                        true,
                        mtm,
                    );
                    return;
                }
                Some(pw)
            } else {
                None
            };

            let encryption = if password.is_some() {
                EncryptionMode::Aes256
            } else {
                EncryptionMode::None
            };
            let encrypt_headers = fmt.can_encrypt_headers()
                && password.is_some()
                && self.ivars().encrypt_headers_chk.state() == NSControlStateValueOn;
            let exclude_macos_metadata =
                self.ivars().exclude_junk_chk.state() == NSControlStateValueOn;

            let level = match self.ivars().level_seg.selectedSegment() {
                0 => CompressionLevel::Store,
                1 => CompressionLevel::Fast,
                3 => CompressionLevel::Maximum,
                _ => CompressionLevel::Normal,
            };

            let opts = CompressOptions {
                sources: self.ivars().sources.borrow().clone(),
                output_path: self.ivars().output_path.borrow().clone(),
                format: fmt,
                level,
                encryption,
                password,
                encrypt_headers,
                exclude_macos_metadata,
            };

            self.close_self();
            run_compress_with_progress(opts, mtm);
        }

        #[unsafe(method(zipoCancelCompress:))]
        fn act_cancel(&self, _sender: Option<&AnyObject>) {
            self.close_self();
        }
    }
);

impl CompressDialog {
    pub fn show(sources: Vec<PathBuf>, mtm: MainThreadMarker) {
        if sources.is_empty() {
            return;
        }

        // Strictly singleton: reuse & focus existing Create Archive dialog instead of stacking duplicates
        let existing = ACTIVE_COMPRESS_DIALOG.with(|slot| slot.borrow().clone());
        if let Some(dialog) = existing {
            dialog.replace_sources(sources);
            dialog.ivars().window.makeKeyAndOrderFront(None);
            return;
        }

        let lang = current_lang();
        let cfg = load_config().ok().flatten().unwrap_or_default();
        let default_fmt = if cfg.default_format.can_create() {
            cfg.default_format
        } else {
            ArchiveFormat::Zip
        };
        let initial_output = suggest_output_archive_path(&sources, default_fmt);

        let rect = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(520.0, 426.0));
        let style = NSWindowStyleMask::Titled
            | NSWindowStyleMask::Closable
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
        window.setTitle(&NSString::from_str(
            lang.pick("新建压缩包", "Create Archive"),
        ));
        window.setTitlebarAppearsTransparent(true);
        window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        window.setMovableByWindowBackground(true);
        unsafe { window.setReleasedWhenClosed(false) };
        window.center();

        let root = ZipoCardView::new(rect, SurfaceStyle::Canvas, mtm);

        // Centered native window-level title aligned with macOS traffic lights (y = 10)
        let header = make_label(
            lang.pick("新建压缩包", "Create Archive"),
            CGRect::new(CGPoint::new(90.0, 10.0), CGSize::new(340.0, 20.0)),
            &NSFont::systemFontOfSize_weight(13.5, 0.45),
            &NSColor::labelColor(),
            NSTextAlignment::Center,
            mtm,
        );
        let title_sep = ZipoCardView::new(
            CGRect::new(CGPoint::new(0.0, 38.0), CGSize::new(520.0, 0.5)),
            SurfaceStyle::Hairline,
            mtm,
        );
        let src_desc = format_sources_summary(&sources, lang);
        let subheader = make_label(
            &src_desc,
            CGRect::new(CGPoint::new(24.0, 50.0), CGSize::new(472.0, 18.0)),
            &NSFont::systemFontOfSize(12.0),
            &NSColor::secondaryLabelColor(),
            NSTextAlignment::Left,
            mtm,
        );

        let card = ZipoCardView::new(
            CGRect::new(CGPoint::new(20.0, 76.0), CGSize::new(480.0, 286.0)),
            SurfaceStyle::Card,
            mtm,
        );

        let fmt_lbl = make_label(
            lang.pick("归档格式", "Format"),
            CGRect::new(CGPoint::new(16.0, 18.0), CGSize::new(100.0, 20.0)),
            &NSFont::systemFontOfSize_weight(12.5, 0.2),
            &NSColor::labelColor(),
            NSTextAlignment::Left,
            mtm,
        );
        let format_popup = NSPopUpButton::initWithFrame_pullsDown(
            NSPopUpButton::alloc(mtm),
            CGRect::new(CGPoint::new(124.0, 14.0), CGSize::new(336.0, 26.0)),
            false,
        );
        let mut selected_idx = 0usize;
        for (i, fmt) in ArchiveFormat::CREATABLE.iter().enumerate() {
            let label = match fmt {
                ArchiveFormat::Zip => lang.pick(
                    "ZIP（通用 · 支持 AES-256 加密）",
                    "ZIP (Universal · AES-256)",
                ),
                ArchiveFormat::SevenZ => lang.pick(
                    "7z（高压缩率 · AES-256 + 隐藏文件名）",
                    "7z (High Ratio · AES-256 + Hide Names)",
                ),
                ArchiveFormat::TarGz => "TAR.GZ (Gzip)",
                ArchiveFormat::TarZst => "TAR.ZST (Zstandard)",
                ArchiveFormat::TarXz => "TAR.XZ (LZMA2)",
                ArchiveFormat::TarBz2 => "TAR.BZ2 (Bzip2)",
                ArchiveFormat::Tar => "TAR (Uncompressed)",
                _ => fmt.display_name(),
            };
            format_popup.addItemWithTitle(&NSString::from_str(label));
            if *fmt == default_fmt {
                selected_idx = i;
            }
        }
        format_popup.selectItemAtIndex(selected_idx as isize);

        let level_lbl = make_label(
            lang.pick("压缩等级", "Level"),
            CGRect::new(CGPoint::new(16.0, 54.0), CGSize::new(100.0, 20.0)),
            &NSFont::systemFontOfSize_weight(12.5, 0.2),
            &NSColor::labelColor(),
            NSTextAlignment::Left,
            mtm,
        );
        let level_seg = NSSegmentedControl::initWithFrame(
            NSSegmentedControl::alloc(mtm),
            CGRect::new(CGPoint::new(124.0, 50.0), CGSize::new(336.0, 26.0)),
        );
        level_seg.setSegmentStyle(NSSegmentStyle::Rounded);
        level_seg.setSegmentCount(4);
        for (i, title) in [
            lang.pick("存储", "Store"),
            lang.pick("快速", "Fast"),
            lang.pick("标准", "Normal"),
            lang.pick("极限", "Max"),
        ]
        .iter()
        .enumerate()
        {
            level_seg.setLabel_forSegment(&NSString::from_str(title), i as isize);
            level_seg.setWidth_forSegment(82.5, i as isize);
        }
        let lvl_idx = match cfg.default_level {
            CompressionLevel::Store => 0,
            CompressionLevel::Fast => 1,
            CompressionLevel::Normal => 2,
            CompressionLevel::Maximum => 3,
        };
        level_seg.setSelectedSegment(lvl_idx);

        let pw_lbl = make_label(
            lang.pick("加密密码", "Password"),
            CGRect::new(CGPoint::new(16.0, 92.0), CGSize::new(100.0, 20.0)),
            &NSFont::systemFontOfSize_weight(12.5, 0.2),
            &NSColor::labelColor(),
            NSTextAlignment::Left,
            mtm,
        );
        let pw_rect = CGRect::new(CGPoint::new(124.0, 88.0), CGSize::new(274.0, 26.0));
        let pw_field = NSSecureTextField::initWithFrame(NSSecureTextField::alloc(mtm), pw_rect);
        pw_field.setPlaceholderString(Some(&NSString::from_str(
            lang.pick("留空则不加密（AES-256）", "Optional (AES-256)"),
        )));
        let pw_plain_field = NSTextField::initWithFrame(NSTextField::alloc(mtm), pw_rect);
        pw_plain_field.setPlaceholderString(Some(&NSString::from_str(
            lang.pick("留空则不加密（AES-256）", "Optional (AES-256)"),
        )));
        pw_plain_field.setHidden(true);

        let pwc_lbl = make_label(
            lang.pick("确认密码", "Confirm"),
            CGRect::new(CGPoint::new(16.0, 126.0), CGSize::new(100.0, 20.0)),
            &NSFont::systemFontOfSize_weight(12.5, 0.2),
            &NSColor::labelColor(),
            NSTextAlignment::Left,
            mtm,
        );
        let pwc_rect = CGRect::new(CGPoint::new(124.0, 122.0), CGSize::new(274.0, 26.0));
        let pw_confirm_field =
            NSSecureTextField::initWithFrame(NSSecureTextField::alloc(mtm), pwc_rect);
        pw_confirm_field.setPlaceholderString(Some(&NSString::from_str(
            lang.pick("再次输入密码", "Re-enter password"),
        )));
        let pw_confirm_plain_field = NSTextField::initWithFrame(NSTextField::alloc(mtm), pwc_rect);
        pw_confirm_plain_field.setPlaceholderString(Some(&NSString::from_str(
            lang.pick("再次输入密码", "Re-enter password"),
        )));
        pw_confirm_plain_field.setHidden(true);

        let enc_hint_label = make_label(
            "",
            CGRect::new(CGPoint::new(124.0, 152.0), CGSize::new(336.0, 16.0)),
            &NSFont::systemFontOfSize(11.0),
            &NSColor::secondaryLabelColor(),
            NSTextAlignment::Left,
            mtm,
        );

        let encrypt_headers_chk = NSButton::initWithFrame(
            NSButton::alloc(mtm),
            CGRect::new(CGPoint::new(124.0, 174.0), CGSize::new(336.0, 22.0)),
        );
        encrypt_headers_chk.setButtonType(NSButtonType::Switch);
        encrypt_headers_chk.setTitle(&NSString::from_str(lang.pick(
            "加密文件名列表（仅 7z 格式支持）",
            "Encrypt filenames (7z only)",
        )));
        encrypt_headers_chk.setState(NSControlStateValueOn);

        let exclude_junk_chk = NSButton::initWithFrame(
            NSButton::alloc(mtm),
            CGRect::new(CGPoint::new(124.0, 202.0), CGSize::new(336.0, 22.0)),
        );
        exclude_junk_chk.setButtonType(NSButtonType::Switch);
        exclude_junk_chk.setTitle(&NSString::from_str(lang.pick(
            "自动过滤 .DS_Store 与 __MACOSX 隐藏文件",
            "Exclude .DS_Store & __MACOSX metadata",
        )));
        exclude_junk_chk.setState(if cfg.exclude_macos_metadata {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });

        let out_lbl_title = make_label(
            lang.pick("输出路径", "Output"),
            CGRect::new(CGPoint::new(16.0, 244.0), CGSize::new(100.0, 20.0)),
            &NSFont::systemFontOfSize_weight(12.5, 0.2),
            &NSColor::labelColor(),
            NSTextAlignment::Left,
            mtm,
        );
        let output_label = make_label(
            &initial_output.to_string_lossy(),
            CGRect::new(CGPoint::new(124.0, 244.0), CGSize::new(260.0, 20.0)),
            &NSFont::systemFontOfSize(11.5),
            &NSColor::secondaryLabelColor(),
            NSTextAlignment::Left,
            mtm,
        );

        let this = mtm.alloc::<Self>().set_ivars(CompressDialogIvars {
            window: window.clone(),
            sources: RefCell::new(sources),
            subheader_label: subheader.clone(),
            output_path: RefCell::new(initial_output),
            format_popup: format_popup.clone(),
            level_seg: level_seg.clone(),
            pw_field: pw_field.clone(),
            pw_confirm_field: pw_confirm_field.clone(),
            pw_plain_field: pw_plain_field.clone(),
            pw_confirm_plain_field: pw_confirm_plain_field.clone(),
            showing_pw: Cell::new(false),
            encrypt_headers_chk: encrypt_headers_chk.clone(),
            exclude_junk_chk: exclude_junk_chk.clone(),
            output_label: output_label.clone(),
            enc_hint_label: enc_hint_label.clone(),
        });
        let ctrl: Retained<Self> = unsafe { msg_send![super(this), init] };
        let delegate_proto: &objc2::runtime::ProtocolObject<dyn NSWindowDelegate> =
            objc2::runtime::ProtocolObject::from_ref(&*ctrl);
        window.setDelegate(Some(delegate_proto));

        unsafe {
            format_popup.setTarget(Some(&ctrl));
            format_popup.setAction(Some(objc2::sel!(zipoFormatChanged:)));
        }

        let toggle_pw_btn = make_push_button(
            lang.pick("显示", "Show"),
            CGRect::new(CGPoint::new(404.0, 88.0), CGSize::new(56.0, 26.0)),
            &ctrl,
            objc2::sel!(zipoToggleCompressPw:),
            false,
            mtm,
        );
        let browse_btn = make_push_button(
            lang.pick("更改…", "Change…"),
            CGRect::new(CGPoint::new(392.0, 240.0), CGSize::new(68.0, 26.0)),
            &ctrl,
            objc2::sel!(zipoBrowseOutput:),
            false,
            mtm,
        );
        let cancel_btn = make_push_button(
            lang.pick("取消", "Cancel"),
            CGRect::new(CGPoint::new(314.0, 380.0), CGSize::new(84.0, 30.0)),
            &ctrl,
            objc2::sel!(zipoCancelCompress:),
            false,
            mtm,
        );
        let start_btn = make_push_button(
            lang.pick("开始压缩", "Compress"),
            CGRect::new(CGPoint::new(406.0, 380.0), CGSize::new(94.0, 30.0)),
            &ctrl,
            objc2::sel!(zipoStartCompress:),
            true,
            mtm,
        );

        card.addSubview(&fmt_lbl);
        card.addSubview(&format_popup);
        card.addSubview(&level_lbl);
        card.addSubview(&level_seg);
        card.addSubview(&pw_lbl);
        card.addSubview(&pw_field);
        card.addSubview(&pw_plain_field);
        card.addSubview(&toggle_pw_btn);
        card.addSubview(&pwc_lbl);
        card.addSubview(&pw_confirm_field);
        card.addSubview(&pw_confirm_plain_field);
        card.addSubview(&enc_hint_label);
        card.addSubview(&encrypt_headers_chk);
        card.addSubview(&exclude_junk_chk);
        card.addSubview(&out_lbl_title);
        card.addSubview(&output_label);
        card.addSubview(&browse_btn);

        root.addSubview(&header);
        root.addSubview(&title_sep);
        root.addSubview(&subheader);
        root.addSubview(&card);
        root.addSubview(&cancel_btn);
        root.addSubview(&start_btn);

        ctrl.sync_encryption_controls();

        // Allow dropping additional files directly onto the open Create Archive dialog to append them
        let drop_wrapper = ZipoDropView::new(
            rect,
            None,
            |extra_paths| {
                ACTIVE_COMPRESS_DIALOG.with(|slot| {
                    if let Some(ref dialog) = *slot.borrow() {
                        dialog.append_sources(extra_paths);
                    }
                });
            },
            mtm,
        );
        drop_wrapper.addSubview(&root);

        window.setContentView(Some(&drop_wrapper));
        window.makeKeyAndOrderFront(None);

        ACTIVE_COMPRESS_DIALOG.with(|slot| *slot.borrow_mut() = Some(ctrl));
    }

    fn replace_sources(&self, new_sources: Vec<PathBuf>) {
        let fmt = self.selected_format();
        let next_out = suggest_output_archive_path(&new_sources, fmt);
        let summary = format_sources_summary(&new_sources, current_lang());
        *self.ivars().sources.borrow_mut() = new_sources;
        *self.ivars().output_path.borrow_mut() = next_out.clone();
        self.ivars()
            .subheader_label
            .setStringValue(&NSString::from_str(&summary));
        self.ivars()
            .output_label
            .setStringValue(&NSString::from_str(&next_out.to_string_lossy()));
    }

    fn append_sources(&self, extra: Vec<PathBuf>) {
        if extra.is_empty() {
            return;
        }
        let mut changed = false;
        {
            let mut list = self.ivars().sources.borrow_mut();
            for p in extra {
                if !list.contains(&p) {
                    list.push(p);
                    changed = true;
                }
            }
        }
        if changed {
            let snapshot = self.ivars().sources.borrow().clone();
            let fmt = self.selected_format();
            let next_out = suggest_output_archive_path(&snapshot, fmt);
            let summary = format_sources_summary(&snapshot, current_lang());
            *self.ivars().output_path.borrow_mut() = next_out.clone();
            self.ivars()
                .subheader_label
                .setStringValue(&NSString::from_str(&summary));
            self.ivars()
                .output_label
                .setStringValue(&NSString::from_str(&next_out.to_string_lossy()));
        }
    }

    fn selected_format(&self) -> ArchiveFormat {
        let idx = self.ivars().format_popup.indexOfSelectedItem().max(0) as usize;
        ArchiveFormat::CREATABLE
            .get(idx)
            .copied()
            .unwrap_or(ArchiveFormat::Zip)
    }

    fn sync_encryption_controls(&self) {
        let fmt = self.selected_format();
        let lang = current_lang();
        let can_enc = fmt.can_encrypt();
        self.ivars().pw_field.setEnabled(can_enc);
        self.ivars().pw_confirm_field.setEnabled(can_enc);
        self.ivars().pw_plain_field.setEnabled(can_enc);
        self.ivars().pw_confirm_plain_field.setEnabled(can_enc);
        self.ivars()
            .encrypt_headers_chk
            .setEnabled(fmt.can_encrypt_headers());

        let hint = if fmt == ArchiveFormat::SevenZ {
            lang.pick(
                "7z 支持 AES-256 数据加密与隐藏文件名",
                "7z supports AES-256 & encrypted filenames",
            )
        } else if fmt == ArchiveFormat::Zip {
            lang.pick(
                "ZIP 采用标准 AES-256 加密，跨平台兼容",
                "ZIP uses standard AES-256 encryption",
            )
        } else {
            lang.pick(
                "TAR 系列格式不支持密码加密",
                "TAR formats do not support password encryption",
            )
        };
        self.ivars()
            .enc_hint_label
            .setStringValue(&NSString::from_str(hint));
    }

    fn close_self(&self) {
        self.ivars().window.close();
        ACTIVE_COMPRESS_DIALOG.with(|slot| *slot.borrow_mut() = None);
    }
}

fn format_sources_summary(sources: &[PathBuf], lang: zipo::core::i18n::Lang) -> String {
    if sources.len() == 1 {
        format!(
            "{} {}（{}）",
            lang.pick("待压缩项目：", "Source:"),
            sources[0]
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default(),
            lang.pick("可继续拖入文件追加", "drop more files to append")
        )
    } else {
        match lang {
            zipo::core::i18n::Lang::Zh => {
                format!(
                    "已选择 {} 个文件/文件夹（可继续拖入文件追加）",
                    sources.len()
                )
            }
            zipo::core::i18n::Lang::En => {
                format!(
                    "{} items selected (drop more files to append)",
                    sources.len()
                )
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 4. Shared Background Task Runners (with Progress & Retry on Password Error)
// ---------------------------------------------------------------------------

pub fn run_compress_with_progress(opts: CompressOptions, mtm: MainThreadMarker) {
    let lang = current_lang();
    let cancel = Arc::new(AtomicBool::new(false));
    let file_name = opts
        .output_path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "Archive".to_string());
    let title = format!("{} {file_name}", lang.pick("正在压缩", "Compressing"));
    let progress_win = TaskProgressWindow::show(&title, "archivebox.fill", cancel.clone(), mtm);
    let win_addr = (&*progress_win.ivars().window as *const NSWindow) as usize;

    begin_background_task();
    std::thread::spawn(move || {
        let mut last_tick = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(1))
            .unwrap_or_else(std::time::Instant::now);
        let mut cb = |update: ProgressUpdate| {
            if last_tick.elapsed().as_millis() >= 60 || update.fraction() >= 1.0 {
                last_tick = std::time::Instant::now();
                DispatchQueue::main().exec_async(move || {
                    with_progress_window(win_addr, |w| w.update(&update));
                });
            }
        };

        let result = compress_archive(&opts, &cancel, &mut cb);

        DispatchQueue::main().exec_async(move || {
            let Some(mtm) = MainThreadMarker::new() else {
                end_background_task();
                return;
            };
            let lang = current_lang();
            match result {
                Ok(res) => {
                    let msg = match lang {
                        zipo::core::i18n::Lang::Zh => format!(
                            "压缩完成 · {} 个文件（{}）",
                            res.archived_files,
                            format_bytes(res.archive_bytes)
                        ),
                        zipo::core::i18n::Lang::En => format!(
                            "Compressed {} files ({})",
                            res.archived_files,
                            format_bytes(res.archive_bytes)
                        ),
                    };
                    with_progress_window(win_addr, |w| w.finish_success(&msg));
                    reveal_in_finder(&res.output_path);
                }
                Err(ArchiveError::Cancelled) => {
                    close_progress_window_by_addr(win_addr);
                }
                Err(err) => {
                    show_alert(
                        None,
                        lang.pick("压缩失败", "Compression Failed"),
                        &err.to_string(),
                        true,
                        mtm,
                    );
                    close_progress_window_by_addr(win_addr);
                }
            }
            end_background_task();
        });
    });
}

pub fn run_extract_with_progress(
    archive_path: PathBuf,
    destination_dir: PathBuf,
    mode: ExtractMode,
    password: Option<String>,
    selected_paths: Option<Vec<String>>,
    mtm: MainThreadMarker,
) {
    let lang = current_lang();
    let cfg = load_config().ok().flatten().unwrap_or_default();
    let cancel = Arc::new(AtomicBool::new(false));
    let name = archive_path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "Archive".to_string());
    let title = format!("{} {name}", lang.pick("正在解压", "Extracting"));
    let progress_win =
        TaskProgressWindow::show(&title, "tray.and.arrow.up.fill", cancel.clone(), mtm);
    let win_addr = (&*progress_win.ivars().window as *const NSWindow) as usize;

    let opts = ExtractOptions {
        archive_path: archive_path.clone(),
        destination_dir: destination_dir.clone(),
        mode,
        password,
        selected_paths: selected_paths.clone(),
        max_bytes: DEFAULT_MAX_EXTRACT_BYTES,
    };

    begin_background_task();
    std::thread::spawn(move || {
        let mut last_tick = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(1))
            .unwrap_or_else(std::time::Instant::now);
        let mut cb = |update: ProgressUpdate| {
            if last_tick.elapsed().as_millis() >= 60 || update.fraction() >= 1.0 {
                last_tick = std::time::Instant::now();
                DispatchQueue::main().exec_async(move || {
                    with_progress_window(win_addr, |w| w.update(&update));
                });
            }
        };

        let result = extract_archive(&opts, &cancel, &mut cb);

        DispatchQueue::main().exec_async(move || {
            let Some(mtm) = MainThreadMarker::new() else {
                end_background_task();
                return;
            };
            let lang = current_lang();
            match result {
                Ok(res) => {
                    let msg = match lang {
                        zipo::core::i18n::Lang::Zh => format!(
                            "解压完成 · {} 个文件（{}）",
                            res.extracted_files,
                            format_bytes(res.extracted_bytes)
                        ),
                        zipo::core::i18n::Lang::En => format!(
                            "Extracted {} files ({})",
                            res.extracted_files,
                            format_bytes(res.extracted_bytes)
                        ),
                    };
                    with_progress_window(win_addr, |w| w.finish_success(&msg));
                    if cfg.open_folder_after_extract {
                        reveal_in_finder(&res.output_dir);
                    }
                }
                Err(ArchiveError::PasswordRequired) => {
                    // Show PasswordDialog BEFORE closing progress window so zero-residency never quits
                    PasswordDialog::show(&name, None, mtm, move |pw| {
                        if let Some(mtm2) = MainThreadMarker::new() {
                            run_extract_with_progress(
                                archive_path,
                                destination_dir,
                                mode,
                                Some(pw),
                                selected_paths,
                                mtm2,
                            );
                        }
                    });
                    close_progress_window_by_addr(win_addr);
                }
                Err(ArchiveError::WrongPassword) => {
                    let err_hint = lang.pick(
                        "密码不正确，请重新输入",
                        "Incorrect password — please try again",
                    );
                    PasswordDialog::show(&name, Some(err_hint), mtm, move |pw| {
                        if let Some(mtm2) = MainThreadMarker::new() {
                            run_extract_with_progress(
                                archive_path,
                                destination_dir,
                                mode,
                                Some(pw),
                                selected_paths,
                                mtm2,
                            );
                        }
                    });
                    close_progress_window_by_addr(win_addr);
                }
                Err(ArchiveError::Cancelled) => {
                    close_progress_window_by_addr(win_addr);
                }
                Err(err) => {
                    show_alert(
                        None,
                        lang.pick("解压失败", "Extraction Failed"),
                        &err.to_string(),
                        true,
                        mtm,
                    );
                    close_progress_window_by_addr(win_addr);
                }
            }
            end_background_task();
        });
    });
}

fn with_progress_window(addr: usize, f: impl FnOnce(&TaskProgressWindow)) {
    ACTIVE_PROGRESS_WINDOWS.with(|list| {
        if let Some(w) = list
            .borrow()
            .iter()
            .find(|w| (&*w.ivars().window as *const NSWindow) as usize == addr)
        {
            f(w);
        }
    });
}
