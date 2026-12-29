use std::cell::{Cell, RefCell};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{
    DeclaredClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send, sel,
};
use objc2_app_kit::{
    NSAccessibility, NSBackingStoreType, NSBezelStyle, NSButton, NSButtonType, NSColor,
    NSControlStateValueOff, NSControlStateValueOn, NSEvent, NSFont, NSFontWeightSemibold,
    NSPopUpButton, NSScreen, NSSlider, NSTextAlignment, NSTextField, NSView,
    NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView,
    NSWindow, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSObject, NSObjectProtocol, NSString};
use objc2_quartz_core::{CATransaction, CATransform3D};

use crate::core::i18n::{self, AppLanguage, Lang};
use crate::core::model::{
    AppSettings, BackgroundMode, HotCorner, MAX_ICON_SCALE, MIN_ICON_SCALE, default_blur,
    default_icon_scale,
};
use crate::core::theme::{self, ResolvedTheme};
use crate::ui::{glass, tile_layer};

#[derive(Debug, Clone)]
pub enum SettingsEvent {
    SettingsChanged(AppSettings),
    IconScaleChanged(u8),
    BlurChanged(u8),
    ChooseBackgroundImage,
    UseBackground(BackgroundMode),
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
    /// Borderless frosted-glass floating card window (no titlebar or traffic lights, matching
    /// Pano's expanded folder aesthetic) that accepts full key focus, inherits `NSApplication`'s
    /// Light/Dark/System appearance, and closes cleanly on `Esc`.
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
    fn new<F: Fn() + 'static>(
        frame: CGRect,
        on_escape: F,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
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

struct PercentRow {
    label: Retained<NSTextField>,
    slider: Retained<NSSlider>,
    value: Retained<NSTextField>,
    reset: Retained<NSButton>,
    default: u8,
}

impl PercentRow {
    fn localize(&self, lang: Lang, label: &str, tip: &str) {
        self.label.setStringValue(&NSString::from_str(label));
        self.slider
            .setAccessibilityLabel(Some(&self.label.stringValue()));
        self.slider.setToolTip(Some(&NSString::from_str(tip)));
        self.reset
            .setTitle(&NSString::from_str(lang.pick("恢复默认", "Default")));
    }

    fn sync(&self, value: u8, enabled: bool) {
        self.slider.setDoubleValue(f64::from(value));
        self.slider.setEnabled(enabled);
        self.value
            .setStringValue(&NSString::from_str(&format!("{value}%")));
        self.reset.setEnabled(enabled && value != self.default);
    }
}

struct SettingsUiRefs {
    content: Retained<NSVisualEffectView>,
    dividers: [Retained<NSView>; 2],
    title_lbl: Retained<NSTextField>,
    grid_lbl: Retained<NSTextField>,
    background_lbl: Retained<NSTextField>,
    background_popup: Retained<NSPopUpButton>,
    choose_image: Retained<NSButton>,
    icon_scale: PercentRow,
    blur: PercentRow,
    corner_lbl: Retained<NSTextField>,
    lang_lbl: Retained<NSTextField>,
    autostart_lbl: Retained<NSTextField>,
    hidden_row_lbl: Retained<NSTextField>,
    layout_lbl: Retained<NSTextField>,
    update_lbl: Retained<NSTextField>,
    grid_popup: Retained<NSPopUpButton>,
    corner_popup: Retained<NSPopUpButton>,
    lang_popup: Retained<NSPopUpButton>,
    autostart_check: Retained<NSButton>,
    auto_update_check: Retained<NSButton>,
    hidden_label: Retained<NSTextField>,
    restore_btn: Retained<NSButton>,
    optimize_btn: Retained<NSButton>,
    undo_optimize_btn: Retained<NSButton>,
    legacy_btn: Retained<NSButton>,
    export_btn: Retained<NSButton>,
    import_btn: Retained<NSButton>,
    reset_btn: Retained<NSButton>,
    check_btn: Retained<NSButton>,
    tip_lbl: Retained<NSTextField>,
}

pub struct SettingsControllerIvars {
    window: RefCell<Option<Retained<SettingsPanelWindow>>>,
    ui: RefCell<Option<SettingsUiRefs>>,
    hidden_count: Cell<usize>,
    loading_background: Cell<bool>,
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

