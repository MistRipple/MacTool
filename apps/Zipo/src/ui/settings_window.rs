use std::cell::{Cell, RefCell};

use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSBackingStoreType, NSButton, NSButtonType, NSColor, NSControlStateValueOff,
    NSControlStateValueOn, NSFont, NSPopUpButton, NSSegmentStyle, NSSegmentedControl,
    NSTextAlignment, NSTextField, NSWindow, NSWindowStyleMask, NSWindowTitleVisibility,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSObject, NSObjectProtocol, NSString};

use zipo::core::config::{FinderMenuLayout, ThemePref, ZipoConfig, load_config, save_config};
use zipo::core::formats::ArchiveFormat;
use zipo::core::i18n::{LanguagePref, current_lang, detect_system_lang, set_current_lang};
use zipo::core::model::{CompressionLevel, ExtractMode};

use crate::ui::app_delegate::{refresh_all_windows_for_language, sync_menu_auto_update_checkmark};
use crate::ui::updater_ui::{
    current_bundle_info, load_auto_check_pref, save_auto_check_pref, start_update_check,
};
use crate::ui::widgets::{
    InlineFeedbackSlot, SurfaceStyle, ZipoCardView, apply_app_appearance, make_label,
    make_push_button, show_alert,
};
use crate::ui::{
    ExtensionStatus, ensure_min_loading_ms, open_system_extensions_settings,
    post_config_changed_notification, query_extension_status, register_and_enable_extension,
};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SettingsTab {
    General = 0,
    Finder = 1,
    Updates = 2,
}

