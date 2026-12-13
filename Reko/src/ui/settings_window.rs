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
use crate::ui::updater_ui::{
    current_bundle_info, load_auto_check_pref, save_auto_check_pref, start_update_check,
};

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
    on_fire: RefCell<Option<SettingsFireCb>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SettingsTargetIvars]
    pub struct SettingsTarget;

    unsafe impl NSObjectProtocol for SettingsTarget {}

    unsafe impl NSWindowDelegate for SettingsTarget {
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
        ctrl.window
            .setDelegate(Some(ProtocolObject::from_ref(&*ctrl.target)));
        ctrl.rebuild_all(mtm);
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

    fn build_general_tab(&self, lang: Lang, pal: ThemePalette, mtm: MainThreadMarker) -> f64 {
        let s = self.snapshot.borrow().settings.clone();
        let mut y = 24.0;
        self.add_heading(lang.t("常规与外观", "General & Appearance"), y, pal, mtm);
        y += 38.0;

        // Card 1: Language & Theme
        let card0 = self.make_card(y, ROW_H * 2.0, pal, mtm);
        let lang_idx = match s.language {
            AppLanguage::System => 0,
            AppLanguage::ZhHans => 1,
            AppLanguage::En => 2,
        };
        self.add_popup_row(
            &card0,
            lang.t("界面语言", "Interface Language"),
            lang.t(
                "即时生效，无需重启应用",
                "Applies immediately without restarting",
            ),
            &[lang.t("跟随系统", "Follow System"), "简体中文", "English"],
            lang_idx,
            0.0,
            pal,
            ControlAction::ChangeLanguage,
            mtm,
        );
        self.add_hairline(&card0, ROW_H, pal, mtm);
        let theme_idx = match s.theme {
            ThemeMode::System => 0,
            ThemeMode::Light => 1,
            ThemeMode::Dark => 2,
        };
        self.add_popup_row(
            &card0,
            lang.t("外观主题", "Appearance"),
            lang.t(
                "控制浮窗、设置面板与提示条的深浅色外观",
                "Controls Light/Dark look across all windows",
            ),
            &[
                lang.t("跟随系统", "Follow System"),
                lang.t("浅色模式", "Light"),
                lang.t("深色模式", "Dark"),
            ],
            theme_idx,
            ROW_H,
            pal,
            ControlAction::ChangeTheme,
            mtm,
        );
        self.detail_doc.addSubview(&card0);
        y += ROW_H * 2.0 + 16.0;

        // Card 2: Startup & Menu Bar
        let card1 = self.make_card(y, ROW_H * 2.0, pal, mtm);
        self.add_switch_row(
            &card1,
            lang.t("登录 macOS 时静默后台自启", "Launch silently at login"),
            lang.t(
                "通过 LaunchAgents 启动，无 Dock 图标打扰",
                "Uses ~/Library/LaunchAgents/dev.reko.app.plist",
            ),
            s.launch_at_login,
            0.0,
            pal,
            ControlAction::ToggleLaunchAtLogin,
            mtm,
        );
        self.add_hairline(&card1, ROW_H, pal, mtm);
        self.add_switch_row(
            &card1,
            lang.t("在顶部菜单栏显示 Reko 图标", "Show Reko icon in menu bar"),
            lang.t(
                "便于快速唤起浮窗、暂停监听或打开设置",
                "Quick access to history, pause mode, and settings",
            ),
            s.show_menu_bar_icon,
            ROW_H,
            pal,
            ControlAction::ToggleMenuBarIcon,
            mtm,
        );
        self.detail_doc.addSubview(&card1);
        y += ROW_H * 2.0 + 16.0;

        // Card 3: Panel Layout & Position
        let card2 = self.make_card(y, ROW_H * 2.0, pal, mtm);
        let layout_idx = match s.layout_mode {
            LayoutMode::VerticalSplit => 0,
            LayoutMode::VerticalCompact => 1,
            LayoutMode::HorizontalBottom => 2,
        };
        self.add_popup_row(
            &card2,
            lang.t("浮窗默认布局形态", "Default panel layout"),
            lang.t(
                "也可在浮窗右上角一键切换",
                "Can also be toggled directly from the panel",
            ),
            &[
                lang.t("垂直双栏（列表 + 预览）", "Vertical Split (List + Preview)"),
                lang.t("垂直紧凑单栏", "Vertical Compact"),
                lang.t("底部横向大卡片（Paste 风格）", "Bottom Horizontal Cards"),
            ],
            layout_idx,
            0.0,
            pal,
            ControlAction::ChangeLayoutMode,
            mtm,
        );
        self.add_hairline(&card2, ROW_H, pal, mtm);
        let pos_idx = match s.popup_position {
            PopupPosition::ScreenCenter => 0,
            PopupPosition::FollowCursor => 1,
        };
        self.add_popup_row(
            &card2,
            lang.t("垂直浮窗弹出位置", "Vertical panel placement"),
            lang.t(
                "底部横向栏固定在活跃屏幕底部",
                "Horizontal bar always anchors at screen bottom",
            ),
            &[
                lang.t(
                    "活跃屏幕居中偏上（推荐）",
                    "Active Screen Center (Recommended)",
                ),
                lang.t("跟随鼠标光标附近弹出", "Follow Mouse Cursor"),
            ],
            pos_idx,
            ROW_H,
            pal,
            ControlAction::ChangePopupPosition,
            mtm,
        );
        self.detail_doc.addSubview(&card2);
        y += ROW_H * 2.0 + 28.0;
        y
    }

    fn build_shortcuts_tab(&self, lang: Lang, pal: ThemePalette, mtm: MainThreadMarker) -> f64 {
        let s = self.snapshot.borrow().settings.clone();
        let trusted = is_accessibility_trusted();
        let mut y = 24.0;
        self.add_heading(
            lang.t("快捷键与自动粘贴", "Shortcuts & Auto-Paste"),
            y,
            pal,
            mtm,
        );
        y += 38.0;

        if s.auto_paste && !trusted {
            let banner = self.make_card(y, 102.0, pal, mtm);
            set_view_bg(
                &banner,
                pal.amber_bg.0,
                pal.amber_bg.1,
                pal.amber_bg.2,
                pal.amber_bg.3,
                12.0,
            );
            set_view_border(
                &banner,
                pal.amber_border.0,
                pal.amber_border.1,
                pal.amber_border.2,
                pal.amber_border.3,
                1.0,
            );
            let title = make_label(
                lang.t(
                    "⚠ 辅助功能授权未生效（当前已自动降级为「仅复制」）",
                    "⚠ Accessibility permission missing (degraded to Copy-Only)",
                ),
                CGRect::new(CGPoint::new(16.0, 12.0), CGSize::new(CARD_W - 32.0, 18.0)),
                12.5,
                unsafe { NSFontWeightSemibold },
                &ThemePalette::color(pal.amber_text),
                mtm,
            );
            banner.addSubview(&title);
            let desc = make_multiline_label(
                lang.t(
                    "若刚刚更新了 ad-hoc 版本，请在系统设置「辅助功能」中先取消再重新勾选 Reko，完成后点击右侧重新检测。",
                    "After updating an ad-hoc build, toggle Reko off and back on in System Settings → Accessibility, then recheck.",
                ),
                CGRect::new(CGPoint::new(16.0, 32.0), CGSize::new(CARD_W - 32.0, 32.0)),
                11.0,
                unsafe { NSFontWeightRegular },
                &ThemePalette::color(pal.text_secondary),
                2,
                mtm,
            );
            banner.addSubview(&desc);

            let open_btn = make_pill_button(
                lang.t("打开辅助功能设置", "Open Accessibility"),
                CGRect::new(CGPoint::new(16.0, 68.0), CGSize::new(138.0, 24.0)),
                pal.accent_bg,
                &NSColor::whiteColor(),
                11.0,
                unsafe { NSFontWeightSemibold },
                6.0,
                mtm,
            );
            self.wire_control(&open_btn, ControlAction::OpenAccessibilityPrefs);
            banner.addSubview(&open_btn);

            let recheck_btn = make_pill_button(
                lang.t("重新检测权限", "Recheck Status"),
                CGRect::new(CGPoint::new(162.0, 68.0), CGSize::new(112.0, 24.0)),
                pal.surface_pill,
                &ThemePalette::color(pal.text_primary),
                11.0,
                unsafe { NSFontWeightMedium },
                6.0,
                mtm,
            );
            self.wire_control(&recheck_btn, ControlAction::RecheckAccessibility);
            banner.addSubview(&recheck_btn);

            self.detail_doc.addSubview(&banner);
            y += 116.0;
        }

        // Hotkeys card
        let hk_card = self.make_card(y, ROW_H * 2.0 + 48.0, pal, mtm);
        let rec = self.recording_slot.get();
        self.add_button_row(
            &hk_card,
            lang.t("唤起剪贴板历史浮窗", "Summon Clipboard Panel"),
            if rec == Some(1) {
                lang.t(
                    "请直接按下包含 ⌘ / ⌥ / ⌃ / ⇧ 的新组合键（按 Esc 取消）",
                    "Press a combo with ⌘ / ⌥ / ⌃ / ⇧ (Esc to cancel)",
                )
            } else {
                lang.t(
                    "零权限全局热键 · 点击右侧按钮可随时自定义",
                    "Zero-permission global hotkey · Click to rebind",
                )
            },
            if rec == Some(1) {
                lang.t("正在录制…", "Press Keys…").to_string()
            } else {
                s.summon_hotkey.display_string()
            },
            rec == Some(1),
            0.0,
            pal,
            ControlAction::RecordSummonHotkey,
            mtm,
        );
        self.add_hairline(&hk_card, ROW_H, pal, mtm);
        self.add_button_row(
            &hk_card,
            lang.t("连续粘贴队列（Paste Stack）", "Paste Stack Hotkey"),
            if rec == Some(2) {
                lang.t(
                    "请直接按下包含 ⌘ / ⌥ / ⌃ / ⇧ 的新组合键（按 Esc 取消）",
                    "Press a combo with ⌘ / ⌥ / ⌃ / ⇧ (Esc to cancel)",
                )
            } else {
                lang.t(
                    "未开启时启动队列采集；已开启时依次粘贴下一项",
                    "Starts queue recording, or pops & pastes next item",
                )
            },
            if rec == Some(2) {
                lang.t("正在录制…", "Press Keys…").to_string()
            } else {
                s.stack_hotkey.display_string()
            },
            rec == Some(2),
            ROW_H,
            pal,
            ControlAction::RecordStackHotkey,
            mtm,
        );
        self.add_hairline(&hk_card, ROW_H * 2.0, pal, mtm);
        let reset_btn = make_pill_button(
            lang.t("恢复默认快捷键 (⌥V / ⌃⌥V)", "Reset Defaults (⌥V / ⌃⌥V)"),
            CGRect::new(
                CGPoint::new(16.0, ROW_H * 2.0 + 11.0),
                CGSize::new(200.0, 26.0),
            ),
            pal.surface_pill,
            &ThemePalette::color(pal.text_primary),
            11.5,
            unsafe { NSFontWeightMedium },
            7.0,
            mtm,
        );
        self.wire_control(&reset_btn, ControlAction::ResetDefaultHotkeys);
        hk_card.addSubview(&reset_btn);
        self.detail_doc.addSubview(&hk_card);
        y += ROW_H * 2.0 + 64.0;

        // Auto-paste & plain-text card
        let p_card = self.make_card(y, ROW_H * 3.0, pal, mtm);
        self.add_switch_row(
            &p_card,
            lang.t(
                "选中后自动向原窗口发送 ⌘V 粘贴",
                "Auto-paste (⌘V) into previous app",
            ),
            if trusted {
                lang.t(
                    "已获辅助功能授权 · 双击或回车后自动粘贴到原窗口",
                    "Accessibility granted · Double-click or Enter pastes automatically",
                )
            } else {
                lang.t(
                    "可选增强（需辅助功能权限）；未授权时自动降级为「仅复制」",
                    "Optional (requires Accessibility); degrades cleanly to Copy-Only",
                )
            },
            s.auto_paste,
            0.0,
            pal,
            ControlAction::ToggleAutoPaste,
            mtm,
        );
        self.add_hairline(&p_card, ROW_H, pal, mtm);
        self.add_switch_row(
            &p_card,
            lang.t(
                "回车默认粘贴纯文本（⇧⏎ 保留富文本）",
                "Plain text by default (⇧⏎ for rich text)",
            ),
            lang.t(
                "关闭后互换行为：回车保留原始格式，⇧⏎ 强制纯文本",
                "Turn off to swap: Enter keeps rich formatting, ⇧⏎ pastes plain text",
            ),
            s.plain_text_default,
            ROW_H,
            pal,
            ControlAction::TogglePlainTextDefault,
            mtm,
        );
        self.add_hairline(&p_card, ROW_H * 2.0, pal, mtm);
        self.add_button_row(
            &p_card,
            lang.t("辅助功能权限状态", "Accessibility Permission"),
            if trusted {
                lang.t(
                    "当前状态：已授权（AXIsProcessTrusted = true）",
                    "Status: Granted (AXIsProcessTrusted = true)",
                )
            } else {
                lang.t(
                    "当前状态：未授权（核心剪贴板与 OCR 搜字零权限可用）",
                    "Status: Not granted (core history & OCR work with zero permissions)",
                )
            },
            if trusted {
                lang.t("打开系统设置", "Open Settings").to_string()
            } else {
                lang.t("申请授权", "Grant Access").to_string()
            },
            false,
            ROW_H * 2.0,
            pal,
            if trusted {
                ControlAction::OpenAccessibilityPrefs
            } else {
                ControlAction::PromptAccessibility
            },
            mtm,
        );
        self.detail_doc.addSubview(&p_card);
        y += ROW_H * 3.0 + 28.0;
        y
    }

    fn build_history_tab(&self, lang: Lang, pal: ThemePalette, mtm: MainThreadMarker) -> f64 {
        let snap = self.snapshot.borrow();
        let s = snap.settings.clone();
        let pinboards = snap.pinboards.clone();
        let stats = snap.db_stats;
        let disk_bytes = snap.disk_bytes;
        drop(snap);

        let mut y = 24.0;
        self.add_heading(
            lang.t("历史保留与分组收藏夹", "History & Pinboards"),
            y,
            pal,
            mtm,
        );
        y += 38.0;

        let card = self.make_card(y, ROW_H * 4.0, pal, mtm);
        let max_idx = match s.max_items {
            0..=200 => 0,
            201..=500 => 1,
            501..=1000 => 2,
            _ => 3,
        };
        self.add_popup_row(
            &card,
            lang.t("历史记录最大保留条数", "Maximum history items"),
            lang.t(
                "已置顶与 Pinboard 分组条目始终豁免淘汰",
                "Pinned items and Pinboards are always exempt",
            ),
            &[
                lang.t("200 条", "200 items"),
                lang.t("500 条（推荐）", "500 items (Recommended)"),
                lang.t("1,000 条", "1,000 items"),
                lang.t("5,000 条", "5,000 items"),
            ],
            max_idx,
            0.0,
            pal,
            ControlAction::ChangeMaxItems,
            mtm,
        );
        self.add_hairline(&card, ROW_H, pal, mtm);
        let img_idx = match s.max_image_disk_mb {
            0..=200 => 0,
            201..=500 => 1,
            501..=1024 => 2,
            _ => 3,
        };
        let storage_sub = match lang {
            Lang::Zh => format!(
                "当前共 {} 条（置顶 {} / 图片 {}），本地占用 {}",
                stats.total_items,
                stats.pinned_items,
                stats.image_items,
                format_byte_size(disk_bytes as i64)
            ),
            Lang::En => format!(
                "{} items ({} pinned / {} images), using {}",
                stats.total_items,
                stats.pinned_items,
                stats.image_items,
                format_byte_size(disk_bytes as i64)
            ),
        };
        self.add_popup_row(
            &card,
            lang.t("图片缓存磁盘上限", "Image disk cache limit"),
            &storage_sub,
            &[
                "200 MB",
                lang.t("500 MB（推荐）", "500 MB (Recommended)"),
                "1 GB",
                "2 GB",
            ],
            img_idx,
            ROW_H,
            pal,
            ControlAction::ChangeMaxImageMb,
            mtm,
        );
        self.add_hairline(&card, ROW_H * 2.0, pal, mtm);
        let exp_idx = match s.expire_days {
            0 => 0,
            1..=7 => 1,
            8..=30 => 2,
            _ => 3,
        };
        self.add_popup_row(
            &card,
            lang.t("按天数自动清理旧记录", "Auto-expire older items"),
            lang.t(
                "超过指定天数未使用的普通记录将自动回收",
                "Automatically removes unused unpinned items after N days",
            ),
            &[
                lang.t("不按天过期（推荐）", "Never expire (Recommended)"),
                lang.t("7 天", "7 days"),
                lang.t("30 天", "30 days"),
                lang.t("90 天", "90 days"),
            ],
            exp_idx,
            ROW_H * 2.0,
            pal,
            ControlAction::ChangeExpireDays,
            mtm,
        );
        self.add_hairline(&card, ROW_H * 3.0, pal, mtm);
        self.add_switch_row(
            &card,
            lang.t(
                "清空历史时同步清空系统剪贴板",
                "Also clear system clipboard on Clear",
            ),
            lang.t(
                "避免清空历史后顺手按 ⌘V 仍贴出最后一条敏感内容",
                "Prevents accidentally pasting the last sensitive item after clearing",
            ),
            s.clear_system_pasteboard_on_clear,
            ROW_H * 3.0,
            pal,
            ControlAction::ToggleClearSystemPb,
            mtm,
        );
        self.detail_doc.addSubview(&card);
        y += ROW_H * 4.0 + 16.0;

        // Pinboards management card
        let pb_rows_h = if pinboards.is_empty() {
            42.0
        } else {
            pinboards.len() as f64 * 36.0 + 8.0
        };
        let pb_card = self.make_card(y, 48.0 + pb_rows_h, pal, mtm);
        let pb_title = match lang {
            Lang::Zh => format!("自定义分组收藏夹（Pinboards · 共 {} 个）", pinboards.len()),
            Lang::En => format!("Pinboards ({})", pinboards.len()),
        };
        let pb_lbl = make_label(
            &pb_title,
            CGRect::new(CGPoint::new(16.0, 14.0), CGSize::new(250.0, 18.0)),
            13.0,
            unsafe { NSFontWeightSemibold },
            &ThemePalette::color(pal.text_primary),
            mtm,
        );
        pb_card.addSubview(&pb_lbl);

        let add_pb = make_pill_button(
            lang.t("+ 新建分组", "+ New Board"),
            CGRect::new(CGPoint::new(CARD_W - 214.0, 11.0), CGSize::new(92.0, 26.0)),
            pal.accent_bg,
            &NSColor::whiteColor(),
            11.5,
            unsafe { NSFontWeightSemibold },
            7.0,
            mtm,
        );
        self.wire_control(&add_pb, ControlAction::CreatePinboard);
        pb_card.addSubview(&add_pb);

        let clear_btn = make_pill_button(
            lang.t("清空未置顶", "Clear History"),
            CGRect::new(CGPoint::new(CARD_W - 114.0, 11.0), CGSize::new(98.0, 26.0)),
            pal.danger_bg,
            &NSColor::whiteColor(),
            11.5,
            unsafe { NSFontWeightMedium },
            7.0,
            mtm,
        );
        self.wire_control(&clear_btn, ControlAction::ClearHistory);
        pb_card.addSubview(&clear_btn);
        self.add_hairline(&pb_card, 46.0, pal, mtm);

        if pinboards.is_empty() {
            let empty = make_label(
                lang.t(
                    "尚未创建分组；新建分组后可在浮窗顶部一键筛选，组内条目永不自动淘汰。",
                    "No pinboards yet. Items added to a pinboard are protected from auto-cleanup.",
                ),
                CGRect::new(CGPoint::new(16.0, 58.0), CGSize::new(CARD_W - 32.0, 18.0)),
                11.5,
                unsafe { NSFontWeightRegular },
                &ThemePalette::color(pal.text_secondary),
                mtm,
            );
            pb_card.addSubview(&empty);
        } else {
            let mut ry = 54.0;
            for pb in &pinboards {
                let row_lbl = make_label(
                    &format!("● {}", pb.name),
                    CGRect::new(
                        CGPoint::new(16.0, ry + 4.0),
                        CGSize::new(CARD_W - 96.0, 18.0),
                    ),
                    12.5,
                    unsafe { NSFontWeightMedium },
                    &ThemePalette::color(pal.text_primary),
                    mtm,
                );
                pb_card.addSubview(&row_lbl);
                let del_btn = make_pill_button(
                    lang.t("删除", "Delete"),
                    CGRect::new(
                        CGPoint::new(CARD_W - 72.0, ry + 1.0),
                        CGSize::new(56.0, 24.0),
                    ),
                    pal.surface_pill,
                    &ThemePalette::color(pal.danger_text),
                    11.0,
                    unsafe { NSFontWeightMedium },
                    6.0,
                    mtm,
                );
                self.wire_control(&del_btn, ControlAction::DeletePinboard(pb.id));
                pb_card.addSubview(&del_btn);
                ry += 36.0;
            }
        }
        self.detail_doc.addSubview(&pb_card);
        y += 48.0 + pb_rows_h + 28.0;
        y
    }

    fn build_privacy_tab(&self, lang: Lang, pal: ThemePalette, mtm: MainThreadMarker) -> f64 {
        let s = self.snapshot.borrow().settings.clone();
        let mut y = 24.0;
        self.add_heading(
            lang.t("隐私防护与应用黑名单", "Privacy & Ignored Apps"),
            y,
            pal,
            mtm,
        );
        y += 38.0;

        let card1 = self.make_card(y, ROW_H * 2.0, pal, mtm);
        self.add_switch_row(
            &card1,
            lang.t("忽略密码管理器", "Ignore password managers"),
            lang.t(
                "包括 Apple 密码、1Password、Bitwarden 和 KeePassXC",
                "Includes Apple Passwords, 1Password, Bitwarden and KeePassXC",
            ),
            s.ignore_password_managers,
            0.0,
            pal,
            ControlAction::ToggleIgnorePasswordManagers,
            mtm,
        );
        self.add_hairline(&card1, ROW_H, pal, mtm);
        let order_idx = match s.stack_order {
            StackOrder::Fifo => 0,
            StackOrder::Lifo => 1,
        };
        self.add_popup_row(
            &card1,
            lang.t("连续粘贴队列默认出队顺序", "Default Paste Stack order"),
            lang.t(
                "开启队列后，复制自动入队，按队列热键依次贴出",
                "Controls whether queued items paste first-in or last-in",
            ),
            &[
                lang.t("先进先出（FIFO 顺序）", "FIFO (First In, First Out)"),
                lang.t("后进先出（LIFO 倒序）", "LIFO (Last In, First Out)"),
            ],
            order_idx,
            ROW_H,
            pal,
            ControlAction::ChangeStackOrder,
            mtm,
        );
        self.detail_doc.addSubview(&card1);
        y += ROW_H * 2.0 + 16.0;

        let privacy_note = make_multiline_label(
            lang.t(
                "始终跳过标为机密或临时的内容。macOS 有时不提供写入者身份。启用应用规则后，切换应用时或已忽略应用运行期间，会跳过来源不明的复制。其他稳定期间可匿名记录。部分后台辅助进程无法关联到所属应用。",
                "Concealed and transient items are always skipped. macOS may omit the writer. With app rules on, unidentified copies are skipped during app switches or while an ignored app is running. Other stable copies may be saved without a source. Some background helpers cannot be linked to their app.",
            ),
            CGRect::new(CGPoint::new(PAD, y), CGSize::new(CARD_W, 82.0)),
            11.5,
            unsafe { NSFontWeightRegular },
            &ThemePalette::color(pal.text_secondary),
            5,
            mtm,
        );
        self.detail_doc.addSubview(&privacy_note);
        y += 90.0;

        let list_h = if s.ignored_bundle_ids.is_empty() {
            42.0
        } else {
            s.ignored_bundle_ids.len() as f64 * 36.0 + 8.0
        };
        let card2 = self.make_card(y, 48.0 + list_h, pal, mtm);
        let title_txt = match lang {
            Lang::Zh => format!("自定义忽略应用列表（共 {} 个）", s.ignored_bundle_ids.len()),
            Lang::En => format!("Custom Ignored Apps ({})", s.ignored_bundle_ids.len()),
        };
        let lbl = make_label(
            &title_txt,
            CGRect::new(CGPoint::new(16.0, 14.0), CGSize::new(300.0, 18.0)),
            13.0,
            unsafe { NSFontWeightSemibold },
            &ThemePalette::color(pal.text_primary),
            mtm,
        );
        card2.addSubview(&lbl);

        let pick_btn = make_pill_button(
            lang.t("+ 选择应用…", "+ Add App…"),
            CGRect::new(CGPoint::new(CARD_W - 116.0, 11.0), CGSize::new(100.0, 26.0)),
            pal.accent_bg,
            &NSColor::whiteColor(),
            11.5,
            unsafe { NSFontWeightSemibold },
            7.0,
            mtm,
        );
        self.wire_control(&pick_btn, ControlAction::PickIgnoredApp);
        card2.addSubview(&pick_btn);
        self.add_hairline(&card2, 46.0, pal, mtm);

        if s.ignored_bundle_ids.is_empty() {
            let empty = make_label(
                lang.t(
                    "尚未添加自定义忽略应用；也可在历史卡片上右键选择「忽略来自此应用的复制」。",
                    "No custom ignored apps yet. You can also right-click any clip to ignore its source app.",
                ),
                CGRect::new(CGPoint::new(16.0, 58.0), CGSize::new(CARD_W - 32.0, 18.0)),
                11.5,
                unsafe { NSFontWeightRegular },
                &ThemePalette::color(pal.text_secondary),
                mtm,
            );
            card2.addSubview(&empty);
        } else {
            let mut ry = 54.0;
            for bid in &s.ignored_bundle_ids {
                let row_lbl = make_label(
                    bid,
                    CGRect::new(
                        CGPoint::new(16.0, ry + 4.0),
                        CGSize::new(CARD_W - 96.0, 18.0),
                    ),
                    12.0,
                    unsafe { NSFontWeightRegular },
                    &ThemePalette::color(pal.text_primary),
                    mtm,
                );
                card2.addSubview(&row_lbl);
                let rm = make_pill_button(
                    lang.t("移除", "Remove"),
                    CGRect::new(
                        CGPoint::new(CARD_W - 76.0, ry + 1.0),
                        CGSize::new(60.0, 24.0),
                    ),
                    pal.surface_pill,
                    &ThemePalette::color(pal.danger_text),
                    11.0,
                    unsafe { NSFontWeightMedium },
                    6.0,
                    mtm,
                );
                self.wire_control(&rm, ControlAction::RemoveIgnoredApp(bid.clone()));
                card2.addSubview(&rm);
                ry += 36.0;
            }
        }
        self.detail_doc.addSubview(&card2);
        y += 48.0 + list_h + 28.0;
        y
    }

    fn build_ocr_backup_tab(&self, lang: Lang, pal: ThemePalette, mtm: MainThreadMarker) -> f64 {
        let snap = self.snapshot.borrow();
        let s = snap.settings.clone();
        let ocr = snap.ocr_stats;
        drop(snap);

        let mut y = 24.0;
        self.add_heading(
            lang.t("离线图片 OCR 与本地备份", "Offline OCR & Local Backup"),
            y,
            pal,
            mtm,
        );
        y += 38.0;

        let card1 = self.make_card(y, ROW_H * 2.0, pal, mtm);
        self.add_switch_row(
            &card1,
            lang.t(
                "后台离线 Vision 图片 OCR 搜字",
                "Offline Vision OCR for images",
            ),
            lang.t(
                "按需调用 macOS 原生 Vision 框架，纯本地识别中英文，零联网",
                "On-demand Apple Vision framework, 100% local Chinese & English recognition",
            ),
            s.ocr_enabled,
            0.0,
            pal,
            ControlAction::ToggleOcrEnabled,
            mtm,
        );
        self.add_hairline(&card1, ROW_H, pal, mtm);
        let stats_str = match lang {
            Lang::Zh => format!(
                "共 {} 张图片 · 已识别 {} · 队列中 {} · 失败 {}",
                ocr.total_images, ocr.indexed_images, ocr.pending_images, ocr.failed_images
            ),
            Lang::En => format!(
                "{} images · {} indexed · {} queued · {} failed",
                ocr.total_images, ocr.indexed_images, ocr.pending_images, ocr.failed_images
            ),
        };
        self.add_button_row(
            &card1,
            lang.t("OCR 索引统计", "OCR Index Status"),
            &stats_str,
            lang.t("立即补扫", "Rescan Now").to_string(),
            false,
            ROW_H,
            pal,
            ControlAction::RescanOcr,
            mtm,
        );
        self.detail_doc.addSubview(&card1);
        y += ROW_H * 2.0 + 16.0;

        if self.snapshot.borrow().backing_up {
            let card = self.make_card(y, ROW_H, pal, mtm);
            self.add_button_row(
                &card,
                lang.t("正在处理备份…", "Processing backup…"),
                lang.t(
                    "取消后保留原文件与历史记录",
                    "Cancel to keep existing files and history",
                ),
                lang.t("取消", "Cancel").to_string(),
                false,
                0.,
                pal,
                ControlAction::CancelBackup,
                mtm,
            );
            self.detail_doc.addSubview(&card);
            return y + ROW_H + 28.;
        }
        let card2 = self.make_card(y, ROW_H * 3.0, pal, mtm);
        self.add_button_row(
            &card2,
            lang.t("导出加密备份（推荐）", "Export Encrypted Backup"),
            lang.t(
                "打包历史、Pinboards 分组与图片，使用密码本地加密保护",
                "Archives items, pinboards, and images with password encryption",
            ),
            lang.t("加密导出…", "Encrypt…").to_string(),
            false,
            0.0,
            pal,
            ControlAction::ExportEncrypted,
            mtm,
        );
        self.add_hairline(&card2, ROW_H, pal, mtm);
        self.add_button_row(
            &card2,
            lang.t("导出明文 JSON 备份", "Export Plain JSON Backup"),
            lang.t(
                "便于查看或跨机迁移，含历史记录与图片资源",
                "Standard JSON archive with embedded attachments",
            ),
            lang.t("明文导出…", "Export…").to_string(),
            false,
            ROW_H,
            pal,
            ControlAction::ExportPlain,
            mtm,
        );
        self.add_hairline(&card2, ROW_H * 2.0, pal, mtm);
        self.add_button_row(
            &card2,
            lang.t("从备份文件恢复 / 合并", "Import / Restore Backup"),
            lang.t(
                "自动识别加密或明文 Reko 备份文件，安全去重合并",
                "Auto-detects encrypted or plain backups and merges safely",
            ),
            lang.t("导入备份…", "Import…").to_string(),
            false,
            ROW_H * 2.0,
            pal,
            ControlAction::ImportBackup,
            mtm,
        );
        self.detail_doc.addSubview(&card2);
        y += ROW_H * 3.0 + 28.0;
        y
    }

    fn build_about_tab(&self, lang: Lang, pal: ThemePalette, mtm: MainThreadMarker) -> f64 {
        let (ver, build, bundle_path) = current_bundle_info(env!("CARGO_PKG_VERSION"));
        let arch = current_release_arch();
        let origin = match detect_install_origin(&bundle_path) {
            InstallOrigin::Homebrew => "Homebrew Cask",
            InstallOrigin::StandaloneWritable => lang.t("独立安装包", "Standalone App"),
            InstallOrigin::ReadOnly => lang.t("只读位置", "Read-Only Volume"),
            InstallOrigin::Development => lang.t("开发构建", "Dev Build"),
        };
        let auto_upd = load_auto_check_pref();

        let mut y = 24.0;
        self.add_heading(
            lang.t("关于 Reko 与软件更新", "About Reko & Updates"),
            y,
            pal,
            mtm,
        );
        y += 38.0;

        let card1 = self.make_card(y, ROW_H * 3.0, pal, mtm);
        let sub_info = match lang {
            Lang::Zh => format!("架构：{arch} · 来源：{origin} · 纯 Rust 原生 macOS 剪贴板工具"),
            Lang::En => {
                format!("Arch: {arch} · Origin: {origin} · Pure Rust native macOS clipboard")
            }
        };
        self.add_button_row(
            &card1,
            &format!("Reko v{ver} (Build {build})"),
            &sub_info,
            lang.t("检查更新…", "Check Updates").to_string(),
            false,
            0.0,
            pal,
            ControlAction::CheckUpdatesNow,
            mtm,
        );
        self.add_hairline(&card1, ROW_H, pal, mtm);
        self.add_switch_row(
            &card1,
            lang.t("每天自动静默检查更新", "Check for updates daily"),
            lang.t(
                "默认关闭（零后台联网）；开启后每天最多检查一次签名清单",
                "Off by default (zero background network calls)",
            ),
            auto_upd,
            ROW_H,
            pal,
            ControlAction::ToggleAutoCheckUpdates,
            mtm,
        );
        self.add_hairline(&card1, ROW_H * 2.0, pal, mtm);
        self.add_button_row(
            &card1,
            lang.t("问题反馈与建议", "Feedback & Issue Tracker"),
            lang.t(
                "前往 MistRipple/reko-releases 提交 Bug 或功能建议",
                "Report bugs or request features on MistRipple/reko-releases",
            ),
            lang.t("打开 Issues ↗", "Open Issues ↗").to_string(),
            false,
            ROW_H * 2.0,
            pal,
            ControlAction::OpenIssues,
            mtm,
        );
        self.detail_doc.addSubview(&card1);
        y += ROW_H * 3.0 + 18.0;

        let copy_btn = make_pill_button(
            lang.t("复制版本与环境诊断信息", "Copy Version & Diagnostic Info"),
            CGRect::new(CGPoint::new(PAD, y), CGSize::new(208.0, 30.0)),
            pal.surface_pill,
            &ThemePalette::color(pal.text_primary),
            12.0,
            unsafe { NSFontWeightMedium },
            8.0,
            mtm,
        );
        self.wire_control(&copy_btn, ControlAction::CopyDiagnostics);
        self.detail_doc.addSubview(&copy_btn);
        y += 48.0;
        y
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
                    crate::ui::updater_ui::show_info_alert(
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

    fn add_heading(&self, text: &str, y: f64, pal: ThemePalette, mtm: MainThreadMarker) {
        let lbl = make_label(
            text,
            CGRect::new(CGPoint::new(PAD, y), CGSize::new(CARD_W, 24.0)),
            18.0,
            unsafe { NSFontWeightSemibold },
            &ThemePalette::color(pal.text_primary),
            mtm,
        );
        self.detail_doc.addSubview(&lbl);
    }

    fn make_card(
        &self,
        y: f64,
        h: f64,
        pal: ThemePalette,
        mtm: MainThreadMarker,
    ) -> Retained<FlippedView> {
        let card = FlippedView::new(
            CGRect::new(CGPoint::new(PAD, y), CGSize::new(CARD_W, h)),
            mtm,
        );
        set_view_bg(
            &card,
            pal.surface_card.0,
            pal.surface_card.1,
            pal.surface_card.2,
            pal.surface_card.3,
            12.0,
        );
        set_view_border(
            &card,
            pal.surface_card_border.0,
            pal.surface_card_border.1,
            pal.surface_card_border.2,
            pal.surface_card_border.3,
            0.5,
        );
        card
    }

    fn add_hairline(&self, card: &NSView, y: f64, pal: ThemePalette, mtm: MainThreadMarker) {
        let line = FlippedView::new(
            CGRect::new(CGPoint::new(16.0, y), CGSize::new(CARD_W - 32.0, 0.5)),
            mtm,
        );
        set_view_bg(
            &line,
            pal.hairline.0,
            pal.hairline.1,
            pal.hairline.2,
            pal.hairline.3,
            0.0,
        );
        card.addSubview(&line);
    }

    #[allow(clippy::too_many_arguments)]
    fn add_switch_row(
        &self,
        card: &NSView,
        title: &str,
        sub: &str,
        on: bool,
        y: f64,
        pal: ThemePalette,
        action: ControlAction,
        mtm: MainThreadMarker,
    ) {
        let tl = make_label(
            title,
            CGRect::new(
                CGPoint::new(16.0, y + 10.0),
                CGSize::new(CARD_W - 86.0, 18.0),
            ),
            13.0,
            unsafe { NSFontWeightMedium },
            &ThemePalette::color(pal.text_primary),
            mtm,
        );
        let sl = make_label(
            sub,
            CGRect::new(
                CGPoint::new(16.0, y + 31.0),
                CGSize::new(CARD_W - 86.0, 15.0),
            ),
            11.0,
            unsafe { NSFontWeightRegular },
            &ThemePalette::color(pal.text_secondary),
            mtm,
        );
        let sw = NSSwitch::initWithFrame(
            mtm.alloc::<NSSwitch>(),
            CGRect::new(
                CGPoint::new(CARD_W - 56.0, y + 17.0),
                CGSize::new(40.0, 24.0),
            ),
        );
        sw.setState(if on {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
        self.wire_control(&sw, action);
        card.addSubview(&tl);
        card.addSubview(&sl);
        card.addSubview(&sw);
    }

    #[allow(clippy::too_many_arguments)]
    fn add_popup_row(
        &self,
        card: &NSView,
        title: &str,
        sub: &str,
        options: &[&str],
        selected_idx: isize,
        y: f64,
        pal: ThemePalette,
        action: ControlAction,
        mtm: MainThreadMarker,
    ) {
        let popup_w = 200.0;
        let text_w = CARD_W - popup_w - 36.0;
        let tl = make_label(
            title,
            CGRect::new(CGPoint::new(16.0, y + 10.0), CGSize::new(text_w, 18.0)),
            13.0,
            unsafe { NSFontWeightMedium },
            &ThemePalette::color(pal.text_primary),
            mtm,
        );
        let sl = make_label(
            sub,
            CGRect::new(CGPoint::new(16.0, y + 31.0), CGSize::new(text_w, 15.0)),
            11.0,
            unsafe { NSFontWeightRegular },
            &ThemePalette::color(pal.text_secondary),
            mtm,
        );
        let pop = NSPopUpButton::initWithFrame_pullsDown(
            mtm.alloc::<NSPopUpButton>(),
            CGRect::new(
                CGPoint::new(CARD_W - popup_w - 16.0, y + 16.0),
                CGSize::new(popup_w, 26.0),
            ),
            false,
        );
        for opt in options {
            pop.addItemWithTitle(&NSString::from_str(opt));
        }
        pop.selectItemAtIndex(selected_idx);
        self.wire_control(&pop, action);
        card.addSubview(&tl);
        card.addSubview(&sl);
        card.addSubview(&pop);
    }

    #[allow(clippy::too_many_arguments)]
    fn add_button_row(
        &self,
        card: &NSView,
        title: &str,
        sub: &str,
        btn_title: String,
        highlight: bool,
        y: f64,
        pal: ThemePalette,
        action: ControlAction,
        mtm: MainThreadMarker,
    ) {
        let btn_w = 132.0;
        let text_w = CARD_W - btn_w - 36.0;
        let tl = make_label(
            title,
            CGRect::new(CGPoint::new(16.0, y + 10.0), CGSize::new(text_w, 18.0)),
            13.0,
            unsafe { NSFontWeightMedium },
            &ThemePalette::color(pal.text_primary),
            mtm,
        );
        let sl = make_label(
            sub,
            CGRect::new(CGPoint::new(16.0, y + 31.0), CGSize::new(text_w, 15.0)),
            11.0,
            unsafe { NSFontWeightRegular },
            &ThemePalette::color(pal.text_secondary),
            mtm,
        );
        let btn_bg = if highlight {
            pal.accent_bg
        } else {
            pal.surface_pill
        };
        let btn_fg = if highlight {
            NSColor::whiteColor()
        } else {
            ThemePalette::color(pal.text_primary)
        };
        let btn = make_pill_button(
            &btn_title,
            CGRect::new(
                CGPoint::new(CARD_W - btn_w - 16.0, y + 15.0),
                CGSize::new(btn_w, 28.0),
            ),
            btn_bg,
            &btn_fg,
            11.5,
            unsafe { NSFontWeightSemibold },
            7.0,
            mtm,
        );
        set_button_title_color(
            &btn,
            &btn_title,
            11.5,
            unsafe { NSFontWeightSemibold },
            &btn_fg,
        );
        self.wire_control(&btn, action);
        card.addSubview(&tl);
        card.addSubview(&sl);
        card.addSubview(&btn);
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
