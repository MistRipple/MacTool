mod about_backup;
mod controls;
mod general;
mod history;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBackingStoreType, NSBorderType, NSButton, NSColor,
    NSControlStateValueOff, NSControlStateValueOn, NSEvent, NSEventMask, NSEventModifierFlags,
    NSFontWeightMedium, NSFontWeightRegular, NSFontWeightSemibold, NSImageScaling, NSImageView,
    NSPopUpButton, NSScrollView, NSScrollerStyle, NSSwitch, NSView, NSVisualEffectBlendingMode,
    NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView, NSWindow,
    NSWindowCollectionBehavior, NSWindowDelegate, NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSNotification, NSObject, NSObjectProtocol, NSString};

use crate::core::db::{DbStats, OcrStats};
use crate::core::i18n::Lang;
use crate::core::model::{
    AppLanguage, AppSettings, HotKeySpec, LayoutMode, MOD_CMD, MOD_CTRL, MOD_OPT, MOD_SHIFT,
    Pinboard, PopupPosition, StackOrder, ThemeMode, format_byte_size,
};
use crate::core::updater::{
    ISSUES_PAGE_URL, InstallOrigin, current_release_arch, detect_install_origin,
};
use crate::platform::accessibility::{
    is_accessibility_trusted, open_accessibility_settings, prompt_accessibility_permission,
};
use crate::platform::pasteboard::{open_external_url, write_plain_text_to_pasteboard};
use crate::ui::glass::{
    FlippedView, activate_reko_app, make_label, make_multiline_label, make_pill_button,
    set_button_title_color, set_view_bg, set_view_border, sf_symbol,
};
use crate::ui::paste_stack_hud::active_screen_visible_frame;
use crate::ui::theme::{ThemePalette, apply_window_appearance};
use mistkit::ui::updater::{save_auto_check_pref, start_update_check};
use mistkit::{bundle::current_bundle_info, preferences::load_auto_check_pref};

const WIN_W: f64 = 744.0;
const WIN_H: f64 = 556.0;
const SIDEBAR_W: f64 = 200.0;
const DETAIL_W: f64 = WIN_W - SIDEBAR_W - 1.0;
const PAD: f64 = 24.0;
const CARD_W: f64 = DETAIL_W - PAD * 2.0;
const ROW_H: f64 = 58.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    General = 0,
    Shortcuts = 1,
    History = 2,
    Privacy = 3,
    OcrBackup = 4,
    About = 5,
}

#[derive(Debug, Clone)]
pub enum SettingsEvent {
    Closed(SettingsTab),
    SettingsUpdated(AppSettings),
    SetHotkeysSuspended(bool),
    ClearUnpinnedHistory,
    PromptCreatePinboard,
    DeletePinboard(i64),
    PickIgnoredApp,
    RemoveIgnoredApp(String),
    TriggerOcrRescan,
    ExportBackup { encrypted: bool },
    ImportBackup,
    CancelBackup,
    RefreshAll,
}

type SettingsCallback = Rc<dyn Fn(SettingsEvent)>;
type SettingsFireCb = Box<dyn Fn(usize, &AnyObject)>;

#[derive(Clone)]
enum ControlAction {
    SelectTab(SettingsTab),
    ChangeLanguage,
    ChangeTheme,
    ToggleLaunchAtLogin,
    ToggleMenuBarIcon,
    ChangeLayoutMode,
    ChangePopupPosition,
    RecordSummonHotkey,
    RecordStackHotkey,
    ResetDefaultHotkeys,
    TogglePlainTextDefault,
    ToggleAutoPaste,
    PromptAccessibility,
    OpenAccessibilityPrefs,
    RecheckAccessibility,
    ChangeMaxItems,
    ChangeMaxImageMb,
    ChangeExpireDays,
    ChangeStackOrder,
    ToggleClearSystemPb,
    ClearHistory,
    CreatePinboard,
    DeletePinboard(i64),
    ToggleIgnorePasswordManagers,
    PickIgnoredApp,
    RemoveIgnoredApp(String),
    ToggleOcrEnabled,
    RescanOcr,
    ExportPlain,
    ExportEncrypted,
    ImportBackup,
    CancelBackup,
    ToggleAutoCheckUpdates,
    CheckUpdatesNow,
    CopyDiagnostics,
    OpenIssues,
}

