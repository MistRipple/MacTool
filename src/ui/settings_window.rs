use std::cell::RefCell;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{define_class, msg_send, sel, DeclaredClass, MainThreadMarker, MainThreadOnly, Message};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameDarkAqua, NSBackingStoreType,
    NSBezelStyle, NSButton, NSButtonType, NSColor, NSControlStateValueOff, NSControlStateValueOn,
    NSEvent, NSFont, NSFontWeightSemibold, NSPopUpButton, NSScreen, NSTextAlignment, NSTextField,
    NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState,
    NSVisualEffectView, NSWindow, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSObject, NSObjectProtocol, NSString};
use objc2_quartz_core::{CATransaction, CATransform3D};

use crate::core::model::{AppSettings, HotCorner};
use crate::ui::{glass, tile_layer};

#[derive(Debug, Clone)]
pub enum SettingsEvent {
    SettingsChanged(AppSettings),
    RestoreHiddenApps,
    OptimizeLayout,
    UndoOptimizeLayout,
    ImportLegacyLayout,
    ExportLayout,
    ImportLayout,
    ResetLayout,
    CheckForUpdates,
    AutoCheckUpdatesChanged(bool),
    RequestClose,
}

pub struct SettingsPanelWindowIvars {
    on_escape: RefCell<Option<Box<dyn Fn()>>>,
}

define_class!(
    /// Borderless dark frosted-glass floating card window (no titlebar or traffic lights, matching
    /// Pano's expanded folder aesthetic) that accepts full key focus and closes cleanly on `Esc`.
    #[unsafe(super(NSWindow))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SettingsPanelWindowIvars]
    pub struct SettingsPanelWindow;

    unsafe impl NSObjectProtocol for SettingsPanelWindow {}

    impl SettingsPanelWindow {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            true
        }

        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main_window(&self) -> bool {
            true
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            if event.keyCode() == 53 {
                if let Some(ref cb) = *self.ivars().on_escape.borrow() {
                    cb();
                }
                return;
            }
            let _: () = unsafe { msg_send![super(self), keyDown: event] };
        }

        #[unsafe(method(cancelOperation:))]
        fn cancel_operation(&self, _sender: Option<&AnyObject>) {
            if let Some(ref cb) = *self.ivars().on_escape.borrow() {
                cb();
            }
        }
    }
);

impl SettingsPanelWindow {
    fn new<F: Fn() + 'static>(frame: CGRect, on_escape: F, mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(SettingsPanelWindowIvars {
            on_escape: RefCell::new(Some(Box::new(on_escape))),
        });
        let window: Retained<Self> = unsafe {
            msg_send![
                super(this),
                initWithContentRect: frame,
                styleMask: NSWindowStyleMask::Borderless,
                backing: NSBackingStoreType::Buffered,
                defer: false
            ]
        };
        window.setOpaque(false);
        window.setBackgroundColor(Some(&NSColor::clearColor()));
        window.setHasShadow(true);
        if let Some(dark) = NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }) {
            window.setAppearance(Some(&dark));
        }
        unsafe {
            window.setReleasedWhenClosed(false);
        }
        // Level 28 floats cleanly ABOVE Pano's Launchpad (19) and top MenuBar cover (26).
        window.setLevel(28);
        window.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );
        window
    }
}

type SettingsEventCallback = Box<dyn Fn(SettingsEvent)>;