        #[unsafe(method(onBackgroundChanged:))]
        fn on_background_changed(&self, sender: &NSPopUpButton) {
            let mode = if sender.indexOfSelectedItem() == 1 {
                BackgroundMode::Image
            } else {
                BackgroundMode::Live
            };
            let current = self.ivars().settings.borrow().background;
            sender.selectItemAtIndex(isize::from(current == BackgroundMode::Image));
            if mode != current {
                self.emit(SettingsEvent::UseBackground(mode));
            }
        }

        #[unsafe(method(onChooseBackground:))]
        fn on_choose_background(&self, _sender: Option<&AnyObject>) {
            self.emit(SettingsEvent::ChooseBackgroundImage);
        }

        #[unsafe(method(onIconScaleChanged:))]
        fn on_icon_scale_changed(&self, sender: &NSSlider) {
            self.change_icon_scale(sender.doubleValue().round() as u8);
        }

        #[unsafe(method(onIconScaleReset:))]
        fn on_icon_scale_reset(&self, _sender: Option<&AnyObject>) {
            self.change_icon_scale(default_icon_scale());
        }

        #[unsafe(method(onBlurChanged:))]
        fn on_blur_changed(&self, sender: &NSSlider) {
            self.change_blur(sender.doubleValue().round() as u8);
        }