pub struct SettingsIvars {
    window: Retained<NSWindow>,
    active_tab: Cell<SettingsTab>,
    config: RefCell<ZipoConfig>,
    ext_status: Cell<ExtensionStatus>,
    ext_slot: RefCell<Option<InlineFeedbackSlot>>,
    ext_status_label: RefCell<Option<Retained<NSTextField>>>,
    update_slot: RefCell<Option<InlineFeedbackSlot>>,
    update_status_label: RefCell<Option<Retained<NSTextField>>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SettingsIvars]
    pub struct ZipoSettingsController;

    unsafe impl NSObjectProtocol for ZipoSettingsController {}

    impl ZipoSettingsController {
        #[unsafe(method(zipoSettingsTabChanged:))]
        fn act_tab_changed(&self, sender: Option<&AnyObject>) {
            let Some(obj) = sender else {
                return;
            };
            let seg: &NSSegmentedControl =
                unsafe { &*(obj as *const AnyObject as *const NSSegmentedControl) };
            let tab = match seg.selectedSegment() {
                1 => SettingsTab::Finder,
                2 => SettingsTab::Updates,
                _ => SettingsTab::General,
            };
            self.ivars().active_tab.set(tab);
            if let Some(mtm) = MainThreadMarker::new() {
                self.rebuild_ui(mtm);
                if tab == SettingsTab::Finder {
                    self.refresh_extension_status_async();
                }
            }
        }

        #[unsafe(method(zipoLangChanged:))]
        fn act_lang_changed(&self, sender: Option<&AnyObject>) {
            let Some(obj) = sender else {
                return;
            };
            let seg: &NSSegmentedControl =
                unsafe { &*(obj as *const AnyObject as *const NSSegmentedControl) };
            let pref = match seg.selectedSegment() {
                1 => LanguagePref::Zh,
                2 => LanguagePref::En,
                _ => LanguagePref::Auto,
            };
            {
                let mut cfg = self.ivars().config.borrow_mut();
                cfg.language = pref;
                let _ = save_config(&cfg);
            }
            set_current_lang(pref.resolve(detect_system_lang()));
            post_config_changed_notification();
            if let Some(mtm) = MainThreadMarker::new() {
                self.rebuild_ui(mtm);
                refresh_all_windows_for_language(mtm);
            }
        }

        #[unsafe(method(zipoThemeChanged:))]
        fn act_theme_changed(&self, sender: Option<&AnyObject>) {
            let Some(obj) = sender else {
                return;
            };
            let seg: &NSSegmentedControl =
                unsafe { &*(obj as *const AnyObject as *const NSSegmentedControl) };
            let theme = match seg.selectedSegment() {
                1 => ThemePref::Light,
                2 => ThemePref::Dark,
                _ => ThemePref::Auto,
            };
            {
                let mut cfg = self.ivars().config.borrow_mut();
                cfg.theme = theme;
                let _ = save_config(&cfg);
            }
            if let Some(mtm) = MainThreadMarker::new() {
                apply_app_appearance(theme, mtm);
            }
        }

        #[unsafe(method(zipoDefaultFmtChanged:))]
        fn act_default_fmt_changed(&self, sender: Option<&AnyObject>) {
            let Some(obj) = sender else {
                return;
            };
            let popup: &NSPopUpButton =
                unsafe { &*(obj as *const AnyObject as *const NSPopUpButton) };
            let idx = popup.indexOfSelectedItem().max(0) as usize;
            if let Some(&fmt) = ArchiveFormat::CREATABLE.get(idx) {
                let mut cfg = self.ivars().config.borrow_mut();
                cfg.default_format = fmt;
                let _ = save_config(&cfg);
            }
        }

        #[unsafe(method(zipoDefaultLevelChanged:))]
        fn act_default_level_changed(&self, sender: Option<&AnyObject>) {
            let Some(obj) = sender else {
                return;
            };
            let seg: &NSSegmentedControl =
                unsafe { &*(obj as *const AnyObject as *const NSSegmentedControl) };
            let lvl = match seg.selectedSegment() {
                0 => CompressionLevel::Store,
                1 => CompressionLevel::Fast,
                3 => CompressionLevel::Maximum,
                _ => CompressionLevel::Normal,
            };
            let mut cfg = self.ivars().config.borrow_mut();
            cfg.default_level = lvl;
            let _ = save_config(&cfg);
        }

        #[unsafe(method(zipoExtractModeChanged:))]
        fn act_extract_mode_changed(&self, sender: Option<&AnyObject>) {
            let Some(obj) = sender else {
                return;
            };
            let seg: &NSSegmentedControl =
                unsafe { &*(obj as *const AnyObject as *const NSSegmentedControl) };
            let mode = match seg.selectedSegment() {
                1 => ExtractMode::Direct,
                2 => ExtractMode::IntoSubfolder,
                _ => ExtractMode::Smart,
            };
            let mut cfg = self.ivars().config.borrow_mut();
            cfg.default_extract_mode = mode;
            let _ = save_config(&cfg);
        }

        #[unsafe(method(zipoToggleExcludeJunk:))]
        fn act_toggle_exclude_junk(&self, sender: Option<&AnyObject>) {
            let Some(obj) = sender else {
                return;
            };
            let btn: &NSButton = unsafe { &*(obj as *const AnyObject as *const NSButton) };
            let mut cfg = self.ivars().config.borrow_mut();
            cfg.exclude_macos_metadata = btn.state() == NSControlStateValueOn;
            let _ = save_config(&cfg);
        }

        #[unsafe(method(zipoToggleOpenAfterExtract:))]
        fn act_toggle_open_after(&self, sender: Option<&AnyObject>) {
            let Some(obj) = sender else {
                return;
            };
            let btn: &NSButton = unsafe { &*(obj as *const AnyObject as *const NSButton) };
            let mut cfg = self.ivars().config.borrow_mut();
            cfg.open_folder_after_extract = btn.state() == NSControlStateValueOn;
            let _ = save_config(&cfg);
        }

        #[unsafe(method(zipoFinderLayoutChanged:))]
        fn act_finder_layout_changed(&self, sender: Option<&AnyObject>) {
            let Some(obj) = sender else {
                return;
            };
            let seg: &NSSegmentedControl =
                unsafe { &*(obj as *const AnyObject as *const NSSegmentedControl) };
            let layout = if seg.selectedSegment() == 1 {
                FinderMenuLayout::Flat
            } else {
                FinderMenuLayout::Submenu
            };
            {
                let mut cfg = self.ivars().config.borrow_mut();
                cfg.finder_menu_layout = layout;
                let _ = save_config(&cfg);
            }
            post_config_changed_notification();
        }

        #[unsafe(method(zipoRefreshExtStatus:))]
        fn act_refresh_ext(&self, _sender: Option<&AnyObject>) {
            self.refresh_extension_status_async();
        }

        #[unsafe(method(zipoRegisterExt:))]
        fn act_register_ext(&self, _sender: Option<&AnyObject>) {
            let seq = self
                .ivars()
                .ext_slot
                .borrow()
                .as_ref()
                .map(|s| s.set_loading())
                .unwrap_or(0);
            let lang = current_lang();
            if let Some(ref lbl) = *self.ivars().ext_status_label.borrow() {
                lbl.setStringValue(&NSString::from_str(
                    lang.pick("正在注册并启用访达扩展…", "Registering & enabling Finder extension…"),
                ));
            }
            std::thread::spawn(move || {
                let started = std::time::Instant::now();
                let res = register_and_enable_extension();
                ensure_min_loading_ms(started, 420);
                DispatchQueue::main().exec_async(move || {
                    crate::ui::app_delegate::with_settings_ctrl(|ctrl| {
                        match res {
                            Ok(st) => {
                                ctrl.ivars().ext_status.set(st);
                                ctrl.apply_ext_status_label();
                                if let Some(ref slot) = *ctrl.ivars().ext_slot.borrow() {
                                    slot.set_confirmed_auto_restore(seq, move || {
                                        crate::ui::app_delegate::with_settings_ctrl(|c2| {
                                            if let Some(ref s2) = *c2.ivars().ext_slot.borrow() {
                                                s2.set_idle_if_seq(seq);
                                            }
                                        });
                                    });
                                }
                            }
                            Err(err) => {
                                if let Some(ref slot) = *ctrl.ivars().ext_slot.borrow() {
                                    slot.set_idle();
                                }
                                ctrl.apply_ext_status_label();
                                if let Some(mtm) = MainThreadMarker::new() {
                                    let lang = current_lang();
                                    show_alert(
                                        Some(&ctrl.ivars().window),
                                        lang.pick("启用扩展失败", "Failed to Enable Extension"),
                                        &err,
                                        true,
                                        mtm,
                                    );
                                }
                            }
                        }
                    });
                });
            });
        }

        #[unsafe(method(zipoOpenExtSettings:))]
        fn act_open_ext_settings(&self, _sender: Option<&AnyObject>) {
            open_system_extensions_settings();
        }

        #[unsafe(method(zipoToggleAutoUpdate:))]
        fn act_toggle_auto_update(&self, sender: Option<&AnyObject>) {
            let Some(obj) = sender else {
                return;
            };
            let btn: &NSButton = unsafe { &*(obj as *const AnyObject as *const NSButton) };
            let enabled = btn.state() == NSControlStateValueOn;
            save_auto_check_pref(enabled);
            sync_menu_auto_update_checkmark(enabled);
        }

        #[unsafe(method(zipoCheckUpdatesBtn:))]
        fn act_check_updates(&self, _sender: Option<&AnyObject>) {
            let seq = self
                .ivars()
                .update_slot
                .borrow()
                .as_ref()
                .map(|s| s.set_loading())
                .unwrap_or(0);
            let lang = current_lang();
            if let Some(ref lbl) = *self.ivars().update_status_label.borrow() {
                lbl.setStringValue(&NSString::from_str(
                    lang.pick("正在检查更新…", "Checking for updates…"),
                ));
            }
            start_update_check(
                true,
                Some(Box::new(move |outcome| {
                    crate::ui::app_delegate::with_settings_ctrl(|ctrl| {
                        let lang = current_lang();
                        match outcome {
                            crate::ui::updater_ui::UpdateCheckOutcome::UpToDate(v) => {
                                if let Some(ref lbl) = *ctrl.ivars().update_status_label.borrow() {
                                    lbl.setStringValue(&NSString::from_str(&format!(
                                        "{} v{v}",
                                        lang.pick("已是最新", "Up to date")
                                    )));
                                }
                                if let Some(ref slot) = *ctrl.ivars().update_slot.borrow() {
                                    slot.set_confirmed_auto_restore(seq, move || {
                                        crate::ui::app_delegate::with_settings_ctrl(|c2| {
                                            if let Some(ref s2) = *c2.ivars().update_slot.borrow() {
                                                s2.set_idle_if_seq(seq);
                                            }
                                        });
                                    });
                                }
                            }
                            crate::ui::updater_ui::UpdateCheckOutcome::Available(m) => {
                                if let Some(ref lbl) = *ctrl.ivars().update_status_label.borrow() {
                                    lbl.setStringValue(&NSString::from_str(&format!(
                                        "{} v{}",
                                        lang.pick("发现新版本", "Update available"),
                                        m.version
                                    )));
                                }
                                if let Some(ref slot) = *ctrl.ivars().update_slot.borrow() {
                                    slot.set_idle();
                                }
                            }
                            crate::ui::updater_ui::UpdateCheckOutcome::Error(_) => {
                                if let Some(ref lbl) = *ctrl.ivars().update_status_label.borrow() {
                                    lbl.setStringValue(&NSString::from_str(
                                        lang.pick("检查失败，请稍后重试", "Check failed"),
                                    ));
                                }
                                if let Some(ref slot) = *ctrl.ivars().update_slot.borrow() {
                                    slot.set_idle();
                                }
                            }
                        }
                    });
                })),
            );
        }
    }
);