pub struct SettingsControllerIvars {
    window: RefCell<Option<Retained<SettingsPanelWindow>>>,
    grid_popup: RefCell<Option<Retained<NSPopUpButton>>>,
    corner_popup: RefCell<Option<Retained<NSPopUpButton>>>,
    autostart_check: RefCell<Option<Retained<NSButton>>>,
    auto_update_check: RefCell<Option<Retained<NSButton>>>,
    hidden_label: RefCell<Option<Retained<NSTextField>>>,
    restore_btn: RefCell<Option<Retained<NSButton>>>,
    undo_optimize_btn: RefCell<Option<Retained<NSButton>>>,
    settings: RefCell<AppSettings>,
    on_event: RefCell<Option<SettingsEventCallback>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SettingsControllerIvars]
    pub struct SettingsWindowController;

    unsafe impl NSObjectProtocol for SettingsWindowController {}

    impl SettingsWindowController {
        #[unsafe(method(onControlChanged:))]
        fn on_control_changed(&self, _sender: Option<&AnyObject>) {
            let updated = self.read_settings_from_controls();
            *self.ivars().settings.borrow_mut() = updated.clone();
            self.emit(SettingsEvent::SettingsChanged(updated));
        }

        #[unsafe(method(onRestoreHidden:))]
        fn on_restore_hidden(&self, _sender: Option<&AnyObject>) {
            self.emit(SettingsEvent::RestoreHiddenApps);
        }

        #[unsafe(method(onOptimizeLayout:))]
        fn on_optimize_layout(&self, _sender: Option<&AnyObject>) {
            self.emit(SettingsEvent::OptimizeLayout);
        }

        #[unsafe(method(onUndoOptimize:))]
        fn on_undo_optimize(&self, _sender: Option<&AnyObject>) {
            self.emit(SettingsEvent::UndoOptimizeLayout);
        }

        #[unsafe(method(onImportLegacy:))]
        fn on_import_legacy(&self, _sender: Option<&AnyObject>) {
            self.emit(SettingsEvent::ImportLegacyLayout);
        }

        #[unsafe(method(onExportLayout:))]
        fn on_export_layout(&self, _sender: Option<&AnyObject>) {
            self.emit(SettingsEvent::ExportLayout);
        }

        #[unsafe(method(onImportLayout:))]
        fn on_import_layout(&self, _sender: Option<&AnyObject>) {
            self.emit(SettingsEvent::ImportLayout);
        }

        #[unsafe(method(onResetLayout:))]
        fn on_reset_layout(&self, _sender: Option<&AnyObject>) {
            self.emit(SettingsEvent::ResetLayout);
        }

        #[unsafe(method(onCheckForUpdates:))]
        fn on_check_for_updates(&self, _sender: Option<&AnyObject>) {
            self.emit(SettingsEvent::CheckForUpdates);
        }

        #[unsafe(method(onAutoUpdateChanged:))]
        fn on_auto_update_changed(&self, _sender: Option<&AnyObject>) {
            let enabled = self
                .ivars()
                .auto_update_check
                .borrow()
                .as_ref()
                .is_some_and(|chk| chk.state() == NSControlStateValueOn);
            self.emit(SettingsEvent::AutoCheckUpdatesChanged(enabled));
        }
    }
);