        #[unsafe(method(onBlurReset:))]
        fn on_blur_reset(&self, _sender: Option<&AnyObject>) {
            self.change_blur(default_blur());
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
                .ui
                .borrow()
                .as_ref()
                .is_some_and(|ui| ui.auto_update_check.state() == NSControlStateValueOn);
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
            ui: RefCell::new(None),
            hidden_count: Cell::new(0),
            loading_background: Cell::new(false),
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
        self.ivars().hidden_count.set(hidden_count);
        self.apply_language(i18n::active_lang());
        self.apply_theme(theme::active_theme());
        self.sync_controls(current, hidden_count);
        self.update_undo_optimize(can_undo_optimize);
        self.update_auto_check_updates(crate::ui::updater_ui::load_auto_check_pref());
        if let Some(ref win) = *self.ivars().window.borrow() {
            let already_visible = win.isVisible();
            if let Some(screen) =
                crate::ui::screen_for_mouse(mtm).or_else(|| NSScreen::mainScreen(mtm))
            {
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
            && let Some(layer) = content.layer()
        {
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
        self.ivars().hidden_count.set(hidden_count);
        self.apply_language(i18n::active_lang());
        self.apply_theme(theme::active_theme());
        self.sync_controls(current, hidden_count);
    }

    pub fn apply_theme(&self, resolved: ResolvedTheme) {
        let palette = resolved.palette();
        if let Some(ref ui) = *self.ivars().ui.borrow() {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            if let Some(layer) = ui.content.layer() {
                layer.setBorderColor(Some(&tile_layer::rgba_tuple_cgcolor(palette.card_border)));
            }
            let div_col = tile_layer::rgba_tuple_cgcolor(palette.card_divider);
            for sep in &ui.dividers {
                if let Some(layer) = sep.layer() {
                    layer.setBackgroundColor(Some(&div_col));
                }
            }
            CATransaction::commit();
        }
        if let Some(ref win) = *self.ivars().window.borrow() {
            win.invalidateShadow();
        }
    }

    pub fn apply_language(&self, lang: Lang) {
        let hidden_count = self.ivars().hidden_count.get();
        if let Some(ref ui) = *self.ivars().ui.borrow() {
            ui.title_lbl
                .setStringValue(&NSString::from_str(lang.pick("偏好设置", "Settings")));
            ui.grid_lbl
                .setStringValue(&NSString::from_str(lang.pick("网格布局：", "Grid Layout:")));
            ui.icon_scale.localize(
                lang,
                lang.pick("图标大小：", "Icon Size:"),
                lang.pick(
                    "同步缩放应用图标和文件夹。空间不足时自动限制大小。",
                    "Resize app icons and folders together, up to the available grid space.",
                ),
            );
            ui.background_lbl
                .setStringValue(&NSString::from_str(lang.pick("背景：", "Background:")));
            ui.blur.localize(
                lang,
                lang.pick("毛玻璃强度：", "Blur Strength:"),
                lang.pick(
                    "分别记住实时背景和自定义图片的毛玻璃强度",
                    "Blur strength is saved separately for each background.",
                ),
            );
            replace_popup_titles(
                &ui.background_popup,
                &[
                    lang.pick("实时毛玻璃（默认）", "Live Blur (Default)"),
                    lang.pick("自定义图片", "Custom Image"),
                ],
            );
            ui.corner_lbl.setStringValue(&NSString::from_str(
                lang.pick("屏幕触发角：", "Hot Corner:"),
            ));
            ui.lang_lbl
                .setStringValue(&NSString::from_str(lang.pick("界面语言：", "Language:")));
            ui.autostart_lbl
                .setStringValue(&NSString::from_str(lang.pick("启动方式：", "Startup:")));
            ui.hidden_row_lbl
                .setStringValue(&NSString::from_str(lang.pick("隐藏应用：", "Hidden Apps:")));
            ui.layout_lbl
                .setStringValue(&NSString::from_str(lang.pick("布局管理：", "Layout:")));
            ui.update_lbl
                .setStringValue(&NSString::from_str(lang.pick("软件更新：", "Updates:")));

            replace_popup_titles(
                &ui.grid_popup,
                &[
                    lang.pick("6 × 4（宽松布局）", "6 × 4 (Spacious)"),
                    lang.pick("7 × 5（经典默认）", "7 × 5 (Classic Default)"),
                    lang.pick("8 × 5（宽屏推荐）", "8 × 5 (Widescreen)"),
                    lang.pick("8 × 6（高密度）", "8 × 6 (Compact)"),
                ],
            );
            replace_popup_titles(
                &ui.corner_popup,
                &[
                    lang.pick("关闭", "Off"),
                    lang.pick("左上角", "Top Left"),
                    lang.pick("右上角", "Top Right"),
                    lang.pick("左下角", "Bottom Left"),
                    lang.pick("右下角", "Bottom Right"),
                ],
            );
            replace_popup_titles(
                &ui.lang_popup,
                &[
                    lang.pick("跟随系统（自动）", "Auto (Follow System)"),
                    "简体中文",
                    "English",
                ],
            );

            ui.autostart_check.setTitle(&NSString::from_str(lang.pick(
                "登录时自动后台常驻（开机自启）",
                "Launch in background at login",
            )));
            ui.restore_btn
                .setTitle(&NSString::from_str(lang.pick("全部恢复", "Restore All")));
            ui.optimize_btn.setTitle(&NSString::from_str(
                lang.pick("一键优化排版…", "Smart Organize…"),
            ));
            ui.undo_optimize_btn
                .setTitle(&NSString::from_str(lang.pick("撤销整理", "Undo")));
            ui.legacy_btn.setTitle(&NSString::from_str(lang.pick(
                "导入 macOS 原版启动台布局…",
                "Import Classic macOS Launchpad Layout…",
            )));
            ui.export_btn
                .setTitle(&NSString::from_str(lang.pick("导出备份…", "Export…")));
            ui.import_btn
                .setTitle(&NSString::from_str(lang.pick("导入备份…", "Import…")));
            ui.reset_btn
                .setTitle(&NSString::from_str(lang.pick("恢复默认…", "Reset…")));
            ui.auto_update_check.setTitle(&NSString::from_str(
                lang.pick("自动检查更新（每天）", "Check automatically (daily)"),
            ));
            ui.check_btn
                .setTitle(&NSString::from_str(lang.pick("检查更新…", "Check Now…")));

            let ver_label = crate::ui::updater_ui::app_version_label();
            let tip_text = match lang {
                Lang::Zh => format!("Pano {ver_label} · 更改即时生效 · 点击外部或 Esc 关闭"),
                Lang::En => format!("Pano {ver_label} · Live preview · Click outside or press Esc"),
            };
            ui.tip_lbl.setStringValue(&NSString::from_str(&tip_text));
        }
        self.update_hidden_count(hidden_count);
        self.set_loading_background(self.ivars().loading_background.get());
    }

    pub(super) fn set_loading_background(&self, loading: bool) {
        self.ivars().loading_background.set(loading);
        let lang = i18n::active_lang();
        if let Some(ui) = self.ivars().ui.borrow().as_ref() {
            let title = if loading {
                lang.pick("载入中…", "Loading…")
            } else if self.ivars().settings.borrow().has_background_image {
                lang.pick("更换图片…", "Change…")
            } else {
                lang.pick("选择图片…", "Choose…")
            };
            ui.choose_image.setTitle(&NSString::from_str(title));
            ui.choose_image.setEnabled(!loading);
            ui.background_popup.setEnabled(!loading);
            ui.blur
                .sync(self.ivars().settings.borrow().blur_strength(), !loading);
        }
    }

    fn change_icon_scale(&self, percent: u8) {
        let state = self.ivars();
        let percent = percent.clamp(MIN_ICON_SCALE, MAX_ICON_SCALE);
        if state.settings.borrow().icon_scale == percent {
            return;
        }
        state.settings.borrow_mut().icon_scale = percent;
        if let Some(ui) = state.ui.borrow().as_ref() {
            ui.icon_scale.sync(percent, true);
        }
        self.emit(SettingsEvent::IconScaleChanged(percent));
    }

    fn change_blur(&self, strength: u8) {
        let state = self.ivars();
        if state.loading_background.get() || state.settings.borrow().blur_strength() == strength {
            return;
        }
        state.settings.borrow_mut().set_blur_strength(strength);
        if let Some(ui) = state.ui.borrow().as_ref() {
            ui.blur.sync(strength, true);
        }
        self.emit(SettingsEvent::BlurChanged(strength));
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
        self.ivars().hidden_count.set(hidden_count);
        let lang = i18n::active_lang();
        if let Some(ref ui) = *self.ivars().ui.borrow() {
            let text = if hidden_count == 0 {
                lang.pick("当前无隐藏应用", "No hidden apps").to_string()
            } else {
                match lang {
                    Lang::Zh => format!("已隐藏 {hidden_count} 个应用"),
                    Lang::En => format!("{hidden_count} hidden app(s)"),
                }
            };
            ui.hidden_label.setStringValue(&NSString::from_str(&text));
            ui.restore_btn.setEnabled(hidden_count > 0);
        }
    }

    pub fn update_undo_optimize(&self, can_undo: bool) {
        if let Some(ref ui) = *self.ivars().ui.borrow() {
            ui.undo_optimize_btn.setEnabled(can_undo);
        }
    }

    pub fn update_auto_check_updates(&self, enabled: bool) {
        if let Some(ref ui) = *self.ivars().ui.borrow() {
            ui.auto_update_check.setState(if enabled {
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
        let w = 474.0;
        let h = 564.0;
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
        // Native HUDWindow frosted glass card automatically adapts to Light (Aqua) & Dark (DarkAqua).
        let corner_radius = 24.0;
        content.setMaterial(NSVisualEffectMaterial::HUDWindow);
        content.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        content.setState(NSVisualEffectState::Active);
        if let Some(mask) = glass::rounded_mask_image(w, h, corner_radius) {
            content.setMaskImage(Some(&mask));
        }
        content.setWantsLayer(true);
        let palette = theme::active_theme().palette();
        if let Some(layer) = content.layer() {
            layer.setCornerRadius(corner_radius);
            layer.setMasksToBounds(true);
            layer.setBorderWidth(1.0);
            layer.setBorderColor(Some(&tile_layer::rgba_tuple_cgcolor(palette.card_border)));
        }

        let title_lbl = NSTextField::labelWithString(&NSString::from_str("偏好设置"), mtm);
        title_lbl.setFrame(CGRect::new(
            CGPoint::new(24.0, h - 42.0),
            CGSize::new(w - 48.0, 22.0),
        ));
        title_lbl.setFont(Some(&NSFont::systemFontOfSize_weight(15.5, unsafe {
            NSFontWeightSemibold
        })));
        title_lbl.setTextColor(Some(&NSColor::labelColor()));
        title_lbl.setAlignment(NSTextAlignment::Center);
        content.addSubview(&title_lbl);

        // Symmetric macOS HIG two-column grid (26pt outer margins on BOTH left and right)
        let margin_x = 26.0;
        let label_x = margin_x;
        let label_w = 104.0;
        let ctrl_x = label_x + label_w + 10.0; // 140.0
        let ctrl_w = w - ctrl_x - margin_x; // 308.0

        // Row 1: Grid density
        let cy1 = 490.0;
        let grid_lbl = add_label(
            &content,
            "网格布局：",
            CGRect::new(CGPoint::new(label_x, cy1 - 8.5), CGSize::new(label_w, 17.0)),
            mtm,
        );
        let grid_popup = make_popup(
            CGRect::new(CGPoint::new(ctrl_x, cy1 - 13.0), CGSize::new(ctrl_w, 26.0)),
            &["6 × 4", "7 × 5", "8 × 5", "8 × 6"],
            self,
            sel!(onControlChanged:),
            mtm,
        );
        content.addSubview(&grid_popup);

        let background_y = 418.0;
        let button_width = 104.0;
        let percent_row = |center: f64, min: u8, max: u8, default: u8, change, reset| {
            let label = add_label(
                &content,
                "",
                CGRect::new(
                    CGPoint::new(label_x, center - 8.5),
                    CGSize::new(label_w, 17.0),
                ),
                mtm,
            );
            let slider = unsafe {
                NSSlider::sliderWithValue_minValue_maxValue_target_action(
                    f64::from(default),
                    f64::from(min),
                    f64::from(max),
                    Some(self),
                    Some(change),
                    mtm,
                )
            };
            slider.setContinuous(true);
            slider.setFrame(CGRect::new(
                CGPoint::new(ctrl_x, center - 11.0),
                CGSize::new(ctrl_w - button_width - 58.0, 22.0),
            ));
            content.addSubview(&slider);
            let value = add_label(
                &content,
                "",
                CGRect::new(
                    CGPoint::new(ctrl_x + ctrl_w - button_width - 54.0, center - 8.5),
                    CGSize::new(44.0, 17.0),
                ),
                mtm,
            );
            let reset = make_push_button(
                "恢复默认",
                CGRect::new(
                    CGPoint::new(ctrl_x + ctrl_w - button_width, center - 14.0),
                    CGSize::new(button_width, 28.0),
                ),
                self,
                reset,
                mtm,
            );
            content.addSubview(&reset);
            PercentRow {
                label,
                slider,
                value,
                reset,
                default,
            }
        };
        let icon_scale = percent_row(
            454.0,
            MIN_ICON_SCALE,
            MAX_ICON_SCALE,
            default_icon_scale(),
            sel!(onIconScaleChanged:),
            sel!(onIconScaleReset:),
        );
        let background_lbl = add_label(
            &content,
            "背景：",
            CGRect::new(
                CGPoint::new(label_x, background_y - 8.5),
                CGSize::new(label_w, 17.0),
            ),
            mtm,
        );
        let background_popup = make_popup(
            CGRect::new(
                CGPoint::new(ctrl_x, background_y - 13.0),
                CGSize::new(ctrl_w - button_width - 8.0, 26.0),
            ),
            &["Live Blur", "Custom Image"],
            self,
            sel!(onBackgroundChanged:),
            mtm,
        );
        content.addSubview(&background_popup);
        let choose_image = make_push_button(
            "选择图片…",
            CGRect::new(
                CGPoint::new(ctrl_x + ctrl_w - button_width, background_y - 14.0),
                CGSize::new(button_width, 28.0),
            ),
            self,
            sel!(onChooseBackground:),
            mtm,
        );
        content.addSubview(&choose_image);

        let blur = percent_row(
            382.0,
            0,
            100,
            default_blur(),
            sel!(onBlurChanged:),
            sel!(onBlurReset:),
        );

        // Row 2: Multi-monitor Hot Corner activation
        let cy_corner = 346.0;
        let corner_lbl = add_label(
            &content,
            "屏幕触发角：",
            CGRect::new(
                CGPoint::new(label_x, cy_corner - 8.5),
                CGSize::new(label_w, 17.0),
            ),
            mtm,
        );
        let corner_popup = make_popup(
            CGRect::new(
                CGPoint::new(ctrl_x, cy_corner - 13.0),
                CGSize::new(ctrl_w, 26.0),
            ),
            &["Off", "TL", "TR", "BL", "BR"],
            self,
            sel!(onControlChanged:),
            mtm,
        );
        content.addSubview(&corner_popup);

        // Row 3: Language (Auto / ZH / EN)
        let cy_lang = 310.0;
        let lang_lbl = add_label(
            &content,
            "界面语言：",
            CGRect::new(
                CGPoint::new(label_x, cy_lang - 8.5),
                CGSize::new(label_w, 17.0),
            ),
            mtm,
        );
        let lang_popup = make_popup(
            CGRect::new(
                CGPoint::new(ctrl_x, cy_lang - 13.0),
                CGSize::new(ctrl_w, 26.0),
            ),
            &["Auto", "简体中文", "English"],
            self,
            sel!(onControlChanged:),
            mtm,
        );
        content.addSubview(&lang_popup);

        // Row 5: Login auto-start resident daemon
        let cy2 = 274.0;
        let autostart_lbl = add_label(
            &content,
            "启动方式：",
            CGRect::new(CGPoint::new(label_x, cy2 - 8.5), CGSize::new(label_w, 17.0)),
            mtm,
        );
        let autostart_check = NSButton::initWithFrame(
            NSButton::alloc(mtm),
            CGRect::new(CGPoint::new(ctrl_x, cy2 - 10.0), CGSize::new(ctrl_w, 20.0)),
        );
        autostart_check.setButtonType(NSButtonType::Switch);
        unsafe {
            autostart_check.setTarget(Some(self));
            autostart_check.setAction(Some(sel!(onControlChanged:)));
        }
        content.addSubview(&autostart_check);

        // Divider 1
        let sep1 = make_divider(
            CGRect::new(
                CGPoint::new(margin_x, 248.0),
                CGSize::new(w - margin_x * 2.0, 1.0),
            ),
            palette.card_divider,
            mtm,
        );
        content.addSubview(&sep1);

        // Row 6: Hidden apps
        let cy3 = 222.0;
        let hidden_row_lbl = add_label(
            &content,
            "隐藏应用：",
            CGRect::new(CGPoint::new(label_x, cy3 - 8.5), CGSize::new(label_w, 17.0)),
            mtm,
        );
        let restore_w = 104.0;
        let hidden_label = NSTextField::labelWithString(&NSString::from_str(""), mtm);
        hidden_label.setFrame(CGRect::new(
            CGPoint::new(ctrl_x, cy3 - 8.5),
            CGSize::new(ctrl_w - restore_w - 10.0, 17.0),
        ));
        hidden_label.setTextColor(Some(&NSColor::secondaryLabelColor()));
        content.addSubview(&hidden_label);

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

        // Row 7: One-click smart layout optimization + reversible 1-step Undo
        let cy4 = 182.0;
        let layout_lbl = add_label(
            &content,
            "布局管理：",
            CGRect::new(CGPoint::new(label_x, cy4 - 8.5), CGSize::new(label_w, 17.0)),
            mtm,
        );
        let undo_w = 96.0;
        let opt_gap = 8.0;
        let opt_w = ctrl_w - undo_w - opt_gap;
        let optimize_btn = make_push_button(
            "一键优化排版…",
            CGRect::new(CGPoint::new(ctrl_x, cy4 - 14.0), CGSize::new(opt_w, 28.0)),
            self,
            sel!(onOptimizeLayout:),
            mtm,
        );
        let undo_optimize_btn = make_push_button(
            "撤销整理",
            CGRect::new(
                CGPoint::new(ctrl_x + opt_w + opt_gap, cy4 - 14.0),
                CGSize::new(undo_w, 28.0),
            ),
            self,
            sel!(onUndoOptimize:),
            mtm,
        );
        undo_optimize_btn.setEnabled(false);
        content.addSubview(&optimize_btn);
        content.addSubview(&undo_optimize_btn);

        // Row 8: Import legacy macOS Launchpad layout
        let cy5 = 146.0;
        let legacy_btn = make_push_button(
            "导入 macOS 原版启动台布局…",
            CGRect::new(CGPoint::new(ctrl_x, cy5 - 14.0), CGSize::new(ctrl_w, 28.0)),
            self,
            sel!(onImportLegacy:),
            mtm,
        );
        content.addSubview(&legacy_btn);

        // Row 9: Three equal buttons flush-aligned with `ctrl_x .. ctrl_x + ctrl_w`
        let cy6 = 110.0;
        let gap = 8.0;
        let b1_w = 97.0;
        let b2_w = 98.0;
        let b3_w = ctrl_w - b1_w - b2_w - gap * 2.0;
        let export_btn = make_push_button(
            "导出备份…",
            CGRect::new(CGPoint::new(ctrl_x, cy6 - 14.0), CGSize::new(b1_w, 28.0)),
            self,
            sel!(onExportLayout:),
            mtm,
        );
        let import_btn = make_push_button(
            "导入备份…",
            CGRect::new(
                CGPoint::new(ctrl_x + b1_w + gap, cy6 - 14.0),
                CGSize::new(b2_w, 28.0),
            ),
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

        // Divider 2 above Software Update row
        let sep2 = make_divider(
            CGRect::new(
                CGPoint::new(margin_x, 84.0),
                CGSize::new(w - margin_x * 2.0, 1.0),
            ),
            palette.card_divider,
            mtm,
        );
        content.addSubview(&sep2);

        // Row 10: Opt-in daily (24h) auto-update toggle + manual Check for Updates button
        let cy7 = 58.0;
        let update_lbl = add_label(
            &content,
            "软件更新：",
            CGRect::new(CGPoint::new(label_x, cy7 - 8.5), CGSize::new(label_w, 17.0)),
            mtm,
        );
        let check_w = 104.0;
        let auto_update_check = NSButton::initWithFrame(
            NSButton::alloc(mtm),
            CGRect::new(
                CGPoint::new(ctrl_x, cy7 - 10.0),
                CGSize::new(ctrl_w - check_w - 8.0, 20.0),
            ),
        );
        auto_update_check.setButtonType(NSButtonType::Switch);
        auto_update_check.setState(if crate::ui::updater_ui::load_auto_check_pref() {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
        unsafe {
            auto_update_check.setTarget(Some(self));
            auto_update_check.setAction(Some(sel!(onAutoUpdateChanged:)));
        }
        content.addSubview(&auto_update_check);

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
        let tip_lbl = NSTextField::labelWithString(&NSString::from_str(""), mtm);
        tip_lbl.setFrame(CGRect::new(
            CGPoint::new(margin_x, 18.0),
            CGSize::new(w - margin_x * 2.0, 16.0),
        ));
        tip_lbl.setFont(Some(&NSFont::systemFontOfSize(11.5)));
        tip_lbl.setTextColor(Some(&NSColor::secondaryLabelColor()));
        tip_lbl.setAlignment(NSTextAlignment::Center);
        content.addSubview(&tip_lbl);

        window.setContentView(Some(&content));
        window.invalidateShadow();
        *self.ivars().window.borrow_mut() = Some(window);
        *self.ivars().ui.borrow_mut() = Some(SettingsUiRefs {
            content,
            dividers: [sep1, sep2],
            title_lbl,
            grid_lbl,
            background_lbl,
            background_popup,
            choose_image,
            icon_scale,
            blur,
            corner_lbl,
            lang_lbl,
            autostart_lbl,
            hidden_row_lbl,
            layout_lbl,
            update_lbl,
            grid_popup,
            corner_popup,
            lang_popup,
            autostart_check,
            auto_update_check,
            hidden_label,
            restore_btn,
            optimize_btn,
            undo_optimize_btn,
            legacy_btn,
            export_btn,
            import_btn,
            reset_btn,
            check_btn,
            tip_lbl,
        });

        let initial = self.ivars().settings.borrow().clone();
        self.apply_language(i18n::active_lang());
        self.apply_theme(theme::active_theme());
        self.sync_controls(&initial, 0);
    }

    fn sync_controls(&self, s: &AppSettings, hidden_count: usize) {
        if let Some(ref ui) = *self.ivars().ui.borrow() {
            ui.icon_scale.sync(s.icon_scale, true);
            ui.blur
                .sync(s.blur_strength(), !self.ivars().loading_background.get());
            let grid_idx = match (s.cols, s.rows) {
                (6, 4) => 0,
                (7, 5) => 1,
                (8, 5) => 2,
                (8, 6) => 3,
                _ => 1,
            };
            ui.grid_popup.selectItemAtIndex(grid_idx);
            ui.background_popup
                .selectItemAtIndex(isize::from(s.background == BackgroundMode::Image));

            let corner_idx = match s.hot_corner {
                HotCorner::None => 0,
                HotCorner::TopLeft => 1,
                HotCorner::TopRight => 2,
                HotCorner::BottomLeft => 3,
                HotCorner::BottomRight => 4,
            };
            ui.corner_popup.selectItemAtIndex(corner_idx);

            let lang_idx = match s.language {
                AppLanguage::Auto => 0,
                AppLanguage::Zh => 1,
                AppLanguage::En => 2,
            };
            ui.lang_popup.selectItemAtIndex(lang_idx);

            ui.autostart_check.setState(if s.launch_at_login {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
        }
        self.update_hidden_count(hidden_count);
    }

    fn read_settings_from_controls(&self) -> AppSettings {
        let mut s = self.ivars().settings.borrow().clone();
        if let Some(ref ui) = *self.ivars().ui.borrow() {
            let (c, r) = match ui.grid_popup.indexOfSelectedItem() {
                0 => (6, 4),
                1 => (7, 5),
                2 => (8, 5),
                3 => (8, 6),
                _ => (7, 5),
            };
            s.cols = c;
            s.rows = r;

            s.hot_corner = match ui.corner_popup.indexOfSelectedItem() {
                1 => HotCorner::TopLeft,
                2 => HotCorner::TopRight,
                3 => HotCorner::BottomLeft,
                4 => HotCorner::BottomRight,
                _ => HotCorner::None,
            };

            s.language = match ui.lang_popup.indexOfSelectedItem() {
                1 => AppLanguage::Zh,
                2 => AppLanguage::En,
                _ => AppLanguage::Auto,
            };

            s.launch_at_login = ui.autostart_check.state() == NSControlStateValueOn;
        }
        s.sanitized()
    }
}

fn replace_popup_titles(popup: &NSPopUpButton, titles: &[&str]) {
    let selected = popup.indexOfSelectedItem();
    popup.removeAllItems();
    for title in titles {
        popup.addItemWithTitle(&NSString::from_str(title));
    }
    if selected >= 0 && (selected as usize) < titles.len() {
        popup.selectItemAtIndex(selected);
    }
}

fn make_divider(
    frame: CGRect,
    rgba: (f64, f64, f64, f64),
    mtm: MainThreadMarker,
) -> Retained<NSView> {
    let sep = NSView::initWithFrame(NSView::alloc(mtm), frame);
    sep.setWantsLayer(true);
    if let Some(layer) = sep.layer() {
        layer.setBackgroundColor(Some(&tile_layer::rgba_tuple_cgcolor(rgba)));
    }
    sep
}

fn add_label(
    parent: &NSView,
    text: &str,
    frame: CGRect,
    mtm: MainThreadMarker,
) -> Retained<NSTextField> {
    let lbl = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    lbl.setFrame(frame);
    lbl.setAlignment(NSTextAlignment::Right);
    parent.addSubview(&lbl);
    lbl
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