pub struct SettingsTargetIvars {
    on_resign: RefCell<Option<Box<dyn Fn()>>>,
    on_close: RefCell<Option<Box<dyn Fn()>>>,
    on_fire: RefCell<Option<SettingsFireCb>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SettingsTargetIvars]
    pub struct SettingsTarget;

    unsafe impl NSObjectProtocol for SettingsTarget {}

    unsafe impl NSWindowDelegate for SettingsTarget {
        #[unsafe(method(windowWillClose:))]
        fn window_will_close(&self,_notification:&NSNotification){
            let callback=self.ivars().on_close.take();
            if let Some(callback)=callback{callback();}
        }

        #[unsafe(method(windowDidResignKey:))]
        fn window_did_resign_key(&self, _notification: &NSNotification) {
            if let Some(cb) = self.ivars().on_resign.borrow().as_ref() { cb(); }
        }
    }

    impl SettingsTarget {
        #[unsafe(method(onSettingsAction:))]
        fn on_settings_action(&self, sender: &AnyObject) {
            let tag: isize = unsafe { msg_send![sender, tag] };
            if tag >= 0
                && let Some(ref cb) = *self.ivars().on_fire.borrow() {
                    cb(tag as usize, sender);
                }
        }
    }
);

#[derive(Clone)]
pub struct SettingsSnapshot {
    pub settings: AppSettings,
    pub pinboards: Vec<Pinboard>,
    pub db_stats: DbStats,
    pub backing_up: bool,
    pub ocr_stats: OcrStats,
    pub disk_bytes: u64,
}

pub struct SettingsWindowController {
    window: Retained<NSWindow>,
    sidebar: Retained<FlippedView>,
    divider: Retained<FlippedView>,
    _detail_scroll: Retained<NSScrollView>,
    detail_doc: Retained<FlippedView>,
    target: Retained<SettingsTarget>,
    actions: Rc<RefCell<Vec<ControlAction>>>,
    active_tab: Cell<SettingsTab>,
    snapshot: RefCell<SettingsSnapshot>,
    recording_slot: Cell<Option<u8>>,
    key_monitor: RefCell<Option<Retained<AnyObject>>>,
    on_event: SettingsCallback,
}