impl SettingsWindowController {
    pub fn new<F: Fn(SettingsEvent) + 'static>(
        initial: AppSettings,
        on_event: F,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(SettingsControllerIvars {
            window: RefCell::new(None),
            grid_popup: RefCell::new(None),
            corner_popup: RefCell::new(None),
            autostart_check: RefCell::new(None),
            auto_update_check: RefCell::new(None),
            hidden_label: RefCell::new(None),
            restore_btn: RefCell::new(None),
            undo_optimize_btn: RefCell::new(None),
            settings: RefCell::new(initial),
            on_event: RefCell::new(Some(Box::new(on_event))),
        });
        let controller: Retained<Self> = unsafe { msg_send![super(this), init] };
        controller.build_window(mtm);
        controller
    }

    pub fn show(
        &self,
        current: &AppSettings,
        hidden_count: usize,
        can_undo_optimize: bool,
        mtm: MainThreadMarker,
    ) {
        *self.ivars().settings.borrow_mut() = current.clone();
        self.sync_controls(current, hidden_count);
        self.update_undo_optimize(can_undo_optimize);
        self.update_auto_check_updates(crate::ui::updater_ui::load_auto_check_pref());
        if let Some(ref win) = *self.ivars().window.borrow() {
            let already_visible = win.isVisible();
            if let Some(screen) = crate::ui::screen_for_mouse(mtm).or_else(|| NSScreen::mainScreen(mtm)) {
                let sf = screen.frame();
                let wf = win.frame();
                let x = (sf.origin.x + (sf.size.width - wf.size.width) * 0.5).round();
                let y = (sf.origin.y + (sf.size.height - wf.size.height) * 0.53).round();
                win.setFrameOrigin(CGPoint::new(x, y));
            }
            if !already_visible {
                self.apply_present_frame_inner(win, 0.0);
                CATransaction::flush();
            }
            win.makeKeyAndOrderFront(None);
        }
    }

    /// Synchronizes the borderless glass card's scale & alpha at 120Hz with Pano's spring loop
    /// (`0.0` hidden .. `1.0` settled), ordering out cleanly ONLY when closing (`!opening`) and settled at `0.0`.
    pub fn set_present_progress(&self, progress: f64, opening: bool) {
        let Some(ref win) = *self.ivars().window.borrow() else {
            return;
        };
        let t = progress.clamp(0.0, 1.0);
        if !opening && t <= 0.002 {
            if win.isVisible() {
                win.orderOut(None);
            }
            self.apply_present_frame_inner(win, 0.0);
            return;
        }
        self.apply_present_frame_inner(win, t);
        if opening && !win.isVisible() {
            win.makeKeyAndOrderFront(None);
        }
    }

    fn apply_present_frame_inner(&self, win: &SettingsPanelWindow, t: f64) {
        // Unified Plan A restrained bloom (`0.95 -> 1.0`, zero overshoot, exact identity at rest)
        let alpha = (t * t * (3.0 - 2.0 * t)).clamp(0.0, 1.0);
        win.setAlphaValue(if alpha > 0.998 { 1.0 } else { alpha });
        if let Some(content) = win.contentView()
            && let Some(layer) = content.layer() {
                let b = layer.bounds();
                let cx = b.size.width * 0.5;
                let cy = b.size.height * 0.5;
                let s = 0.95 + 0.05 * t;
                let xform = if (s - 1.0).abs() < 0.0005 {
                    CATransform3D::new_scale(1.0, 1.0, 1.0)
                } else {
                    CATransform3D::new_translation(-cx, -cy, 0.0)
                        .concat(CATransform3D::new_scale(s, s, 1.0))
                        .concat(CATransform3D::new_translation(cx, cy, 0.0))
                };
                CATransaction::begin();
                CATransaction::setDisableActions(true);
                layer.setTransform(xform);
                CATransaction::commit();
            }
    }

    pub fn close(&self) {
        if let Some(ref win) = *self.ivars().window.borrow() {
            win.orderOut(None);
        }
    }

    /// Synchronizes Settings window controls when settings are changed externally (e.g. via right-click menu).
    pub fn sync_from_external(&self, current: &AppSettings, hidden_count: usize) {
        *self.ivars().settings.borrow_mut() = current.clone();
        self.sync_controls(current, hidden_count);
    }

    pub fn is_visible(&self) -> bool {
        self.ivars()
            .window
            .borrow()
            .as_ref()
            .is_some_and(|w| w.isVisible())
    }

    pub fn window(&self) -> Option<Retained<NSWindow>> {
        self.ivars()
            .window
            .borrow()
            .as_ref()
            .map(|w| Retained::into_super(w.clone()))
    }

    pub fn update_hidden_count(&self, hidden_count: usize) {
        if let Some(ref lbl) = *self.ivars().hidden_label.borrow() {
            let text = if hidden_count == 0 {
                "当前无隐藏应用".to_string()
            } else {
                format!("已隐藏 {hidden_count} 个应用")
            };
            lbl.setStringValue(&NSString::from_str(&text));
        }
        if let Some(ref btn) = *self.ivars().restore_btn.borrow() {
            btn.setEnabled(hidden_count > 0);
        }
    }

    pub fn update_undo_optimize(&self, can_undo: bool) {
        if let Some(ref btn) = *self.ivars().undo_optimize_btn.borrow() {
            btn.setEnabled(can_undo);
        }
    }

    pub fn update_auto_check_updates(&self, enabled: bool) {
        if let Some(ref chk) = *self.ivars().auto_update_check.borrow() {
            chk.setState(if enabled {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
        }
    }

    fn emit(&self, ev: SettingsEvent) {
        if let Some(ref cb) = *self.ivars().on_event.borrow() {
            cb(ev);
        }
    }

    fn build_window(&self, mtm: MainThreadMarker) {
        let w = 452.0;
        let h = 420.0;
        let rect = CGRect::new(CGPoint::new(300.0, 300.0), CGSize::new(w, h));
        let ctrl_for_esc: Retained<SettingsWindowController> = self.retain();
        let window = SettingsPanelWindow::new(
            rect,
            move || {
                ctrl_for_esc.emit(SettingsEvent::RequestClose);
            },
            mtm,
        );

        let content = NSVisualEffectView::initWithFrame(
            NSVisualEffectView::alloc(mtm),
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w, h)),
        );
        // Dark frosted glass card matching Pano's expanded folder aesthetic (zero traffic lights).
        // `setMaskImage` clips WindowServer's behind-window blur & drop shadow to the exact rounded corners.
        let corner_radius = 24.0;
        content.setMaterial(NSVisualEffectMaterial::HUDWindow);
        content.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        content.setState(NSVisualEffectState::Active);
        if let Some(mask) = glass::rounded_mask_image(w, h, corner_radius) {
            content.setMaskImage(Some(&mask));
        }
        content.setWantsLayer(true);
        if let Some(layer) = content.layer() {
            layer.setCornerRadius(corner_radius);
            layer.setMasksToBounds(true);
            layer.setBorderWidth(1.0);
            layer.setBorderColor(Some(&tile_layer::rgba_cgcolor(1.0, 1.0, 1.0, 0.22)));
        }

        // Clean centered modal title at top (like expanded folder panel header, zero window chrome)
        let title = NSTextField::labelWithString(&NSString::from_str("偏好设置"), mtm);
        title.setFrame(CGRect::new(
            CGPoint::new(24.0, h - 42.0),
            CGSize::new(w - 48.0, 22.0),
        ));
        title.setFont(Some(&NSFont::systemFontOfSize_weight(15.5, unsafe {
            NSFontWeightSemibold
        })));
        title.setTextColor(Some(&NSColor::labelColor()));
        title.setAlignment(NSTextAlignment::Center);
        content.addSubview(&title);

        // Symmetric macOS HIG two-column grid (26pt outer margins on BOTH left and right)
        // with every row aligned to its exact horizontal centerline `cy`.
        let margin_x = 26.0;
        let label_x = margin_x;
        let label_w = 88.0;
        let ctrl_x = label_x + label_w + 10.0; // 124.0
        let ctrl_w = w - ctrl_x - margin_x;    // 302.0 (flush right at 426.0 = w - 26.0)

        // Row 1: Grid density
        let cy1 = 346.0;
        add_label(&content, "网格布局：", CGRect::new(CGPoint::new(label_x, cy1 - 8.5), CGSize::new(label_w, 17.0)), mtm);
        let grid_popup = make_popup(
            CGRect::new(CGPoint::new(ctrl_x, cy1 - 13.0), CGSize::new(ctrl_w, 26.0)),
            &["6 × 4（大图标）", "7 × 5（经典默认）", "8 × 5（宽屏推荐）", "8 × 6（高密度）"],
            self,
            sel!(onControlChanged:),
            mtm,
        );
        content.addSubview(&grid_popup);
        *self.ivars().grid_popup.borrow_mut() = Some(grid_popup);

        // Row 2: Multi-monitor Hot Corner activation
        let cy_corner = 310.0;
        add_label(&content, "屏幕触发角：", CGRect::new(CGPoint::new(label_x, cy_corner - 8.5), CGSize::new(label_w, 17.0)), mtm);
        let corner_popup = make_popup(
            CGRect::new(CGPoint::new(ctrl_x, cy_corner - 13.0), CGSize::new(ctrl_w, 26.0)),
            &["关闭", "左上角", "右上角", "左下角", "右下角"],
            self,
            sel!(onControlChanged:),
            mtm,
        );
        content.addSubview(&corner_popup);
        *self.ivars().corner_popup.borrow_mut() = Some(corner_popup);

        // Row 3: Login auto-start resident daemon
        let cy2 = 274.0;
        add_label(&content, "启动方式：", CGRect::new(CGPoint::new(label_x, cy2 - 8.5), CGSize::new(label_w, 17.0)), mtm);
        let auto_chk = NSButton::initWithFrame(
            NSButton::alloc(mtm),
            CGRect::new(CGPoint::new(ctrl_x, cy2 - 10.0), CGSize::new(ctrl_w, 20.0)),
        );
        auto_chk.setButtonType(NSButtonType::Switch);
        auto_chk.setTitle(&NSString::from_str("登录时自动后台常驻（开机自启）"));
        unsafe {
            auto_chk.setTarget(Some(self));
            auto_chk.setAction(Some(sel!(onControlChanged:)));
        }
        content.addSubview(&auto_chk);
        *self.ivars().autostart_check.borrow_mut() = Some(auto_chk);

        // Balanced divider line (exact midpoint between Row 3 and Row 4)
        let sep = NSView::initWithFrame(
            NSView::alloc(mtm),
            CGRect::new(CGPoint::new(margin_x, 248.0), CGSize::new(w - margin_x * 2.0, 1.0)),
        );
        sep.setWantsLayer(true);
        if let Some(layer) = sep.layer() {
            layer.setBackgroundColor(Some(&tile_layer::rgba_cgcolor(1.0, 1.0, 1.0, 0.14)));
        }
        content.addSubview(&sep);

        // Row 4: Hidden apps
        let cy3 = 222.0;
        add_label(&content, "隐藏应用：", CGRect::new(CGPoint::new(label_x, cy3 - 8.5), CGSize::new(label_w, 17.0)), mtm);
        let restore_w = 96.0;
        let hidden_lbl = NSTextField::labelWithString(&NSString::from_str("当前无隐藏应用"), mtm);
        hidden_lbl.setFrame(CGRect::new(
            CGPoint::new(ctrl_x, cy3 - 8.5),
            CGSize::new(ctrl_w - restore_w - 12.0, 17.0),
        ));
        hidden_lbl.setTextColor(Some(&NSColor::secondaryLabelColor()));
        content.addSubview(&hidden_lbl);
        *self.ivars().hidden_label.borrow_mut() = Some(hidden_lbl);

        let restore_btn = make_push_button(
            "全部恢复",
            CGRect::new(
                CGPoint::new(ctrl_x + ctrl_w - restore_w, cy3 - 14.0),
                CGSize::new(restore_w, 28.0),
            ),
            self,
            sel!(onRestoreHidden:),
            mtm,
        );
        content.addSubview(&restore_btn);
        *self.ivars().restore_btn.borrow_mut() = Some(restore_btn);

        // Row 5: One-click smart layout optimization + reversible 1-step Undo
        let cy4 = 182.0;
        add_label(&content, "布局管理：", CGRect::new(CGPoint::new(label_x, cy4 - 8.5), CGSize::new(label_w, 17.0)), mtm);
        let undo_w = 92.0;
        let opt_gap = 8.0;
        let opt_w = ctrl_w - undo_w - opt_gap;
        let optimize_btn = make_push_button(
            "一键优化排版…",
            CGRect::new(CGPoint::new(ctrl_x, cy4 - 14.0), CGSize::new(opt_w, 28.0)),
            self,
            sel!(onOptimizeLayout:),
            mtm,
        );
        let undo_btn = make_push_button(
            "撤销整理",
            CGRect::new(
                CGPoint::new(ctrl_x + opt_w + opt_gap, cy4 - 14.0),
                CGSize::new(undo_w, 28.0),
            ),
            self,
            sel!(onUndoOptimize:),
            mtm,
        );
        undo_btn.setEnabled(false);
        content.addSubview(&optimize_btn);
        content.addSubview(&undo_btn);
        *self.ivars().undo_optimize_btn.borrow_mut() = Some(undo_btn);

        // Row 6: Import legacy macOS Launchpad layout
        let cy5 = 146.0;
        let legacy_btn = make_push_button(
            "导入 macOS 原版启动台布局…",
            CGRect::new(CGPoint::new(ctrl_x, cy5 - 14.0), CGSize::new(ctrl_w, 28.0)),
            self,
            sel!(onImportLegacy:),
            mtm,
        );
        content.addSubview(&legacy_btn);

        // Row 7: Three equal buttons flush-aligned with `ctrl_x .. ctrl_x + ctrl_w`
        let cy6 = 110.0;
        let gap = 8.0;
        let b1_w = 95.0;
        let b2_w = 96.0;
        let b3_w = ctrl_w - b1_w - b2_w - gap * 2.0; // 95.0
        let export_btn = make_push_button(
            "导出备份…",
            CGRect::new(CGPoint::new(ctrl_x, cy6 - 14.0), CGSize::new(b1_w, 28.0)),
            self,
            sel!(onExportLayout:),
            mtm,
        );
        let import_btn = make_push_button(
            "导入备份…",
            CGRect::new(CGPoint::new(ctrl_x + b1_w + gap, cy6 - 14.0), CGSize::new(b2_w, 28.0)),
            self,
            sel!(onImportLayout:),
            mtm,
        );
        let reset_btn = make_push_button(
            "恢复默认…",
            CGRect::new(
                CGPoint::new(ctrl_x + b1_w + gap + b2_w + gap, cy6 - 14.0),
                CGSize::new(b3_w, 28.0),
            ),
            self,
            sel!(onResetLayout:),
            mtm,
        );
        content.addSubview(&export_btn);
        content.addSubview(&import_btn);
        content.addSubview(&reset_btn);

        // Divider above Software Update row
        let sep2 = NSView::initWithFrame(
            NSView::alloc(mtm),
            CGRect::new(CGPoint::new(margin_x, 84.0), CGSize::new(w - margin_x * 2.0, 1.0)),
        );
        sep2.setWantsLayer(true);
        if let Some(layer) = sep2.layer() {
            layer.setBackgroundColor(Some(&tile_layer::rgba_cgcolor(1.0, 1.0, 1.0, 0.14)));
        }
        content.addSubview(&sep2);

        // Row 8: Opt-in daily (24h) auto-update toggle + manual Check for Updates button
        let cy7 = 58.0;
        add_label(
            &content,
            "软件更新：",
            CGRect::new(CGPoint::new(label_x, cy7 - 8.5), CGSize::new(label_w, 17.0)),
            mtm,
        );
        let check_w = 96.0;
        let auto_upd_chk = NSButton::initWithFrame(
            NSButton::alloc(mtm),
            CGRect::new(
                CGPoint::new(ctrl_x, cy7 - 10.0),
                CGSize::new(ctrl_w - check_w - 8.0, 20.0),
            ),
        );
        auto_upd_chk.setButtonType(NSButtonType::Switch);
        auto_upd_chk.setTitle(&NSString::from_str("自动检查更新（每天）"));
        auto_upd_chk.setState(if crate::ui::updater_ui::load_auto_check_pref() {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
        unsafe {
            auto_upd_chk.setTarget(Some(self));
            auto_upd_chk.setAction(Some(sel!(onAutoUpdateChanged:)));
        }
        content.addSubview(&auto_upd_chk);
        *self.ivars().auto_update_check.borrow_mut() = Some(auto_upd_chk);

        let check_btn = make_push_button(
            "检查更新…",
            CGRect::new(
                CGPoint::new(ctrl_x + ctrl_w - check_w, cy7 - 14.0),
                CGSize::new(check_w, 28.0),
            ),
            self,
            sel!(onCheckForUpdates:),
            mtm,
        );
        content.addSubview(&check_btn);

        // Subtle footer showing exact running version + dismissal tip
        let ver_label = crate::ui::updater_ui::app_version_label();
        let tip = NSTextField::labelWithString(
            &NSString::from_str(&format!(
                "Pano {ver_label} · 网格修改实时预览 · 点击外部或 Esc 关闭"
            )),
            mtm,
        );
        tip.setFrame(CGRect::new(CGPoint::new(margin_x, 18.0), CGSize::new(w - margin_x * 2.0, 16.0)));
        tip.setFont(Some(&NSFont::systemFontOfSize(11.5)));
        tip.setTextColor(Some(&NSColor::secondaryLabelColor()));
        tip.setAlignment(NSTextAlignment::Center);
        content.addSubview(&tip);

        window.setContentView(Some(&content));
        window.invalidateShadow();
        *self.ivars().window.borrow_mut() = Some(window);

        let initial = self.ivars().settings.borrow().clone();
        self.sync_controls(&initial, 0);
    }

    fn sync_controls(&self, s: &AppSettings, hidden_count: usize) {
        if let Some(ref p) = *self.ivars().grid_popup.borrow() {
            let idx = match (s.cols, s.rows) {
                (6, 4) => 0,
                (7, 5) => 1,
                (8, 5) => 2,
                (8, 6) => 3,
                _ => 1,
            };
            p.selectItemAtIndex(idx);
        }
        if let Some(ref p) = *self.ivars().corner_popup.borrow() {
            let idx = match s.hot_corner {
                HotCorner::None => 0,
                HotCorner::TopLeft => 1,
                HotCorner::TopRight => 2,
                HotCorner::BottomLeft => 3,
                HotCorner::BottomRight => 4,
            };
            p.selectItemAtIndex(idx);
        }
        if let Some(ref chk) = *self.ivars().autostart_check.borrow() {
            chk.setState(if s.launch_at_login {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
        }
        self.update_hidden_count(hidden_count);
    }

    fn read_settings_from_controls(&self) -> AppSettings {
        let mut s = self.ivars().settings.borrow().clone();
        if let Some(ref p) = *self.ivars().grid_popup.borrow() {
            let (c, r) = match p.indexOfSelectedItem() {
                0 => (6, 4),
                1 => (7, 5),
                2 => (8, 5),
                3 => (8, 6),
                _ => (7, 5),
            };
            s.cols = c;
            s.rows = r;
        }
        if let Some(ref p) = *self.ivars().corner_popup.borrow() {
            s.hot_corner = match p.indexOfSelectedItem() {
                1 => HotCorner::TopLeft,
                2 => HotCorner::TopRight,
                3 => HotCorner::BottomLeft,
                4 => HotCorner::BottomRight,
                _ => HotCorner::None,
            };
        }
        if let Some(ref chk) = *self.ivars().autostart_check.borrow() {
            s.launch_at_login = chk.state() == NSControlStateValueOn;
        }
        s.sanitized()
    }
}

fn add_label(parent: &NSView, text: &str, frame: CGRect, mtm: MainThreadMarker) {
    let lbl = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    lbl.setFrame(frame);
    lbl.setAlignment(NSTextAlignment::Right);
    parent.addSubview(&lbl);
}

fn make_popup(
    frame: CGRect,
    items: &[&str],
    target: &SettingsWindowController,
    action: objc2::runtime::Sel,
    mtm: MainThreadMarker,
) -> Retained<NSPopUpButton> {
    let popup = NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(mtm), frame, false);
    for title in items {
        popup.addItemWithTitle(&NSString::from_str(title));
    }
    unsafe {
        popup.setTarget(Some(target));
        popup.setAction(Some(action));
    }
    popup
}

fn make_push_button(
    title: &str,
    frame: CGRect,
    target: &SettingsWindowController,
    action: objc2::runtime::Sel,
    mtm: MainThreadMarker,
) -> Retained<NSButton> {
    let btn = NSButton::initWithFrame(NSButton::alloc(mtm), frame);
    btn.setTitle(&NSString::from_str(title));
    btn.setBezelStyle(NSBezelStyle::Push);
    unsafe {
        btn.setTarget(Some(target));
        btn.setAction(Some(action));
    }
    btn
}