impl ZipoSettingsController {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let rect = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(560.0, 464.0));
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
        window.setTitle(&NSString::from_str("Zipo Settings"));
        window.setTitlebarAppearsTransparent(true);
        window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        window.setMovableByWindowBackground(true);
        unsafe { window.setReleasedWhenClosed(false) };
        window.center();

        let cfg = load_config().ok().flatten().unwrap_or_default();
        let this = mtm.alloc::<Self>().set_ivars(SettingsIvars {
            window: window.clone(),
            active_tab: Cell::new(SettingsTab::General),
            config: RefCell::new(cfg),
            ext_status: Cell::new(ExtensionStatus::Unavailable),
            ext_slot: RefCell::new(None),
            ext_status_label: RefCell::new(None),
            update_slot: RefCell::new(None),
            update_status_label: RefCell::new(None),
        });
        let ctrl: Retained<Self> = unsafe { msg_send![super(this), init] };
        ctrl.rebuild_ui(mtm);
        ctrl
    }

    pub fn show(&self) {
        self.ivars().window.makeKeyAndOrderFront(None);
    }

    pub fn switch_tab(&self, tab: SettingsTab, mtm: MainThreadMarker) {
        self.ivars().active_tab.set(tab);
        self.rebuild_ui(mtm);
        self.show();
        if tab == SettingsTab::Finder {
            self.refresh_extension_status_async();
        }
    }

    pub fn refresh_for_language(&self, mtm: MainThreadMarker) {
        self.rebuild_ui(mtm);
    }

    fn refresh_extension_status_async(&self) {
        let seq = self
            .ivars()
            .ext_slot
            .borrow()
            .as_ref()
            .map(|s| s.set_loading())
            .unwrap_or(0);
        let lang = current_lang();
        if let Some(ref lbl) = *self.ivars().ext_status_label.borrow() {
            lbl.setStringValue(&NSString::from_str(
                lang.pick("正在检测扩展状态…", "Checking extension status…"),
            ));
        }
        std::thread::spawn(move || {
            let started = std::time::Instant::now();
            let status = query_extension_status();
            ensure_min_loading_ms(started, 420);
            DispatchQueue::main().exec_async(move || {
                crate::ui::app_delegate::with_settings_ctrl(|ctrl| {
                    ctrl.ivars().ext_status.set(status);
                    ctrl.apply_ext_status_label();
                    if let Some(ref slot) = *ctrl.ivars().ext_slot.borrow() {
                        slot.set_confirmed_auto_restore(seq, move || {
                            crate::ui::app_delegate::with_settings_ctrl(|c2| {
                                if let Some(ref s2) = *c2.ivars().ext_slot.borrow() {
                                    s2.set_idle_if_seq(seq);
                                }
                            });
                        });
                    }
                });
            });
        });
    }

    fn apply_ext_status_label(&self) {
        let lang = current_lang();
        let text = match self.ivars().ext_status.get() {
            ExtensionStatus::Enabled => lang.pick(
                "访达扩展已启用（右键菜单可独立运行）",
                "Finder Extension Enabled (Standalone Ready)",
            ),
            ExtensionStatus::Disabled => lang.pick(
                "访达扩展已注册但尚未勾选启用",
                "Extension Registered — Enable in System Settings",
            ),
            ExtensionStatus::NotRegistered => lang.pick(
                "尚未向系统注册 ZipoFinderSync.appex",
                "ZipoFinderSync.appex Not Registered Yet",
            ),
            ExtensionStatus::Unavailable => lang.pick(
                "点击刷新检测访达扩展状态",
                "Click Refresh to check extension status",
            ),
        };
        if let Some(ref lbl) = *self.ivars().ext_status_label.borrow() {
            lbl.setStringValue(&NSString::from_str(text));
        }
    }

    fn rebuild_ui(&self, mtm: MainThreadMarker) {
        let lang = current_lang();
        let rect = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(560.0, 464.0));
        let root = ZipoCardView::new(rect, SurfaceStyle::Canvas, mtm);

        let win_title = make_label(
            lang.pick("偏好设置", "Settings"),
            CGRect::new(CGPoint::new(100.0, 10.0), CGSize::new(360.0, 20.0)),
            &NSFont::systemFontOfSize_weight(13.5, 0.45),
            &NSColor::labelColor(),
            NSTextAlignment::Center,
            mtm,
        );
        let title_sep = ZipoCardView::new(
            CGRect::new(CGPoint::new(0.0, 38.0), CGSize::new(560.0, 0.5)),
            SurfaceStyle::Hairline,
            mtm,
        );
        root.addSubview(&win_title);
        root.addSubview(&title_sep);

        let seg = NSSegmentedControl::initWithFrame(
            NSSegmentedControl::alloc(mtm),
            CGRect::new(CGPoint::new(118.0, 48.0), CGSize::new(324.0, 28.0)),
        );
        seg.setSegmentStyle(NSSegmentStyle::Rounded);
        seg.setSegmentCount(3);
        for (i, label) in [
            lang.pick("通用", "General"),
            lang.pick("访达扩展", "Finder Extension"),
            lang.pick("关于与更新", "About & Updates"),
        ]
        .iter()
        .enumerate()
        {
            seg.setLabel_forSegment(&NSString::from_str(label), i as isize);
            seg.setWidth_forSegment(106.0, i as isize);
        }
        seg.setSelectedSegment(self.ivars().active_tab.get() as isize);
        unsafe {
            seg.setTarget(Some(self));
            seg.setAction(Some(objc2::sel!(zipoSettingsTabChanged:)));
        }
        root.addSubview(&seg);

        *self.ivars().ext_slot.borrow_mut() = None;
        *self.ivars().ext_status_label.borrow_mut() = None;
        *self.ivars().update_slot.borrow_mut() = None;
        *self.ivars().update_status_label.borrow_mut() = None;

        match self.ivars().active_tab.get() {
            SettingsTab::General => self.build_general_tab(&root, mtm),
            SettingsTab::Finder => self.build_finder_tab(&root, mtm),
            SettingsTab::Updates => self.build_updates_tab(&root, mtm),
        }

        self.ivars().window.setContentView(Some(&root));
    }

    fn build_general_tab(&self, root: &ZipoCardView, mtm: MainThreadMarker) {
        let lang = current_lang();
        let cfg = self.ivars().config.borrow().clone();

        let card = ZipoCardView::new(
            CGRect::new(CGPoint::new(24.0, 88.0), CGSize::new(512.0, 348.0)),
            SurfaceStyle::Card,
            mtm,
        );

        // Language
        let lang_lbl = make_label(
            lang.pick("界面语言", "Language"),
            CGRect::new(CGPoint::new(18.0, 20.0), CGSize::new(126.0, 20.0)),
            &NSFont::systemFontOfSize_weight(12.5, 0.2),
            &NSColor::labelColor(),
            NSTextAlignment::Left,
            mtm,
        );
        let lang_seg = NSSegmentedControl::initWithFrame(
            NSSegmentedControl::alloc(mtm),
            CGRect::new(CGPoint::new(152.0, 16.0), CGSize::new(336.0, 26.0)),
        );
        lang_seg.setSegmentStyle(NSSegmentStyle::Rounded);
        lang_seg.setSegmentCount(3);
        for (i, t) in [lang.pick("自动", "Auto"), "简体中文", "English"]
            .iter()
            .enumerate()
        {
            lang_seg.setLabel_forSegment(&NSString::from_str(t), i as isize);
            lang_seg.setWidth_forSegment(110.0, i as isize);
        }
        lang_seg.setSelectedSegment(match cfg.language {
            LanguagePref::Auto => 0,
            LanguagePref::Zh => 1,
            LanguagePref::En => 2,
        });
        unsafe {
            lang_seg.setTarget(Some(self));
            lang_seg.setAction(Some(objc2::sel!(zipoLangChanged:)));
        }

        // Theme
        let theme_lbl = make_label(
            lang.pick("外观主题", "Appearance"),
            CGRect::new(CGPoint::new(18.0, 62.0), CGSize::new(126.0, 20.0)),
            &NSFont::systemFontOfSize_weight(12.5, 0.2),
            &NSColor::labelColor(),
            NSTextAlignment::Left,
            mtm,
        );
        let theme_seg = NSSegmentedControl::initWithFrame(
            NSSegmentedControl::alloc(mtm),
            CGRect::new(CGPoint::new(152.0, 58.0), CGSize::new(336.0, 26.0)),
        );
        theme_seg.setSegmentStyle(NSSegmentStyle::Rounded);
        theme_seg.setSegmentCount(3);
        for (i, t) in [
            lang.pick("跟随系统", "Auto"),
            lang.pick("浅色", "Light"),
            lang.pick("深色", "Dark"),
        ]
        .iter()
        .enumerate()
        {
            theme_seg.setLabel_forSegment(&NSString::from_str(t), i as isize);
            theme_seg.setWidth_forSegment(110.0, i as isize);
        }
        theme_seg.setSelectedSegment(match cfg.theme {
            ThemePref::Auto => 0,
            ThemePref::Light => 1,
            ThemePref::Dark => 2,
        });
        unsafe {
            theme_seg.setTarget(Some(self));
            theme_seg.setAction(Some(objc2::sel!(zipoThemeChanged:)));
        }

        // Default Format
        let fmt_lbl = make_label(
            lang.pick("默认压缩格式", "Default Format"),
            CGRect::new(CGPoint::new(18.0, 106.0), CGSize::new(126.0, 20.0)),
            &NSFont::systemFontOfSize_weight(12.5, 0.2),
            &NSColor::labelColor(),
            NSTextAlignment::Left,
            mtm,
        );
        let fmt_popup = NSPopUpButton::initWithFrame_pullsDown(
            NSPopUpButton::alloc(mtm),
            CGRect::new(CGPoint::new(152.0, 102.0), CGSize::new(336.0, 26.0)),
            false,
        );
        let mut fmt_sel = 0usize;
        for (i, f) in ArchiveFormat::CREATABLE.iter().enumerate() {
            fmt_popup.addItemWithTitle(&NSString::from_str(f.display_name()));
            if *f == cfg.default_format {
                fmt_sel = i;
            }
        }
        fmt_popup.selectItemAtIndex(fmt_sel as isize);
        unsafe {
            fmt_popup.setTarget(Some(self));
            fmt_popup.setAction(Some(objc2::sel!(zipoDefaultFmtChanged:)));
        }

        // Default Level
        let lvl_lbl = make_label(
            lang.pick("默认压缩等级", "Compression"),
            CGRect::new(CGPoint::new(18.0, 148.0), CGSize::new(126.0, 20.0)),
            &NSFont::systemFontOfSize_weight(12.5, 0.2),
            &NSColor::labelColor(),
            NSTextAlignment::Left,
            mtm,
        );
        let lvl_seg = NSSegmentedControl::initWithFrame(
            NSSegmentedControl::alloc(mtm),
            CGRect::new(CGPoint::new(152.0, 144.0), CGSize::new(336.0, 26.0)),
        );
        lvl_seg.setSegmentStyle(NSSegmentStyle::Rounded);
        lvl_seg.setSegmentCount(4);
        for (i, t) in [
            lang.pick("存储", "Store"),
            lang.pick("快速", "Fast"),
            lang.pick("标准", "Normal"),
            lang.pick("极限", "Max"),
        ]
        .iter()
        .enumerate()
        {
            lvl_seg.setLabel_forSegment(&NSString::from_str(t), i as isize);
            lvl_seg.setWidth_forSegment(82.0, i as isize);
        }
        lvl_seg.setSelectedSegment(match cfg.default_level {
            CompressionLevel::Store => 0,
            CompressionLevel::Fast => 1,
            CompressionLevel::Normal => 2,
            CompressionLevel::Maximum => 3,
        });
        unsafe {
            lvl_seg.setTarget(Some(self));
            lvl_seg.setAction(Some(objc2::sel!(zipoDefaultLevelChanged:)));
        }

        // Extract Mode
        let ext_lbl = make_label(
            lang.pick("默认解压策略", "Extract Mode"),
            CGRect::new(CGPoint::new(18.0, 190.0), CGSize::new(126.0, 20.0)),
            &NSFont::systemFontOfSize_weight(12.5, 0.2),
            &NSColor::labelColor(),
            NSTextAlignment::Left,
            mtm,
        );
        let ext_seg = NSSegmentedControl::initWithFrame(
            NSSegmentedControl::alloc(mtm),
            CGRect::new(CGPoint::new(152.0, 186.0), CGSize::new(336.0, 26.0)),
        );
        ext_seg.setSegmentStyle(NSSegmentStyle::Rounded);
        ext_seg.setSegmentCount(3);
        for (i, t) in [
            lang.pick("智能解压", "Smart"),
            lang.pick("直接解压", "Direct"),
            lang.pick("总是建目录", "Subfolder"),
        ]
        .iter()
        .enumerate()
        {
            ext_seg.setLabel_forSegment(&NSString::from_str(t), i as isize);
            ext_seg.setWidth_forSegment(110.0, i as isize);
        }
        ext_seg.setSelectedSegment(match cfg.default_extract_mode {
            ExtractMode::Smart => 0,
            ExtractMode::Direct => 1,
            ExtractMode::IntoSubfolder => 2,
        });
        unsafe {
            ext_seg.setTarget(Some(self));
            ext_seg.setAction(Some(objc2::sel!(zipoExtractModeChanged:)));
        }

        let junk_chk = NSButton::initWithFrame(
            NSButton::alloc(mtm),
            CGRect::new(CGPoint::new(152.0, 238.0), CGSize::new(340.0, 22.0)),
        );
        junk_chk.setButtonType(NSButtonType::Switch);
        junk_chk.setTitle(&NSString::from_str(lang.pick(
            "压缩时自动过滤 .DS_Store 与 __MACOSX 隐藏文件",
            "Exclude .DS_Store and __MACOSX metadata by default",
        )));
        junk_chk.setState(if cfg.exclude_macos_metadata {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
        unsafe {
            junk_chk.setTarget(Some(self));
            junk_chk.setAction(Some(objc2::sel!(zipoToggleExcludeJunk:)));
        }

        let reveal_chk = NSButton::initWithFrame(
            NSButton::alloc(mtm),
            CGRect::new(CGPoint::new(152.0, 272.0), CGSize::new(340.0, 22.0)),
        );
        reveal_chk.setButtonType(NSButtonType::Switch);
        reveal_chk.setTitle(&NSString::from_str(lang.pick(
            "解压完成后在访达中显示结果目录",
            "Reveal output folder in Finder after extraction",
        )));
        reveal_chk.setState(if cfg.open_folder_after_extract {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
        unsafe {
            reveal_chk.setTarget(Some(self));
            reveal_chk.setAction(Some(objc2::sel!(zipoToggleOpenAfterExtract:)));
        }

        card.addSubview(&lang_lbl);
        card.addSubview(&lang_seg);
        card.addSubview(&theme_lbl);
        card.addSubview(&theme_seg);
        card.addSubview(&fmt_lbl);
        card.addSubview(&fmt_popup);
        card.addSubview(&lvl_lbl);
        card.addSubview(&lvl_seg);
        card.addSubview(&ext_lbl);
        card.addSubview(&ext_seg);
        card.addSubview(&junk_chk);
        card.addSubview(&reveal_chk);
        root.addSubview(&card);
    }

    fn build_finder_tab(&self, root: &ZipoCardView, mtm: MainThreadMarker) {
        let lang = current_lang();
        let cfg = self.ivars().config.borrow().clone();

        let card = ZipoCardView::new(
            CGRect::new(CGPoint::new(24.0, 88.0), CGSize::new(512.0, 348.0)),
            SurfaceStyle::Card,
            mtm,
        );

        let title = make_label(
            lang.pick(
                "独立访达右键扩展（ZipoFinderSync.appex）",
                "Standalone Finder Sync Extension (ZipoFinderSync.appex)",
            ),
            CGRect::new(CGPoint::new(18.0, 18.0), CGSize::new(476.0, 22.0)),
            &NSFont::systemFontOfSize_weight(14.0, 0.4),
            &NSColor::labelColor(),
            NSTextAlignment::Left,
            mtm,
        );
        let desc = make_label(
            lang.pick(
                "独立于其他应用运行：右键压缩包可预览/智能解压，右键文件/文件夹可快速 ZIP 或加密压缩。",
                "Runs independently: right-click archives to preview/extract, or files/folders to compress with AES-256.",
            ),
            CGRect::new(CGPoint::new(18.0, 44.0), CGSize::new(476.0, 38.0)),
            &NSFont::systemFontOfSize(12.0),
            &NSColor::secondaryLabelColor(),
            NSTextAlignment::Left,
            mtm,
        );
        desc.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByWordWrapping);
        desc.setMaximumNumberOfLines(0);

        let ext_slot = InlineFeedbackSlot::new(
            CGRect::new(CGPoint::new(18.0, 96.0), CGSize::new(18.0, 18.0)),
            "puzzlepiece.extension",
            mtm,
        );
        let status_lbl = make_label(
            lang.pick("正在检测扩展状态…", "Checking extension status…"),
            CGRect::new(CGPoint::new(44.0, 96.0), CGSize::new(448.0, 20.0)),
            &NSFont::systemFontOfSize_weight(12.5, 0.25),
            &NSColor::labelColor(),
            NSTextAlignment::Left,
            mtm,
        );
        *self.ivars().ext_slot.borrow_mut() = Some(ext_slot);
        *self.ivars().ext_status_label.borrow_mut() = Some(status_lbl.clone());

        let enable_btn = make_push_button(
            lang.pick("一键注册并启用", "Register & Enable"),
            CGRect::new(CGPoint::new(18.0, 130.0), CGSize::new(148.0, 30.0)),
            self,
            objc2::sel!(zipoRegisterExt:),
            true,
            mtm,
        );
        let sys_btn = make_push_button(
            lang.pick("打开系统扩展设置…", "System Extensions…"),
            CGRect::new(CGPoint::new(176.0, 130.0), CGSize::new(164.0, 30.0)),
            self,
            objc2::sel!(zipoOpenExtSettings:),
            false,
            mtm,
        );
        let refresh_btn = make_push_button(
            lang.pick("刷新状态", "Refresh"),
            CGRect::new(CGPoint::new(350.0, 130.0), CGSize::new(96.0, 30.0)),
            self,
            objc2::sel!(zipoRefreshExtStatus:),
            false,
            mtm,
        );

        let layout_lbl = make_label(
            lang.pick("右键菜单样式", "Menu Layout"),
            CGRect::new(CGPoint::new(18.0, 192.0), CGSize::new(120.0, 20.0)),
            &NSFont::systemFontOfSize_weight(12.5, 0.2),
            &NSColor::labelColor(),
            NSTextAlignment::Left,
            mtm,
        );
        let layout_seg = NSSegmentedControl::initWithFrame(
            NSSegmentedControl::alloc(mtm),
            CGRect::new(CGPoint::new(148.0, 188.0), CGSize::new(336.0, 26.0)),
        );
        layout_seg.setSegmentStyle(NSSegmentStyle::Rounded);
        layout_seg.setSegmentCount(2);
        layout_seg.setLabel_forSegment(
            &NSString::from_str(lang.pick("折叠子菜单（Zipo ▶）", "Submenu (Zipo ▶)")),
            0,
        );
        layout_seg.setLabel_forSegment(&NSString::from_str(lang.pick("平铺展开", "Flat Menu")), 1);
        layout_seg.setWidth_forSegment(166.0, 0);
        layout_seg.setWidth_forSegment(166.0, 1);
        layout_seg.setSelectedSegment(match cfg.finder_menu_layout {
            FinderMenuLayout::Submenu => 0,
            FinderMenuLayout::Flat => 1,
        });
        unsafe {
            layout_seg.setTarget(Some(self));
            layout_seg.setAction(Some(objc2::sel!(zipoFinderLayoutChanged:)));
        }

        let note = make_label(
            lang.pick(
                "提示：Bundle ID 为 dev.zipo.app.finder-sync，与其他访达扩展（如 Meno）完全隔离互不干扰。",
                "Note: Uses dedicated bundle ID dev.zipo.app.finder-sync, fully isolated from other Finder extensions.",
            ),
            CGRect::new(CGPoint::new(18.0, 248.0), CGSize::new(476.0, 40.0)),
            &NSFont::systemFontOfSize(11.5),
            &NSColor::tertiaryLabelColor(),
            NSTextAlignment::Left,
            mtm,
        );
        note.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByWordWrapping);
        note.setMaximumNumberOfLines(0);

        card.addSubview(&title);
        card.addSubview(&desc);
        if let Some(ref slot) = *self.ivars().ext_slot.borrow() {
            card.addSubview(slot.view());
        }
        card.addSubview(&status_lbl);
        card.addSubview(&enable_btn);
        card.addSubview(&sys_btn);
        card.addSubview(&refresh_btn);
        card.addSubview(&layout_lbl);
        card.addSubview(&layout_seg);
        card.addSubview(&note);
        root.addSubview(&card);
    }

    fn build_updates_tab(&self, root: &ZipoCardView, mtm: MainThreadMarker) {
        let lang = current_lang();
        let (ver, build, _) = current_bundle_info(env!("CARGO_PKG_VERSION"));

        let card = ZipoCardView::new(
            CGRect::new(CGPoint::new(24.0, 88.0), CGSize::new(512.0, 348.0)),
            SurfaceStyle::Card,
            mtm,
        );

        let title = make_label(
            &format!("Zipo v{ver} (Build {build})"),
            CGRect::new(CGPoint::new(18.0, 22.0), CGSize::new(476.0, 24.0)),
            &NSFont::systemFontOfSize_weight(16.0, 0.45),
            &NSColor::labelColor(),
            NSTextAlignment::Left,
            mtm,
        );
        let subtitle = make_label(
            lang.pick(
                "纯 Rust 原生 macOS 归档预览、智能解压与 AES-256 加密压缩工具（ZIP / 7z / TAR.* / RAR 只读）",
                "Pure-Rust native macOS archive viewer, smart extractor & AES-256 compressor",
            ),
            CGRect::new(CGPoint::new(18.0, 50.0), CGSize::new(476.0, 38.0)),
            &NSFont::systemFontOfSize(12.0),
            &NSColor::secondaryLabelColor(),
            NSTextAlignment::Left,
            mtm,
        );
        subtitle.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByWordWrapping);
        subtitle.setMaximumNumberOfLines(0);

        let update_slot = InlineFeedbackSlot::new(
            CGRect::new(CGPoint::new(18.0, 108.0), CGSize::new(18.0, 18.0)),
            "arrow.clockwise.circle",
            mtm,
        );
        let status_lbl = make_label(
            lang.pick(
                "点击检查来自 MistRipple 的签名更新",
                "Check for Ed25519-signed updates",
            ),
            CGRect::new(CGPoint::new(44.0, 108.0), CGSize::new(448.0, 20.0)),
            &NSFont::systemFontOfSize(12.5),
            &NSColor::secondaryLabelColor(),
            NSTextAlignment::Left,
            mtm,
        );
        *self.ivars().update_slot.borrow_mut() = Some(update_slot);
        *self.ivars().update_status_label.borrow_mut() = Some(status_lbl.clone());

        let check_btn = make_push_button(
            lang.pick("立即检查更新", "Check for Updates"),
            CGRect::new(CGPoint::new(18.0, 144.0), CGSize::new(142.0, 30.0)),
            self,
            objc2::sel!(zipoCheckUpdatesBtn:),
            true,
            mtm,
        );

        let auto_chk = NSButton::initWithFrame(
            NSButton::alloc(mtm),
            CGRect::new(CGPoint::new(18.0, 196.0), CGSize::new(440.0, 22.0)),
        );
        auto_chk.setButtonType(NSButtonType::Switch);
        auto_chk.setTitle(&NSString::from_str(lang.pick(
            "自动检查更新（每天最多一次，默认关闭）",
            "Automatically check for updates daily (off by default)",
        )));
        auto_chk.setState(if load_auto_check_pref() {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
        unsafe {
            auto_chk.setTarget(Some(self));
            auto_chk.setAction(Some(objc2::sel!(zipoToggleAutoUpdate:)));
        }

        card.addSubview(&title);
        card.addSubview(&subtitle);
        if let Some(ref slot) = *self.ivars().update_slot.borrow() {
            card.addSubview(slot.view());
        }
        card.addSubview(&status_lbl);
        card.addSubview(&check_btn);
        card.addSubview(&auto_chk);
        root.addSubview(&card);
    }
}