impl SettingsWindowController {
    pub fn new(
        initial: SettingsSnapshot,
        on_event: SettingsCallback,
        mtm: MainThreadMarker,
    ) -> Rc<Self> {
        let vf = active_screen_visible_frame(mtm);
        let content_rect = CGRect::new(
            CGPoint::new(
                vf.origin.x + (vf.size.width - WIN_W) * 0.5,
                vf.origin.y + (vf.size.height - WIN_H) * 0.54,
            ),
            CGSize::new(WIN_W, WIN_H),
        );

        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                content_rect,
                NSWindowStyleMask::Titled
                    | NSWindowStyleMask::Closable
                    | NSWindowStyleMask::Miniaturizable,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        window.setLevel(26);
        window.setCollectionBehavior(
            NSWindowCollectionBehavior::MoveToActiveSpace
                | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );
        apply_window_appearance(&window, initial.settings.theme);
        unsafe { window.setReleasedWhenClosed(false) };

        let content = window.contentView().expect("settings contentView");
        let full = CGRect::new(CGPoint::ZERO, CGSize::new(WIN_W, WIN_H));
        let vfx = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm), full);
        vfx.setMaterial(NSVisualEffectMaterial::WindowBackground);
        vfx.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        vfx.setState(NSVisualEffectState::Active);
        vfx.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        content.addSubview(&vfx);

        let root = FlippedView::new(full, mtm);
        root.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        vfx.addSubview(&root);

        let sidebar = FlippedView::new(
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(SIDEBAR_W, WIN_H)),
            mtm,
        );
        root.addSubview(&sidebar);

        let divider = FlippedView::new(
            CGRect::new(CGPoint::new(SIDEBAR_W, 0.0), CGSize::new(1.0, WIN_H)),
            mtm,
        );
        root.addSubview(&divider);

        let detail_scroll = NSScrollView::initWithFrame(
            mtm.alloc::<NSScrollView>(),
            CGRect::new(
                CGPoint::new(SIDEBAR_W + 1.0, 0.0),
                CGSize::new(DETAIL_W, WIN_H),
            ),
        );
        detail_scroll.setDrawsBackground(false);
        detail_scroll.setBorderType(NSBorderType::NoBorder);
        detail_scroll.setHasVerticalScroller(true);
        detail_scroll.setHasHorizontalScroller(false);
        detail_scroll.setScrollerStyle(NSScrollerStyle::Overlay);
        let detail_doc = FlippedView::new(
            CGRect::new(CGPoint::ZERO, CGSize::new(DETAIL_W, WIN_H)),
            mtm,
        );
        detail_scroll.setDocumentView(Some(&detail_doc));
        root.addSubview(&detail_scroll);

        let t_alloc = mtm
            .alloc::<SettingsTarget>()
            .set_ivars(SettingsTargetIvars {
                on_resign: RefCell::new(None),
                on_close: RefCell::new(None),
                on_fire: RefCell::new(None),
            });
        let target: Retained<SettingsTarget> = unsafe { msg_send![super(t_alloc), init] };

        let ctrl = Rc::new(Self {
            window,
            sidebar,
            divider,
            _detail_scroll: detail_scroll,
            detail_doc,
            target,
            actions: Rc::new(RefCell::new(Vec::new())),
            active_tab: Cell::new(SettingsTab::General),
            snapshot: RefCell::new(initial),
            recording_slot: Cell::new(None),
            key_monitor: RefCell::new(None),
            on_event,
        });

        let weak = Rc::downgrade(&ctrl);
        *ctrl.target.ivars().on_fire.borrow_mut() =
            Some(Box::new(move |idx: usize, sender: &AnyObject| {
                let Some(c) = weak.upgrade() else { return };
                let Some(mtm) = MainThreadMarker::new() else {
                    return;
                };
                let act = c.actions.borrow().get(idx).cloned();
                if let Some(a) = act {
                    c.handle_control_action(a, sender, mtm);
                }
            }));

        let weak = Rc::downgrade(&ctrl);
        *ctrl.target.ivars().on_resign.borrow_mut() = Some(Box::new(move || {
            if let Some(c) = weak.upgrade()
                && c.recording_slot.get().is_some()
            {
                c.stop_hotkey_recording();
                c.rebuild_all(mtm);
            }
        }));
        let weak = Rc::downgrade(&ctrl);
        ctrl.target.ivars().on_close.replace(Some(Box::new(move || {
            if let Some(controller) = weak.upgrade() {
                controller.stop_hotkey_recording();
                (controller.on_event)(SettingsEvent::Closed(controller.active_tab.get()));
            }
        })));
        ctrl.window
            .setDelegate(Some(ProtocolObject::from_ref(&*ctrl.target)));
        ctrl
    }

    pub fn show(
        self: &Rc<Self>,
        tab: Option<SettingsTab>,
        snapshot: SettingsSnapshot,
        mtm: MainThreadMarker,
    ) {
        if let Some(t) = tab {
            self.active_tab.set(t);
        }
        *self.snapshot.borrow_mut() = snapshot;
        self.stop_hotkey_recording();
        self.rebuild_all(mtm);

        // Always compute outer frame via `frameRectForContentRect` so the 28pt macOS titlebar
        // NEVER compresses or clips the 744x556 content region!
        let vf = active_screen_visible_frame(mtm);
        let content_rect = CGRect::new(
            CGPoint::new(
                vf.origin.x + (vf.size.width - WIN_W) * 0.5,
                vf.origin.y + (vf.size.height - WIN_H) * 0.54,
            ),
            CGSize::new(WIN_W, WIN_H),
        );
        let outer_rect = self.window.frameRectForContentRect(content_rect);
        self.window.setFrame_display(outer_rect, true);

        activate_reko_app(mtm);
        self.window.orderFrontRegardless();
        self.window.makeKeyAndOrderFront(None);
    }

    pub fn is_visible(&self) -> bool {
        self.window.isVisible()
    }

    pub(super) fn window(&self) -> &NSWindow {
        &self.window
    }

    pub(super) fn set_backup_active(self: &Rc<Self>, active: bool, mtm: MainThreadMarker) {
        self.snapshot.borrow_mut().backing_up = active;
        self.rebuild_all(mtm);
    }
    pub fn refresh(self: &Rc<Self>, snapshot: SettingsSnapshot, mtm: MainThreadMarker) {
        *self.snapshot.borrow_mut() = snapshot;
        if self.window.isVisible() {
            self.rebuild_all(mtm);
        }
    }

    fn lang(&self) -> Lang {
        Lang::resolve(self.snapshot.borrow().settings.language)
    }

    fn theme_mode(&self) -> ThemeMode {
        self.snapshot.borrow().settings.theme
    }

    fn palette(&self, mtm: MainThreadMarker) -> ThemePalette {
        ThemePalette::resolve(self.theme_mode(), mtm)
    }

    fn register(&self, action: ControlAction) -> isize {
        let mut list = self.actions.borrow_mut();
        let idx = list.len();
        list.push(action);
        idx as isize
    }

    fn wire_control(&self, ctrl: &AnyObject, action: ControlAction) {
        let tag = self.register(action);
        unsafe {
            let _: () = msg_send![ctrl, setTag: tag];
            let _: () = msg_send![ctrl, setTarget: &*self.target];
            let _: () = msg_send![ctrl, setAction: sel!(onSettingsAction:)];
        }
    }

    fn rebuild_all(self: &Rc<Self>, mtm: MainThreadMarker) {
        let lang = self.lang();
        let mode = self.theme_mode();
        apply_window_appearance(&self.window, mode);
        self.window
            .setTitle(&NSString::from_str(lang.t("Reko 设置", "Reko Settings")));

        let pal = self.palette(mtm);
        set_view_bg(
            &self.sidebar,
            pal.surface_sidebar.0,
            pal.surface_sidebar.1,
            pal.surface_sidebar.2,
            pal.surface_sidebar.3,
            0.0,
        );
        set_view_bg(
            &self.divider,
            pal.hairline.0,
            pal.hairline.1,
            pal.hairline.2,
            pal.hairline.3,
            0.0,
        );

        self.actions.borrow_mut().clear();
        self.rebuild_sidebar(lang, pal, mtm);
        self.rebuild_detail_pane(lang, pal, mtm);
    }

    fn rebuild_sidebar(&self, lang: Lang, pal: ThemePalette, mtm: MainThreadMarker) {
        clear_subviews(&self.sidebar);

        let title = make_label(
            "Reko",
            CGRect::new(CGPoint::new(18.0, 20.0), CGSize::new(164.0, 22.0)),
            17.0,
            unsafe { NSFontWeightSemibold },
            &ThemePalette::color(pal.text_primary),
            mtm,
        );
        self.sidebar.addSubview(&title);

        let sub = make_label(
            lang.t("原生剪贴板与瞬时召回", "Native Clipboard Recall"),
            CGRect::new(CGPoint::new(18.0, 44.0), CGSize::new(164.0, 15.0)),
            11.0,
            unsafe { NSFontWeightRegular },
            &ThemePalette::color(pal.text_secondary),
            mtm,
        );
        self.sidebar.addSubview(&sub);

        // macOS System Settings-style icon badges + padded labels
        type TabSpec<'a> = (SettingsTab, &'a str, &'a str, (f64, f64, f64));
        let tabs: [TabSpec<'_>; 6] = [
            (
                SettingsTab::General,
                lang.t("常规与外观", "General"),
                "gearshape.fill",
                (0.36, 0.52, 0.96),
            ),
            (
                SettingsTab::Shortcuts,
                lang.t("快捷键与粘贴", "Shortcuts & Paste"),
                "command",
                (0.56, 0.36, 0.94),
            ),
            (
                SettingsTab::History,
                lang.t("历史与分组", "History & Pinboards"),
                "clock.arrow.circlepath",
                (0.16, 0.70, 0.52),
            ),
            (
                SettingsTab::Privacy,
                lang.t("隐私与黑名单", "Privacy & Rules"),
                "hand.raised.fill",
                (0.92, 0.56, 0.16),
            ),
            (
                SettingsTab::OcrBackup,
                lang.t("OCR 与备份", "OCR & Backup"),
                "text.viewfinder",
                (0.14, 0.64, 0.86),
            ),
            (
                SettingsTab::About,
                lang.t("关于与更新", "About & Updates"),
                "info.circle.fill",
                (0.46, 0.52, 0.62),
            ),
        ];

        let active = self.active_tab.get();
        let mut y = 76.0;
        for (tab, label, sym, badge_rgb) in tabs {
            let is_sel = tab == active;
            let row = FlippedView::new(
                CGRect::new(CGPoint::new(12.0, y), CGSize::new(SIDEBAR_W - 24.0, 34.0)),
                mtm,
            );
            if is_sel {
                set_view_bg(
                    &row,
                    pal.accent_bg.0,
                    pal.accent_bg.1,
                    pal.accent_bg.2,
                    pal.accent_bg.3,
                    8.0,
                );
            }

            let badge = FlippedView::new(
                CGRect::new(CGPoint::new(8.0, 6.0), CGSize::new(22.0, 22.0)),
                mtm,
            );
            if is_sel {
                set_view_bg(&badge, 1.0, 1.0, 1.0, 0.22, 6.0);
            } else {
                set_view_bg(&badge, badge_rgb.0, badge_rgb.1, badge_rgb.2, 0.92, 6.0);
            }
            if let Some(img) = sf_symbol(sym, 12.0) {
                img.setTemplate(true);
                let iv = NSImageView::initWithFrame(
                    mtm.alloc::<NSImageView>(),
                    CGRect::new(CGPoint::new(4.0, 4.0), CGSize::new(14.0, 14.0)),
                );
                iv.setImageScaling(NSImageScaling::ScaleProportionallyDown);
                iv.setContentTintColor(Some(&NSColor::whiteColor()));
                iv.setImage(Some(&img));
                badge.addSubview(&iv);
            }
            row.addSubview(&badge);

            let lbl_color = if is_sel {
                NSColor::whiteColor()
            } else {
                ThemePalette::color(pal.text_primary)
            };
            let lbl = make_label(
                label,
                CGRect::new(CGPoint::new(38.0, 8.0), CGSize::new(SIDEBAR_W - 70.0, 18.0)),
                13.0,
                unsafe {
                    if is_sel {
                        NSFontWeightSemibold
                    } else {
                        NSFontWeightMedium
                    }
                },
                &lbl_color,
                mtm,
            );
            row.addSubview(&lbl);

            // Transparent full-row hit button
            let hit = NSButton::initWithFrame(
                mtm.alloc::<NSButton>(),
                CGRect::new(CGPoint::ZERO, CGSize::new(SIDEBAR_W - 24.0, 34.0)),
            );
            hit.setBordered(false);
            hit.setTitle(&NSString::from_str(""));
            hit.setTransparent(true);
            self.wire_control(&hit, ControlAction::SelectTab(tab));
            row.addSubview(&hit);

            self.sidebar.addSubview(&row);
            y += 38.0;
        }

        // Bottom live TCC status capsule with generous bottom clearance (16pt)
        let snap = self.snapshot.borrow();
        let trusted = is_accessibility_trusted();
        let (dot_rgba, status_txt) = if snap.settings.auto_paste && !trusted {
            (
                (0.96, 0.66, 0.14, 1.0),
                lang.t("自动粘贴需重授权", "Auto-Paste Needs Fix"),
            )
        } else if snap.settings.auto_paste && trusted {
            (
                (0.20, 0.80, 0.52, 1.0),
                lang.t("自动粘贴已就绪", "Auto-Paste Ready"),
            )
        } else {
            (
                (0.32, 0.58, 0.96, 1.0),
                lang.t("零权限仅复制模式", "Zero-Permission Copy"),
            )
        };
        let pill = FlippedView::new(
            CGRect::new(
                CGPoint::new(12.0, WIN_H - 48.0),
                CGSize::new(SIDEBAR_W - 24.0, 32.0),
            ),
            mtm,
        );
        set_view_bg(
            &pill,
            pal.surface_card.0,
            pal.surface_card.1,
            pal.surface_card.2,
            pal.surface_card.3,
            8.0,
        );
        set_view_border(
            &pill,
            pal.surface_card_border.0,
            pal.surface_card_border.1,
            pal.surface_card_border.2,
            pal.surface_card_border.3,
            0.5,
        );
        let dot = FlippedView::new(
            CGRect::new(CGPoint::new(11.0, 12.0), CGSize::new(8.0, 8.0)),
            mtm,
        );
        set_view_bg(&dot, dot_rgba.0, dot_rgba.1, dot_rgba.2, dot_rgba.3, 4.0);
        pill.addSubview(&dot);
        let st = make_label(
            status_txt,
            CGRect::new(CGPoint::new(26.0, 8.0), CGSize::new(SIDEBAR_W - 56.0, 16.0)),
            11.0,
            unsafe { NSFontWeightMedium },
            &ThemePalette::color(pal.text_secondary),
            mtm,
        );
        pill.addSubview(&st);
        self.sidebar.addSubview(&pill);
    }

    fn rebuild_detail_pane(&self, lang: Lang, pal: ThemePalette, mtm: MainThreadMarker) {
        clear_subviews(&self.detail_doc);

        let content_h = match self.active_tab.get() {
            SettingsTab::General => self.build_general_tab(lang, pal, mtm),
            SettingsTab::Shortcuts => self.build_shortcuts_tab(lang, pal, mtm),
            SettingsTab::History => self.build_history_tab(lang, pal, mtm),
            SettingsTab::Privacy => self.build_privacy_tab(lang, pal, mtm),
            SettingsTab::OcrBackup => self.build_ocr_backup_tab(lang, pal, mtm),
            SettingsTab::About => self.build_about_tab(lang, pal, mtm),
        };

        self.detail_doc.setFrame(CGRect::new(
            CGPoint::ZERO,
            CGSize::new(DETAIL_W, content_h.max(WIN_H)),
        ));
        self.detail_doc.scrollPoint(CGPoint::ZERO);
    }

    fn handle_control_action(
        self: &Rc<Self>,
        action: ControlAction,
        sender: &AnyObject,
        mtm: MainThreadMarker,
    ) {
        let mut settings = self.snapshot.borrow().settings.clone();
        let changed;

        match action {
            ControlAction::SelectTab(tab) => {
                self.active_tab.set(tab);
                self.stop_hotkey_recording();
                self.rebuild_all(mtm);
                return;
            }
            ControlAction::ChangeLanguage => {
                settings.language = match popup_index(sender) {
                    1 => AppLanguage::ZhHans,
                    2 => AppLanguage::En,
                    _ => AppLanguage::System,
                };
                changed = true;
            }
            ControlAction::ChangeTheme => {
                settings.theme = match popup_index(sender) {
                    1 => ThemeMode::Light,
                    2 => ThemeMode::Dark,
                    _ => ThemeMode::System,
                };
                changed = true;
            }
            ControlAction::ToggleLaunchAtLogin => {
                settings.launch_at_login = switch_is_on(sender);
                changed = true;
            }
            ControlAction::ToggleMenuBarIcon => {
                settings.show_menu_bar_icon = switch_is_on(sender);
                changed = true;
            }
            ControlAction::ChangeLayoutMode => {
                settings.layout_mode = match popup_index(sender) {
                    1 => LayoutMode::VerticalCompact,
                    2 => LayoutMode::HorizontalBottom,
                    _ => LayoutMode::VerticalSplit,
                };
                changed = true;
            }
            ControlAction::ChangePopupPosition => {
                settings.popup_position = if popup_index(sender) == 1 {
                    PopupPosition::FollowCursor
                } else {
                    PopupPosition::ScreenCenter
                };
                changed = true;
            }
            ControlAction::RecordSummonHotkey => {
                self.start_hotkey_recording(1, mtm);
                return;
            }
            ControlAction::RecordStackHotkey => {
                self.start_hotkey_recording(2, mtm);
                return;
            }
            ControlAction::ResetDefaultHotkeys => {
                self.stop_hotkey_recording();
                settings.summon_hotkey = HotKeySpec::default_summon();
                settings.stack_hotkey = HotKeySpec::default_paste_stack();
                changed = true;
            }
            ControlAction::TogglePlainTextDefault => {
                settings.plain_text_default = switch_is_on(sender);
                changed = true;
            }
            ControlAction::ToggleAutoPaste => {
                let on = switch_is_on(sender);
                settings.auto_paste = on;
                if on && !is_accessibility_trusted() {
                    let _ = prompt_accessibility_permission();
                }
                changed = true;
            }
            ControlAction::PromptAccessibility => {
                let _ = prompt_accessibility_permission();
                open_accessibility_settings();
                return;
            }
            ControlAction::OpenAccessibilityPrefs => {
                open_accessibility_settings();
                return;
            }
            ControlAction::RecheckAccessibility => {
                (self.on_event)(SettingsEvent::RefreshAll);
                self.rebuild_all(mtm);
                return;
            }
            ControlAction::ChangeMaxItems => {
                settings.max_items = match popup_index(sender) {
                    0 => 200,
                    1 => 500,
                    2 => 1000,
                    _ => 5000,
                };
                changed = true;
            }
            ControlAction::ChangeMaxImageMb => {
                settings.max_image_disk_mb = match popup_index(sender) {
                    0 => 200,
                    1 => 500,
                    2 => 1024,
                    _ => 2048,
                };
                changed = true;
            }
            ControlAction::ChangeExpireDays => {
                settings.expire_days = match popup_index(sender) {
                    1 => 7,
                    2 => 30,
                    3 => 90,
                    _ => 0,
                };
                changed = true;
            }
            ControlAction::ChangeStackOrder => {
                settings.stack_order = if popup_index(sender) == 1 {
                    StackOrder::Lifo
                } else {
                    StackOrder::Fifo
                };
                changed = true;
            }
            ControlAction::ToggleClearSystemPb => {
                settings.clear_system_pasteboard_on_clear = switch_is_on(sender);
                changed = true;
            }
            ControlAction::ClearHistory => {
                (self.on_event)(SettingsEvent::ClearUnpinnedHistory);
                return;
            }
            ControlAction::CreatePinboard => {
                (self.on_event)(SettingsEvent::PromptCreatePinboard);
                return;
            }
            ControlAction::DeletePinboard(id) => {
                (self.on_event)(SettingsEvent::DeletePinboard(id));
                return;
            }
            ControlAction::ToggleIgnorePasswordManagers => {
                settings.ignore_password_managers = switch_is_on(sender);
                changed = true;
            }
            ControlAction::PickIgnoredApp => {
                (self.on_event)(SettingsEvent::PickIgnoredApp);
                return;
            }
            ControlAction::RemoveIgnoredApp(bid) => {
                (self.on_event)(SettingsEvent::RemoveIgnoredApp(bid));
                return;
            }
            ControlAction::ToggleOcrEnabled => {
                settings.ocr_enabled = switch_is_on(sender);
                changed = true;
            }
            ControlAction::RescanOcr => {
                (self.on_event)(SettingsEvent::TriggerOcrRescan);
                return;
            }
            ControlAction::ExportPlain => {
                (self.on_event)(SettingsEvent::ExportBackup { encrypted: false });
                return;
            }
            ControlAction::ExportEncrypted => {
                (self.on_event)(SettingsEvent::ExportBackup { encrypted: true });
                return;
            }
            ControlAction::CancelBackup => return (self.on_event)(SettingsEvent::CancelBackup),
            ControlAction::ImportBackup => {
                (self.on_event)(SettingsEvent::ImportBackup);
                return;
            }
            ControlAction::ToggleAutoCheckUpdates => {
                save_auto_check_pref(switch_is_on(sender));
                return;
            }
            ControlAction::CheckUpdatesNow => {
                start_update_check(true);
                return;
            }
            ControlAction::CopyDiagnostics => {
                let (ver, build, _) = current_bundle_info(env!("CARGO_PKG_VERSION"));
                let diag = format!(
                    "Reko v{ver} (Build {build}, {}), Accessibility={}",
                    current_release_arch(),
                    is_accessibility_trusted()
                );
                if write_plain_text_to_pasteboard(&diag).is_err() {
                    let lang = Lang::resolve(settings.language);
                    mistkit::ui::updater::show_info_alert(
                        lang.t("复制诊断信息失败", "Couldn’t copy diagnostics"),
                        lang.t("请稍后再试。", "Please try again."),
                        mtm,
                    );
                }
                return;
            }
            ControlAction::OpenIssues => {
                open_external_url(ISSUES_PAGE_URL);
                return;
            }
        }

        if changed {
            (self.on_event)(SettingsEvent::SettingsUpdated(settings));
        }
    }

    fn start_hotkey_recording(self: &Rc<Self>, slot: u8, mtm: MainThreadMarker) {
        self.stop_hotkey_recording();
        (self.on_event)(SettingsEvent::SetHotkeysSuspended(true));
        self.recording_slot.set(Some(slot));
        self.rebuild_all(mtm);
        activate_reko_app(mtm);
        self.window.makeKeyAndOrderFront(None);

        let weak = Rc::downgrade(self);
        let block =
            block2::RcBlock::new(move |event: std::ptr::NonNull<NSEvent>| -> *mut NSEvent {
                let ev = unsafe { event.as_ref() };
                let Some(controller) = weak.upgrade() else {
                    return event.as_ptr();
                };
                if !controller.window.isKeyWindow()
                    || ev.window(mtm).as_deref() != Some(&*controller.window)
                {
                    return event.as_ptr();
                }
                let key_code = ev.keyCode() as u32;
                let flags = ev.modifierFlags();
                if key_code == 53 {
                    if let Some(c) = weak.upgrade() {
                        c.stop_hotkey_recording();
                        if let Some(m) = MainThreadMarker::new() {
                            c.rebuild_all(m);
                        }
                    }
                    return std::ptr::null_mut();
                }
                let mut mods = 0u32;
                if flags.contains(NSEventModifierFlags::Command) {
                    mods |= MOD_CMD;
                }
                if flags.contains(NSEventModifierFlags::Option) {
                    mods |= MOD_OPT;
                }
                if flags.contains(NSEventModifierFlags::Shift) {
                    mods |= MOD_SHIFT;
                }
                if flags.contains(NSEventModifierFlags::Control) {
                    mods |= MOD_CTRL;
                }
                if mods == 0 {
                    return std::ptr::null_mut();
                }
                let spec = HotKeySpec {
                    key_code,
                    modifiers: mods,
                };
                if let Some(c) = weak.upgrade() {
                    c.stop_hotkey_recording();
                    let mut s = c.snapshot.borrow().settings.clone();
                    if slot == 1 {
                        s.summon_hotkey = spec;
                    } else {
                        s.stack_hotkey = spec;
                    }
                    (c.on_event)(SettingsEvent::SettingsUpdated(s));
                }
                std::ptr::null_mut()
            });

        let mon = unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &block)
        };
        let installed = mon.is_some();
        *self.key_monitor.borrow_mut() = mon;
        if !installed {
            self.stop_hotkey_recording();
            self.rebuild_all(mtm);
        }
    }

    fn stop_hotkey_recording(&self) {
        let was_recording = self.recording_slot.replace(None).is_some();
        if let Some(mon) = self.key_monitor.borrow_mut().take() {
            unsafe {
                NSEvent::removeMonitor(&mon);
            }
        }
        if was_recording {
            (self.on_event)(SettingsEvent::SetHotkeysSuspended(false));
        }
    }
}

fn switch_is_on(sender: &AnyObject) -> bool {
    let state: isize = unsafe { msg_send![sender, state] };
    state == NSControlStateValueOn
}

fn popup_index(sender: &AnyObject) -> isize {
    unsafe { msg_send![sender, indexOfSelectedItem] }
}

fn clear_subviews(view: &NSView) {
    let subs = view.subviews();
    for i in (0..subs.count()).rev() {
        subs.objectAtIndex(i).removeFromSuperview();
    }
}
