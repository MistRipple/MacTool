use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::fs;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAlertStyle, NSApplication, NSBackingStoreType,
    NSBorderType, NSButton, NSColor, NSControlSize, NSControlStateValueOff, NSControlStateValueOn,
    NSFont, NSImageScaling, NSImageView, NSPopUpButton, NSProgressIndicator,
    NSProgressIndicatorStyle, NSScreen, NSScrollView, NSScrollerStyle, NSSearchField, NSSwitch,
    NSTextAlignment, NSTextField, NSVisualEffectBlendingMode, NSVisualEffectMaterial,
    NSVisualEffectState, NSVisualEffectView, NSWindow, NSWindowStyleMask, NSWindowTitleVisibility,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSObject, NSObjectProtocol, NSString};

use meno::core::config::{
    EntrySource, FileTypeEntry, MenoConfig, MenuLayout, NamingStyle, TemplateKind, WatchScope,
    config_file_path, custom_templates_dir, is_icloud_desktop_synced, load_config_from_path,
    save_config_to_path,
};
use meno::core::i18n::{
    Lang, LanguagePref, ThemePref, current_lang, detect_system_lang, localized_app_name,
    localized_type_name, set_current_lang,
};
use meno::core::scanner::{
    build_file_types_from_apps, friendly_app_name, merge_scanned_types, scan_installed_apps,
};
use meno::core::updater::{
    ISSUES_PAGE_URL, InstallOrigin, current_release_arch, detect_install_origin,
};

use crate::ui::app_delegate::{refresh_main_menu_for_language, sync_menu_auto_update_checkmark};
use crate::ui::custom_sheet::present_custom_type_sheet;
use crate::ui::preview_card::LayoutPreviewCard;
use crate::ui::updater_ui::{
    current_bundle_info, load_auto_check_pref, save_auto_check_pref, start_update_check,
};
use crate::ui::widgets::{
    AppleSegmentedPill, BadgeTone, CardStyle, DotTone, MenoCardView, MenoFlippedView,
    MenoHoverRowView, apply_app_appearance, clear_active_hover_row, make_file_type_title_label,
    make_inset_separator, make_label, make_push_button, make_sidebar_icon_badge,
    make_symbol_icon_button, make_transparent_hit_button, sf_symbol, show_alert,
};
use crate::ui::{
    ExtensionStatus, check_extension_status, copy_text_to_pasteboard,
    deduplicate_extension_registrations, dispatch_main_after, enable_finder_extension,
    icon_for_extension, open_external_url, open_system_extensions_settings,
    post_config_changed_notification,
};

// Balanced macOS System Settings geometry with generous Tahoe 20pt corner-safe margins
const WIN_W: f64 = 684.0;
const WIN_H: f64 = 560.0;
const SIDEBAR_W: f64 = 176.0;
const DETAIL_X: f64 = SIDEBAR_W + 0.5;
const DETAIL_W: f64 = WIN_W - DETAIL_X;
const HEADER_H: f64 = 52.0;
const PAD: f64 = 24.0;
const CARD_W: f64 = DETAIL_W - PAD * 2.0;

static RESCAN_IN_FLIGHT: AtomicBool = AtomicBool::new(false);
static RESCAN_HINT_SEQ: AtomicU64 = AtomicU64::new(0);
static EXT_REFRESH_IN_FLIGHT: AtomicBool = AtomicBool::new(false);
static EXT_STATUS_SEQ: AtomicU64 = AtomicU64::new(0);
static COPY_VER_SEQ: AtomicU64 = AtomicU64::new(0);
static STATUS_PROBE_SEQ: AtomicU64 = AtomicU64::new(0);

fn types_default_hint(lang: Lang) -> &'static str {
    lang.pick(
        "悬停任意行可调整菜单顺序或删除自定义类型 · 修改即时生效",
        "Hover any row to reorder or delete custom types · Changes apply instantly",
    )
}

fn feedback_default_sub(lang: Lang) -> &'static str {
    lang.pick(
        "复制版本信息或提交问题建议",
        "Copy version diagnostics or report an issue",
    )
}

thread_local! {
    static ACTIVE_SETTINGS_CTRL: RefCell<Option<Retained<MenoSettingsController>>> =
        const { RefCell::new(None) };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveTab {
    General = 0,
    FileTypes = 1,
    Updates = 2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TypeFilter {
    All = 0,
    Enabled = 1,
    Custom = 2,
}

// ---------------------------------------------------------------------------
// Authentic macOS System Settings Controller (684 × 560)
// ---------------------------------------------------------------------------

pub struct SettingsWindowIvars {
    window: Retained<NSWindow>,
    config: RefCell<MenoConfig>,
    saved_config: RefCell<MenoConfig>,
    active_tab: Cell<ActiveTab>,
    type_filter: Cell<TypeFilter>,
    search_query: RefCell<String>,
    last_ext_status: Cell<ExtensionStatus>,
    last_icloud_detected: Cell<bool>,

    // Sidebar elements
    nav_bgs: [Retained<MenoCardView>; 3],
    nav_labels: [Retained<NSTextField>; 3],
    nav_buttons: [Retained<NSButton>; 3],
    sidebar_badge: Retained<NSTextField>,
    sidebar_dot: Retained<MenoCardView>,
    sidebar_spinner: Retained<NSProgressIndicator>,
    sidebar_check_iv: Retained<NSImageView>,
    sidebar_status_lbl: Retained<NSTextField>,
    sidebar_status_hit: Retained<NSButton>,

    // Detail panes
    pane_general: Retained<MenoFlippedView>,
    pane_types: Retained<MenoFlippedView>,
    pane_updates: Retained<MenoFlippedView>,

    // General pane dynamic & localizable elements
    gen_title_lbl: Retained<NSTextField>,
    warning_banner: Retained<MenoCardView>,
    warning_title_lbl: Retained<NSTextField>,
    enable_ext_btn: Retained<NSButton>,
    enable_ext_spinner: Retained<NSProgressIndicator>,
    icloud_banner: Retained<MenoCardView>,
    icloud_banner_lbl: Retained<NSTextField>,
    icloud_help_btn: Retained<NSButton>,
    general_body: Retained<MenoFlippedView>,
    sec1_lbl: Retained<NSTextField>,
    preview_submenu: LayoutPreviewCard,
    preview_flat: LayoutPreviewCard,
    sec2_lbl: Retained<NSTextField>,
    naming_title_lbl: Retained<NSTextField>,
    naming_popup: Retained<NSPopUpButton>,
    naming_example_lbl: Retained<NSTextField>,
    scope_title_lbl: Retained<NSTextField>,
    scope_sub_lbl: Retained<NSTextField>,
    scope_popup: Retained<NSPopUpButton>,
    theme_title_lbl: Retained<NSTextField>,
    theme_sub_lbl: Retained<NSTextField>,
    theme_seg: AppleSegmentedPill,
    lang_title_lbl: Retained<NSTextField>,
    lang_sub_lbl: Retained<NSTextField>,
    lang_seg: AppleSegmentedPill,
    footer_dot: Retained<MenoCardView>,
    footer_status_lbl: Retained<NSTextField>,
    footer_sys_btn: Retained<NSButton>,

    // File types pane dynamic & localizable elements
    types_title_lbl: Retained<NSTextField>,
    search_field: Retained<NSSearchField>,
    filter_popup: Retained<NSPopUpButton>,
    rescan_btn: Retained<NSButton>,
    rescan_icon_iv: Retained<NSImageView>,
    rescan_spinner: Retained<NSProgressIndicator>,
    add_custom_btn: Retained<NSButton>,
    types_hint_lbl: Retained<NSTextField>,
    list_doc_view: Retained<MenoFlippedView>,
    list_scroll: Retained<NSScrollView>,

    // Updates pane dynamic & localizable elements
    updates_title_lbl: Retained<NSTextField>,
    hero_desc_lbl: Retained<NSTextField>,
    hero_meta_lbl: Retained<NSTextField>,
    upd_title_lbl: Retained<NSTextField>,
    upd_sub_lbl: Retained<NSTextField>,
    check_upd_btn: Retained<NSButton>,
    auto_title_lbl: Retained<NSTextField>,
    auto_sub_lbl: Retained<NSTextField>,
    auto_update_switch: Retained<NSSwitch>,
    sys_title_lbl: Retained<NSTextField>,
    sys_sub_lbl: Retained<NSTextField>,
    about_sys_btn: Retained<NSButton>,
    fb_title_lbl: Retained<NSTextField>,
    copy_ver_btn: Retained<NSButton>,
    issue_btn: Retained<NSButton>,
    feedback_sub_lbl: Retained<NSTextField>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SettingsWindowIvars]
    pub struct MenoSettingsController;

    unsafe impl NSObjectProtocol for MenoSettingsController {}

    impl MenoSettingsController {
        #[unsafe(method(menoSelectTab:))]
        fn act_select_tab(&self, sender: &NSButton) {
            let tab = match sender.tag() {
                1 => ActiveTab::FileTypes,
                2 => ActiveTab::Updates,
                _ => ActiveTab::General,
            };
            self.switch_tab(tab);
        }

        #[unsafe(method(menoSelectSubmenuLayout:))]
        fn act_select_submenu_layout(&self, _sender: Option<&AnyObject>) {
            self.ivars().config.borrow_mut().menu_layout = MenuLayout::Submenu;
            self.persist_and_notify();
            self.update_layout_cards();
        }

        #[unsafe(method(menoSelectFlatLayout:))]
        fn act_select_flat_layout(&self, _sender: Option<&AnyObject>) {
            self.ivars().config.borrow_mut().menu_layout = MenuLayout::Flat;
            self.persist_and_notify();
            self.update_layout_cards();
        }

        #[unsafe(method(menoNamingPopupChanged:))]
        fn act_naming_popup_changed(&self, sender: &NSPopUpButton) {
            let style = if sender.indexOfSelectedItem() == 1 {
                NamingStyle::Windows
            } else {
                NamingStyle::MacOS
            };
            self.ivars().config.borrow_mut().naming_style = style;
            self.persist_and_notify();
            self.update_naming_preview();
        }

        #[unsafe(method(menoScopePopupChanged:))]
        fn act_scope_popup_changed(&self, sender: &NSPopUpButton) {
            let scope = if sender.indexOfSelectedItem() == 1 {
                WatchScope::HomeOnly
            } else {
                WatchScope::AllLocal
            };
            self.ivars().config.borrow_mut().watch_scope = scope;
            self.persist_and_notify();
        }

        #[unsafe(method(menoThemeSegChanged:))]
        fn act_theme_seg_changed(&self, sender: &NSButton) {
            let theme = match sender.tag() {
                1 => ThemePref::Light,
                2 => ThemePref::Dark,
                _ => ThemePref::Auto,
            };
            if self.ivars().config.borrow().theme == theme {
                return;
            }
            self.ivars().config.borrow_mut().theme = theme;
            self.ivars().theme_seg.set_selected(theme as usize);
            apply_app_appearance(theme, self.mtm());
            let _ = self.persist_and_notify();
        }

        #[unsafe(method(menoLangSegChanged:))]
        fn act_lang_seg_changed(&self, sender: &NSButton) {
            let pref = match sender.tag() {
                1 => LanguagePref::Zh,
                2 => LanguagePref::En,
                _ => LanguagePref::Auto,
            };
            if self.ivars().config.borrow().language == pref {
                return;
            }
            self.ivars().config.borrow_mut().language = pref;
            let resolved = pref.resolve(detect_system_lang());
            set_current_lang(resolved);
            self.ivars().lang_seg.set_selected(lang_pref_index(pref));
            if self.persist_and_notify() {
                refresh_main_menu_for_language(self.mtm());
                self.apply_language_ui();
            }
        }

        #[unsafe(method(menoEnableOrRefreshExtension:))]
        fn act_enable_or_refresh(&self, _sender: Option<&AnyObject>) {
            self.enable_or_refresh_extension_async();
        }

        #[unsafe(method(menoOpenSystemSettings:))]
        fn act_open_system_settings(&self, _sender: Option<&AnyObject>) {
            open_system_extensions_settings();
        }

        #[unsafe(method(menoShowICloudHelp:))]
        fn act_show_icloud_help(&self, _sender: Option<&AnyObject>) {
            let lang = current_lang();
            if let Some(mtm) = MainThreadMarker::new() {
                show_alert(
                    lang.pick("关于 iCloud 桌面右键说明", "About iCloud Desktop Right-Click"),
                    lang.pick(
                        "macOS 14 及以上版本由系统独占接管 iCloud 同步的「桌面」与「文稿」目录，第三方访达右键扩展在这些目录中会被系统屏蔽。\n\n你可以按以下任一方式使用 Meno：\n1. 在本地目录（如「下载」或自定义本地文件夹）直接使用右键新建；\n2. 在任意访达窗口顶部工具栏点击「新建文件」按钮（iCloud 目录同样可用）；\n3. 若希望在桌面直接使用右键，可在「系统设置 → Apple 账户 → iCloud → 云盘」中关闭「桌面与文稿文件夹」同步。",
                        "On macOS 14+, Apple’s iCloud FileProvider suppresses third-party Finder Sync context menus inside iCloud-synced Desktop & Documents.\n\nYou can still use Meno in any of these ways:\n1. Right-click directly in any local folder (such as Downloads or local project folders);\n2. Click the “New File” button in Finder’s top toolbar (works in iCloud folders too);\n3. Or disable “Desktop & Documents Folders” under System Settings -> Apple Account -> iCloud -> Drive to restore native Desktop right-click.",
                    ),
                    NSAlertStyle::Informational,
                    mtm,
                );
            }
        }

        #[unsafe(method(menoSearchChanged:))]
        fn act_search_changed(&self, sender: &NSSearchField) {
            let q = sender.stringValue().to_string().trim().to_ascii_lowercase();
            *self.ivars().search_query.borrow_mut() = q;
            self.rebuild_file_type_rows(true);
        }

        #[unsafe(method(menoFilterPopupChanged:))]
        fn act_filter_popup_changed(&self, sender: &NSPopUpButton) {
            let filter = match sender.indexOfSelectedItem() {
                1 => TypeFilter::Enabled,
                2 => TypeFilter::Custom,
                _ => TypeFilter::All,
            };
            self.ivars().type_filter.set(filter);
            self.rebuild_file_type_rows(true);
        }

        #[unsafe(method(menoRescanApps:))]
        fn act_rescan_apps(&self, _sender: Option<&AnyObject>) {
            self.rescan_installed_apps_async();
        }

        #[unsafe(method(menoAddCustomType:))]
        fn act_add_custom_type(&self, _sender: Option<&AnyObject>) {
            self.open_add_custom_sheet();
        }

        #[unsafe(method(menoToggleTypeSwitch:))]
        fn act_toggle_type_switch(&self, sender: &NSSwitch) {
            let idx = sender.tag() as usize;
            let checked = sender.state() == NSControlStateValueOn;
            {
                let mut cfg = self.ivars().config.borrow_mut();
                if let Some(entry) = cfg.file_types.get_mut(idx) {
                    entry.enabled = checked;
                }
            }
            self.persist_and_notify();
            self.update_counts_and_previews();
            if self.ivars().type_filter.get() == TypeFilter::Enabled {
                self.rebuild_file_type_rows(false);
            }
        }

        #[unsafe(method(menoMoveUp:))]
        fn act_move_up(&self, sender: &NSButton) {
            let idx = sender.tag() as usize;
            let only_enabled = self.ivars().type_filter.get() == TypeFilter::Enabled;
            let moved = self
                .ivars()
                .config
                .borrow_mut()
                .move_file_type(idx, true, only_enabled);
            if moved {
                self.persist_and_notify();
                self.rebuild_file_type_rows(false);
            }
        }

        #[unsafe(method(menoMoveDown:))]
        fn act_move_down(&self, sender: &NSButton) {
            let idx = sender.tag() as usize;
            let only_enabled = self.ivars().type_filter.get() == TypeFilter::Enabled;
            let moved = self
                .ivars()
                .config
                .borrow_mut()
                .move_file_type(idx, false, only_enabled);
            if moved {
                self.persist_and_notify();
                self.rebuild_file_type_rows(false);
            }
        }

        #[unsafe(method(menoDeleteCustom:))]
        fn act_delete_custom(&self, sender: &NSButton) {
            let idx = sender.tag() as usize;
            let removed = {
                let mut cfg = self.ivars().config.borrow_mut();
                if idx < cfg.file_types.len() && cfg.file_types[idx].source == EntrySource::Custom {
                    Some(cfg.file_types.remove(idx))
                } else {
                    None
                }
            };
            if let Some(entry) = removed && self.persist_and_notify() {
                if let Some(filename) = entry.custom_template_filename
                    && std::path::Path::new(&filename).file_name() == Some(filename.as_ref())
                    && !self.ivars().config.borrow().file_types.iter().any(|e| {
                        e.custom_template_filename.as_ref() == Some(&filename)
                    })
                {
                    let _ = fs::remove_file(custom_templates_dir().join(filename));
                }
                self.rebuild_file_type_rows(false);
            }
        }

        #[unsafe(method(menoAboutCheckUpdates:))]
        fn act_about_check_updates(&self, _sender: Option<&AnyObject>) {
            start_update_check(true);
        }

        #[unsafe(method(menoAboutToggleAutoUpdate:))]
        fn act_about_toggle_auto_update(&self, sender: &NSSwitch) {
            let enabled = sender.state() == NSControlStateValueOn;
            save_auto_check_pref(enabled);
            sync_menu_auto_update_checkmark(enabled);
        }

        #[unsafe(method(menoAboutCopyVersion:))]
        fn act_about_copy_version(&self, _sender: Option<&AnyObject>) {
            let lang = current_lang();
            let (ver, build, bundle_path) = current_bundle_info();
            let arch = current_release_arch();
            let origin_label = install_origin_label(&bundle_path, lang);
            let summary = format!("Meno v{ver} (Build {build}, {arch}, {origin_label})");
            let _ = copy_text_to_pasteboard(&summary);

            let seq = COPY_VER_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
            self.ivars()
                .copy_ver_btn
                .setTitle(&NSString::from_str(lang.pick("✓ 已复制", "✓ Copied")));
            let copied_line = match lang {
                Lang::Zh => format!("已复制：{summary}"),
                Lang::En => format!("Copied: {summary}"),
            };
            self.ivars()
                .feedback_sub_lbl
                .setStringValue(&NSString::from_str(&copied_line));

            dispatch_main_after(1600, move || {
                if COPY_VER_SEQ.load(Ordering::SeqCst) == seq {
                    ACTIVE_SETTINGS_CTRL.with(|cell| {
                        if let Some(ref ctrl) = *cell.borrow() {
                            let curr = current_lang();
                            ctrl.ivars()
                                .copy_ver_btn
                                .setTitle(&NSString::from_str(curr.pick("复制版本", "Copy Info")));
                            ctrl.ivars()
                                .feedback_sub_lbl
                                .setStringValue(&NSString::from_str(feedback_default_sub(curr)));
                        }
                    });
                }
            });
        }

        #[unsafe(method(menoAboutReportIssue:))]
        fn act_about_report_issue(&self, _sender: Option<&AnyObject>) {
            open_external_url(ISSUES_PAGE_URL);
        }
    }
);

fn load_settings_config(path: &std::path::Path) -> Result<MenoConfig, String> {
    let previous = load_config_from_path(path)?;
    let mut config = previous.clone().unwrap_or_default();
    if config.file_types.is_empty() {
        config.file_types = build_file_types_from_apps(&scan_installed_apps());
    }
    for entry in &mut config.file_types {
        if let Some(ref raw) = entry.app_name {
            entry.app_name = Some(friendly_app_name(raw, entry.app_bundle_id.as_deref()));
        }
    }
    if previous.as_ref() != Some(&config) {
        save_config_to_path(&config, path, previous.as_ref())?;
    }
    Ok(config)
}

impl MenoSettingsController {
    pub fn new(mtm: MainThreadMarker) -> Option<Retained<Self>> {
        let path = config_file_path();
        let config = loop {
            match load_settings_config(&path) {
                Ok(config) => break config,
                Err(error) => {
                    let lang = current_lang();
                    let alert = NSAlert::new(mtm);
                    alert.setAlertStyle(NSAlertStyle::Warning);
                    alert.setMessageText(&NSString::from_str(
                        lang.pick("无法打开 Meno 设置", "Unable to Open Meno Settings"),
                    ));
                    let body = match lang {
                        Lang::Zh => format!(
                            "{error}\n\n配置位置：{}\n请检查文件内容和访问权限后重试。如需重新初始化，请先将原配置移到其他位置。",
                            path.display()
                        ),
                        Lang::En => format!(
                            "{error}\n\nConfig path: {}\nPlease inspect the file and permissions, then retry. To start fresh, move the file aside first.",
                            path.display()
                        ),
                    };
                    alert.setInformativeText(&NSString::from_str(&body));
                    alert.addButtonWithTitle(&NSString::from_str(lang.pick("重试", "Retry")));
                    alert.addButtonWithTitle(&NSString::from_str(lang.pick("退出", "Quit")));
                    if alert.runModal() != NSAlertFirstButtonReturn {
                        return None;
                    }
                }
            }
        };

        let resolved_lang = config.language.resolve(detect_system_lang());
        set_current_lang(resolved_lang);
        apply_app_appearance(config.theme, mtm);

        let rect = if let Some(screen) = NSScreen::mainScreen(mtm) {
            let vf = screen.visibleFrame();
            CGRect::new(
                CGPoint::new(
                    vf.origin.x + (vf.size.width - WIN_W) * 0.5,
                    vf.origin.y + (vf.size.height - WIN_H) * 0.56,
                ),
                CGSize::new(WIN_W, WIN_H),
            )
        } else {
            CGRect::new(CGPoint::new(220.0, 180.0), CGSize::new(WIN_W, WIN_H))
        };

        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                rect,
                NSWindowStyleMask::Titled
                    | NSWindowStyleMask::Closable
                    | NSWindowStyleMask::Miniaturizable
                    | NSWindowStyleMask::FullSizeContentView,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        window.setTitle(&NSString::from_str("Meno"));
        window.setTitlebarAppearsTransparent(true);
        window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        window.setBackgroundColor(Some(&NSColor::windowBackgroundColor()));
        unsafe { window.setReleasedWhenClosed(false) };

        let root = MenoFlippedView::new(
            CGRect::new(CGPoint::ZERO, CGSize::new(WIN_W, WIN_H)),
            mtm,
        );
        window.setContentView(Some(&root));

        // -------------------------------------------------------------------
        // Left Authentic macOS System Settings Sidebar (176pt frosted glass)
        // -------------------------------------------------------------------
        let sidebar_vfx = NSVisualEffectView::initWithFrame(
            NSVisualEffectView::alloc(mtm),
            CGRect::new(CGPoint::ZERO, CGSize::new(SIDEBAR_W, WIN_H)),
        );
        sidebar_vfx.setMaterial(NSVisualEffectMaterial::Sidebar);
        sidebar_vfx.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        sidebar_vfx.setState(NSVisualEffectState::FollowsWindowActiveState);
        root.addSubview(&sidebar_vfx);

        let sidebar = MenoFlippedView::new(
            CGRect::new(CGPoint::ZERO, CGSize::new(SIDEBAR_W, WIN_H)),
            mtm,
        );
        sidebar_vfx.addSubview(&sidebar);

        let nav_specs = [
            (0isize, "gearshape.fill", BadgeTone::Blue, "通用", "菜单布局、命名与范围 (⌘1)"),
            (1isize, "doc.badge.plus", BadgeTone::Teal, "文件类型", "管理支持的新建文件类型 (⌘2)"),
            (2isize, "arrow.triangle.2.circlepath", BadgeTone::Green, "关于与更新", "版本信息与软件更新 (⌘3)"),
        ];
        let mut nav_bgs_vec = Vec::with_capacity(3);
        let mut nav_labels_vec = Vec::with_capacity(3);
        let mut nav_buttons_vec = Vec::with_capacity(3);

        // Start cleanly at HEADER_H (52pt), aligned with right-pane content rhythm
        for (i, &(tag, sym_name, tone, title, tooltip)) in nav_specs.iter().enumerate() {
            let y = HEADER_H + 2.0 + (i as f64) * 36.0;
            let row_w = SIDEBAR_W - 22.0;
            let row_bg = MenoCardView::new(
                CGRect::new(CGPoint::new(11.0, y), CGSize::new(row_w, 32.0)),
                CardStyle::NavRow { selected: i == 0 },
                false,
                mtm,
            );
            sidebar.addSubview(&row_bg);

            let badge = make_sidebar_icon_badge(
                sym_name,
                tone,
                CGRect::new(CGPoint::new(8.0, 6.0), CGSize::new(20.0, 20.0)),
                mtm,
            );
            row_bg.addSubview(&badge);

            let lbl_w = if i == 1 { row_w - 64.0 } else { row_w - 40.0 };
            let lbl = make_label(title, 13.0, false, false, mtm);
            lbl.setFrame(CGRect::new(
                CGPoint::new(36.0, 7.0),
                CGSize::new(lbl_w, 18.0),
            ));
            row_bg.addSubview(&lbl);

            let hit_btn = make_transparent_hit_button(
                CGRect::new(CGPoint::ZERO, CGSize::new(row_w, 32.0)),
                tag,
                mtm,
            );
            hit_btn.setToolTip(Some(&NSString::from_str(tooltip)));
            row_bg.addSubview(&hit_btn);

            nav_bgs_vec.push(row_bg);
            nav_labels_vec.push(lbl);
            nav_buttons_vec.push(hit_btn);
        }

        let sidebar_badge = make_label("", 11.0, true, true, mtm);
        sidebar_badge.setAlignment(NSTextAlignment::Right);
        sidebar_badge.setFrame(CGRect::new(
            CGPoint::new(SIDEBAR_W - 58.0, 8.5),
            CGSize::new(26.0, 15.0),
        ));
        nav_bgs_vec[1].addSubview(&sidebar_badge);

        // Quiet, unobtrusive status line at bottom-left (safe margin from Tahoe 20pt corner)
        let status_row = MenoFlippedView::new(
            CGRect::new(
                CGPoint::new(14.0, WIN_H - 38.0),
                CGSize::new(SIDEBAR_W - 28.0, 22.0),
            ),
            mtm,
        );
        sidebar.addSubview(&status_row);

        let sidebar_dot = MenoCardView::new(
            CGRect::new(CGPoint::new(4.0, 7.5), CGSize::new(7.0, 7.0)),
            CardStyle::StatusDot(DotTone::Green),
            false,
            mtm,
        );
        status_row.addSubview(&sidebar_dot);

        let sidebar_spinner = NSProgressIndicator::initWithFrame(
            NSProgressIndicator::alloc(mtm),
            CGRect::new(CGPoint::new(1.5, 5.0), CGSize::new(12.0, 12.0)),
        );
        sidebar_spinner.setStyle(NSProgressIndicatorStyle::Spinning);
        sidebar_spinner.setControlSize(NSControlSize::Mini);
        sidebar_spinner.setIndeterminate(true);
        sidebar_spinner.setDisplayedWhenStopped(false);
        sidebar_spinner.setHidden(true);
        status_row.addSubview(&sidebar_spinner);

        let sidebar_check_iv = NSImageView::initWithFrame(
            NSImageView::alloc(mtm),
            CGRect::new(CGPoint::new(1.5, 5.0), CGSize::new(12.0, 12.0)),
        );
        sidebar_check_iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        if let Some(img) = sf_symbol("checkmark.circle.fill", 11.5, false) {
            sidebar_check_iv.setImage(Some(&img));
            sidebar_check_iv.setContentTintColor(Some(&NSColor::systemGreenColor()));
        }
        sidebar_check_iv.setHidden(true);
        status_row.addSubview(&sidebar_check_iv);

        let sidebar_status_lbl = make_label("检测扩展…", 11.0, false, true, mtm);
        sidebar_status_lbl.setFrame(CGRect::new(
            CGPoint::new(16.0, 3.5),
            CGSize::new(SIDEBAR_W - 46.0, 15.0),
        ));
        status_row.addSubview(&sidebar_status_lbl);

        let sidebar_status_hit = make_transparent_hit_button(
            CGRect::new(CGPoint::ZERO, CGSize::new(SIDEBAR_W - 28.0, 22.0)),
            0,
            mtm,
        );
        sidebar_status_hit.setToolTip(Some(&NSString::from_str("点击刷新或一键启用访达扩展")));
        status_row.addSubview(&sidebar_status_hit);

        // Ultra-fine 0.5pt Retina vertical hairline separating sidebar and detail canvas
        let v_sep = MenoCardView::new(
            CGRect::new(CGPoint::new(SIDEBAR_W, 0.0), CGSize::new(0.5, WIN_H)),
            CardStyle::Hairline,
            false,
            mtm,
        );
        root.addSubview(&v_sep);

        // -------------------------------------------------------------------
        // Right Pane 0: 通用 (General)
        // -------------------------------------------------------------------
        let pane_general = MenoFlippedView::new(
            CGRect::new(CGPoint::new(DETAIL_X, 0.0), CGSize::new(DETAIL_W, WIN_H)),
            mtm,
        );
        root.addSubview(&pane_general);

        // Unified 52pt header baseline aligned with traffic lights
        let gen_title_lbl = make_label("通用", 15.0, true, false, mtm);
        gen_title_lbl.setFrame(CGRect::new(
            CGPoint::new(PAD, 16.0),
            CGSize::new(220.0, 20.0),
        ));
        pane_general.addSubview(&gen_title_lbl);

        let warning_banner = MenoCardView::new(
            CGRect::new(CGPoint::new(PAD, HEADER_H + 2.0), CGSize::new(CARD_W, 44.0)),
            CardStyle::WarningBanner,
            false,
            mtm,
        );
        warning_banner.setHidden(true);
        pane_general.addSubview(&warning_banner);

        let warn_iv = NSImageView::initWithFrame(
            NSImageView::alloc(mtm),
            CGRect::new(CGPoint::new(12.0, 13.0), CGSize::new(18.0, 18.0)),
        );
        warn_iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        if let Some(img) = sf_symbol("exclamationmark.triangle.fill", 14.5, true) {
            warn_iv.setImage(Some(&img));
            warn_iv.setContentTintColor(Some(&NSColor::systemOrangeColor()));
        }
        warning_banner.addSubview(&warn_iv);

        let warning_title_lbl = make_label("访达扩展尚未启用，右键菜单暂不可用", 12.0, true, false, mtm);
        warning_title_lbl.setFrame(CGRect::new(
            CGPoint::new(36.0, 14.0),
            CGSize::new(CARD_W - 134.0, 16.0),
        ));
        warning_banner.addSubview(&warning_title_lbl);

        let enable_ext_btn = make_push_button(
            "一键启用",
            CGRect::new(CGPoint::new(CARD_W - 92.0, 8.0), CGSize::new(80.0, 28.0)),
            mtm,
        );
        warning_banner.addSubview(&enable_ext_btn);

        let enable_ext_spinner = NSProgressIndicator::initWithFrame(
            NSProgressIndicator::alloc(mtm),
            CGRect::new(CGPoint::new(CARD_W - 60.0, 14.0), CGSize::new(16.0, 16.0)),
        );
        enable_ext_spinner.setStyle(NSProgressIndicatorStyle::Spinning);
        enable_ext_spinner.setControlSize(NSControlSize::Small);
        enable_ext_spinner.setIndeterminate(true);
        enable_ext_spinner.setDisplayedWhenStopped(false);
        enable_ext_spinner.setHidden(true);
        warning_banner.addSubview(&enable_ext_spinner);

        let icloud_banner = MenoCardView::new(
            CGRect::new(CGPoint::new(PAD, HEADER_H + 2.0), CGSize::new(CARD_W, 44.0)),
            CardStyle::InfoBanner,
            false,
            mtm,
        );
        icloud_banner.setHidden(true);
        pane_general.addSubview(&icloud_banner);

        let icloud_iv = NSImageView::initWithFrame(
            NSImageView::alloc(mtm),
            CGRect::new(CGPoint::new(12.0, 13.0), CGSize::new(18.0, 18.0)),
        );
        icloud_iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        if let Some(img) = sf_symbol("icloud.fill", 14.5, true) {
            icloud_iv.setImage(Some(&img));
            icloud_iv.setContentTintColor(Some(&NSColor::systemBlueColor()));
        }
        icloud_banner.addSubview(&icloud_iv);

        let icloud_banner_lbl = make_label(
            "检测到 iCloud 桌面同步，桌面右键受 macOS 系统限制",
            12.0,
            true,
            false,
            mtm,
        );
        icloud_banner_lbl.setFrame(CGRect::new(
            CGPoint::new(36.0, 14.0),
            CGSize::new(CARD_W - 134.0, 16.0),
        ));
        icloud_banner.addSubview(&icloud_banner_lbl);

        let icloud_help_btn = make_push_button(
            "查看说明",
            CGRect::new(CGPoint::new(CARD_W - 92.0, 8.0), CGSize::new(80.0, 28.0)),
            mtm,
        );
        icloud_banner.addSubview(&icloud_help_btn);

        let general_body = MenoFlippedView::new(
            CGRect::new(
                CGPoint::new(0.0, HEADER_H + 4.0),
                CGSize::new(DETAIL_W, WIN_H - HEADER_H - 16.0),
            ),
            mtm,
        );
        pane_general.addSubview(&general_body);

        let sec1_lbl = make_label("右键菜单展示方式", 12.0, true, true, mtm);
        sec1_lbl.setFrame(CGRect::new(
            CGPoint::new(PAD + 2.0, 0.0),
            CGSize::new(260.0, 16.0),
        ));
        general_body.addSubview(&sec1_lbl);

        let preview_gap = 12.0;
        let preview_w = (CARD_W - preview_gap) * 0.5;
        let preview_h = 154.0;
        let preview_submenu = LayoutPreviewCard::new(
            CGRect::new(CGPoint::new(PAD, 20.0), CGSize::new(preview_w, preview_h)),
            true,
            mtm,
        );
        general_body.addSubview(&preview_submenu.card);

        let preview_flat = LayoutPreviewCard::new(
            CGRect::new(
                CGPoint::new(PAD + preview_w + preview_gap, 20.0),
                CGSize::new(preview_w, preview_h),
            ),
            false,
            mtm,
        );
        general_body.addSubview(&preview_flat.card);

        let sec2_lbl = make_label("偏好设置", 12.0, true, true, mtm);
        sec2_lbl.setFrame(CGRect::new(
            CGPoint::new(PAD + 2.0, 188.0),
            CGSize::new(260.0, 16.0),
        ));
        general_body.addSubview(&sec2_lbl);

        let prefs_card = MenoCardView::new(
            CGRect::new(CGPoint::new(PAD, 208.0), CGSize::new(CARD_W, 200.0)),
            CardStyle::GroupedCard,
            false,
            mtm,
        );
        general_body.addSubview(&prefs_card);

        // Row 0 (0..50): Default Naming
        let naming_title_lbl = make_label("默认新建命名", 13.0, true, false, mtm);
        naming_title_lbl.setFrame(CGRect::new(
            CGPoint::new(14.0, 8.0),
            CGSize::new(220.0, 17.0),
        ));
        prefs_card.addSubview(&naming_title_lbl);

        let naming_example_lbl = make_label("", 11.0, false, true, mtm);
        naming_example_lbl.setFrame(CGRect::new(
            CGPoint::new(14.0, 27.0),
            CGSize::new(252.0, 15.0),
        ));
        prefs_card.addSubview(&naming_example_lbl);

        let naming_popup = NSPopUpButton::initWithFrame_pullsDown(
            NSPopUpButton::alloc(mtm),
            CGRect::new(CGPoint::new(CARD_W - 188.0, 12.0), CGSize::new(174.0, 26.0)),
            false,
        );
        naming_popup.addItemWithTitle(&NSString::from_str("macOS 风格（未命名）"));
        naming_popup.addItemWithTitle(&NSString::from_str("Windows 风格（新建…）"));
        naming_popup.selectItemAtIndex(if config.naming_style == NamingStyle::Windows {
            1
        } else {
            0
        });
        prefs_card.addSubview(&naming_popup);

        prefs_card.addSubview(&make_inset_separator(50.0, CARD_W, mtm));

        // Row 1 (50..100): Watch Scope
        let scope_title_lbl = make_label("右键生效范围", 13.0, true, false, mtm);
        scope_title_lbl.setFrame(CGRect::new(
            CGPoint::new(14.0, 58.0),
            CGSize::new(220.0, 17.0),
        ));
        prefs_card.addSubview(&scope_title_lbl);

        let scope_sub_lbl = make_label("控制访达右键生效目录", 11.0, false, true, mtm);
        scope_sub_lbl.setFrame(CGRect::new(
            CGPoint::new(14.0, 77.0),
            CGSize::new(244.0, 15.0),
        ));
        prefs_card.addSubview(&scope_sub_lbl);

        let scope_popup = NSPopUpButton::initWithFrame_pullsDown(
            NSPopUpButton::alloc(mtm),
            CGRect::new(CGPoint::new(CARD_W - 188.0, 62.0), CGSize::new(174.0, 26.0)),
            false,
        );
        scope_popup.addItemWithTitle(&NSString::from_str("全部本地与外接磁盘"));
        scope_popup.addItemWithTitle(&NSString::from_str("仅用户主目录 (~)"));
        scope_popup.selectItemAtIndex(if config.watch_scope == WatchScope::HomeOnly {
            1
        } else {
            0
        });
        prefs_card.addSubview(&scope_popup);

        prefs_card.addSubview(&make_inset_separator(100.0, CARD_W, mtm));

        // Row 2 (100..150): Appearance Mode (Auto / Light / Dark)
        let theme_title_lbl = make_label("外观模式", 13.0, true, false, mtm);
        theme_title_lbl.setFrame(CGRect::new(
            CGPoint::new(14.0, 108.0),
            CGSize::new(220.0, 17.0),
        ));
        prefs_card.addSubview(&theme_title_lbl);

        let theme_sub_lbl = make_label("即时切换浅色、深色或跟随系统", 11.0, false, true, mtm);
        theme_sub_lbl.setFrame(CGRect::new(
            CGPoint::new(14.0, 127.0),
            CGSize::new(244.0, 15.0),
        ));
        prefs_card.addSubview(&theme_sub_lbl);

        let theme_seg = AppleSegmentedPill::new(
            ["自动", "浅色", "深色"],
            config.theme as usize,
            CGRect::new(CGPoint::new(CARD_W - 188.0, 112.0), CGSize::new(174.0, 26.0)),
            mtm,
        );
        prefs_card.addSubview(&theme_seg.track);

        prefs_card.addSubview(&make_inset_separator(150.0, CARD_W, mtm));

        // Row 3 (150..200): Language (Auto / 中文 / EN)
        let lang_title_lbl = make_label("界面与菜单语言", 13.0, true, false, mtm);
        lang_title_lbl.setFrame(CGRect::new(
            CGPoint::new(14.0, 158.0),
            CGSize::new(220.0, 17.0),
        ));
        prefs_card.addSubview(&lang_title_lbl);

        let lang_sub_lbl = make_label("即时切换设置页与访达右键语言", 11.0, false, true, mtm);
        lang_sub_lbl.setFrame(CGRect::new(
            CGPoint::new(14.0, 177.0),
            CGSize::new(244.0, 15.0),
        ));
        prefs_card.addSubview(&lang_sub_lbl);

        let lang_seg = AppleSegmentedPill::new(
            ["自动", "中文", "EN"],
            lang_pref_index(config.language),
            CGRect::new(CGPoint::new(CARD_W - 188.0, 162.0), CGSize::new(174.0, 26.0)),
            mtm,
        );
        prefs_card.addSubview(&lang_seg.track);

        // Minimal calm footer
        let footer_dot = MenoCardView::new(
            CGRect::new(CGPoint::new(PAD + 4.0, 427.0), CGSize::new(7.0, 7.0)),
            CardStyle::StatusDot(DotTone::Green),
            false,
            mtm,
        );
        general_body.addSubview(&footer_dot);

        let footer_status_lbl = make_label(
            "正在检测访达扩展…",
            11.0,
            false,
            true,
            mtm,
        );
        footer_status_lbl.setFrame(CGRect::new(
            CGPoint::new(PAD + 16.0, 423.0),
            CGSize::new(330.0, 15.0),
        ));
        general_body.addSubview(&footer_status_lbl);

        let footer_sys_btn = make_push_button(
            "系统设置…",
            CGRect::new(
                CGPoint::new(DETAIL_W - PAD - 88.0, 420.0),
                CGSize::new(88.0, 22.0),
            ),
            mtm,
        );
        footer_sys_btn.setControlSize(NSControlSize::Small);
        general_body.addSubview(&footer_sys_btn);

        // -------------------------------------------------------------------
        // Right Pane 1: 文件类型 (File Types)
        // -------------------------------------------------------------------
        let pane_types = MenoFlippedView::new(
            CGRect::new(CGPoint::new(DETAIL_X, 0.0), CGSize::new(DETAIL_W, WIN_H)),
            mtm,
        );
        pane_types.setHidden(true);
        root.addSubview(&pane_types);

        let types_title_lbl = make_label("文件类型", 15.0, true, false, mtm);
        types_title_lbl.setFrame(CGRect::new(
            CGPoint::new(PAD, 16.0),
            CGSize::new(180.0, 20.0),
        ));
        pane_types.addSubview(&types_title_lbl);

        // Borderless SF Symbol header actions positioned safely inside Tahoe corner margin.
        // Swap cleanly between `arrow.clockwise.circle`, native small spinning NSProgressIndicator,
        // and a brief green `checkmark.circle.fill` confirmation when rescanning finishes.
        let rescan_wrap = MenoFlippedView::new(
            CGRect::new(
                CGPoint::new(DETAIL_W - PAD - 56.0, 14.0),
                CGSize::new(24.0, 24.0),
            ),
            mtm,
        );
        pane_types.addSubview(&rescan_wrap);

        let rescan_icon_iv = NSImageView::initWithFrame(
            NSImageView::alloc(mtm),
            CGRect::new(CGPoint::ZERO, CGSize::new(24.0, 24.0)),
        );
        rescan_icon_iv.setImageScaling(NSImageScaling::ScaleNone);
        if let Some(img) = sf_symbol("arrow.clockwise.circle", 14.5, false) {
            rescan_icon_iv.setImage(Some(&img));
            rescan_icon_iv.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
        }
        rescan_wrap.addSubview(&rescan_icon_iv);

        let rescan_spinner = NSProgressIndicator::initWithFrame(
            NSProgressIndicator::alloc(mtm),
            CGRect::new(CGPoint::new(4.0, 4.0), CGSize::new(16.0, 16.0)),
        );
        rescan_spinner.setStyle(NSProgressIndicatorStyle::Spinning);
        rescan_spinner.setControlSize(NSControlSize::Small);
        rescan_spinner.setIndeterminate(true);
        rescan_spinner.setDisplayedWhenStopped(false);
        rescan_spinner.setHidden(true);
        rescan_wrap.addSubview(&rescan_spinner);

        let rescan_btn = make_transparent_hit_button(
            CGRect::new(CGPoint::ZERO, CGSize::new(24.0, 24.0)),
            0,
            mtm,
        );
        rescan_btn.setToolTip(Some(&NSString::from_str("重新扫描本机已安装软件 (⌘R)")));
        rescan_wrap.addSubview(&rescan_btn);

        let add_custom_btn = NSButton::initWithFrame(
            NSButton::alloc(mtm),
            CGRect::new(
                CGPoint::new(DETAIL_W - PAD - 24.0, 14.0),
                CGSize::new(24.0, 24.0),
            ),
        );
        add_custom_btn.setTitle(&NSString::from_str(""));
        add_custom_btn.setBordered(false);
        add_custom_btn.setToolTip(Some(&NSString::from_str("添加自定义文件类型或模板 (⌘N)")));
        if let Some(img) = sf_symbol("plus", 14.5, true) {
            add_custom_btn.setImage(Some(&img));
            add_custom_btn.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
        }
        pane_types.addSubview(&add_custom_btn);

        let search_field = NSSearchField::initWithFrame(
            NSSearchField::alloc(mtm),
            CGRect::new(CGPoint::new(PAD, HEADER_H + 2.0), CGSize::new(316.0, 28.0)),
        );
        search_field.setPlaceholderString(Some(&NSString::from_str("搜索类型、后缀或软件名… (⌘F)")));
        search_field.setSendsSearchStringImmediately(true);
        pane_types.addSubview(&search_field);

        let filter_popup = NSPopUpButton::initWithFrame_pullsDown(
            NSPopUpButton::alloc(mtm),
            CGRect::new(
                CGPoint::new(PAD + 324.0, HEADER_H + 3.0),
                CGSize::new(CARD_W - 324.0, 26.0),
            ),
            false,
        );
        filter_popup.addItemWithTitle(&NSString::from_str("全部"));
        filter_popup.addItemWithTitle(&NSString::from_str("已启用"));
        filter_popup.addItemWithTitle(&NSString::from_str("自定义"));
        filter_popup.selectItemAtIndex(0);
        pane_types.addSubview(&filter_popup);

        let list_card_y = HEADER_H + 40.0;
        let list_card_h = WIN_H - list_card_y - 38.0;
        let list_card = MenoCardView::new(
            CGRect::new(CGPoint::new(PAD, list_card_y), CGSize::new(CARD_W, list_card_h)),
            CardStyle::GroupedCard,
            true,
            mtm,
        );
        pane_types.addSubview(&list_card);

        let list_scroll = NSScrollView::initWithFrame(
            NSScrollView::alloc(mtm),
            CGRect::new(
                CGPoint::new(0.5, 0.5),
                CGSize::new(CARD_W - 1.0, list_card_h - 1.0),
            ),
        );
        list_scroll.setHasVerticalScroller(true);
        list_scroll.setHasHorizontalScroller(false);
        list_scroll.setAutohidesScrollers(true);
        list_scroll.setScrollerStyle(NSScrollerStyle::Overlay);
        list_scroll.setBorderType(NSBorderType::NoBorder);
        list_scroll.setDrawsBackground(false);

        let initial_doc_w = list_scroll.contentSize().width;
        let list_doc_view = MenoFlippedView::new(
            CGRect::new(CGPoint::ZERO, CGSize::new(initial_doc_w, list_card_h - 1.0)),
            mtm,
        );
        list_scroll.setDocumentView(Some(&list_doc_view));
        list_card.addSubview(&list_scroll);

        let types_hint_lbl = make_label(types_default_hint(resolved_lang), 11.0, false, true, mtm);
        types_hint_lbl.setFrame(CGRect::new(
            CGPoint::new(PAD + 2.0, WIN_H - 28.0),
            CGSize::new(CARD_W, 15.0),
        ));
        pane_types.addSubview(&types_hint_lbl);

        // -------------------------------------------------------------------
        // Right Pane 2: 关于与更新 (Updates & About)
        // -------------------------------------------------------------------
        let pane_updates = MenoFlippedView::new(
            CGRect::new(CGPoint::new(DETAIL_X, 0.0), CGSize::new(DETAIL_W, WIN_H)),
            mtm,
        );
        pane_updates.setHidden(true);
        root.addSubview(&pane_updates);

        let updates_title_lbl = make_label("关于与更新", 15.0, true, false, mtm);
        updates_title_lbl.setFrame(CGRect::new(
            CGPoint::new(PAD, 16.0),
            CGSize::new(220.0, 20.0),
        ));
        pane_updates.addSubview(&updates_title_lbl);

        let (ver, build_num, bundle_path) = current_bundle_info();
        let arch = current_release_arch();
        let origin_label = install_origin_label(&bundle_path, resolved_lang);

        let hero_card = MenoCardView::new(
            CGRect::new(CGPoint::new(PAD, HEADER_H + 4.0), CGSize::new(CARD_W, 92.0)),
            CardStyle::GroupedCard,
            false,
            mtm,
        );
        pane_updates.addSubview(&hero_card);

        if let Some(icon_img) = NSApplication::sharedApplication(mtm).applicationIconImage() {
            let iv = NSImageView::imageViewWithImage(&icon_img, mtm);
            iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            iv.setFrame(CGRect::new(
                CGPoint::new(16.0, 20.0),
                CGSize::new(52.0, 52.0),
            ));
            hero_card.addSubview(&iv);
        }

        let hero_name = make_label(&format!("Meno  v{ver}"), 16.0, true, false, mtm);
        hero_name.setFrame(CGRect::new(
            CGPoint::new(80.0, 18.0),
            CGSize::new(CARD_W - 96.0, 21.0),
        ));
        hero_card.addSubview(&hero_name);

        let hero_desc_lbl = make_label(
            "纯 Rust 原生 macOS 访达右键「新建文件」工具",
            12.0,
            false,
            false,
            mtm,
        );
        hero_desc_lbl.setFrame(CGRect::new(
            CGPoint::new(80.0, 41.0),
            CGSize::new(CARD_W - 96.0, 16.0),
        ));
        hero_card.addSubview(&hero_desc_lbl);

        let hero_meta_lbl = make_label(
            &format!("Build {build_num}  ·  {arch}  ·  {origin_label}"),
            11.0,
            false,
            true,
            mtm,
        );
        hero_meta_lbl.setFrame(CGRect::new(
            CGPoint::new(80.0, 61.0),
            CGSize::new(CARD_W - 96.0, 15.0),
        ));
        hero_card.addSubview(&hero_meta_lbl);

        let updates_card = MenoCardView::new(
            CGRect::new(CGPoint::new(PAD, HEADER_H + 112.0), CGSize::new(CARD_W, 224.0)),
            CardStyle::GroupedCard,
            false,
            mtm,
        );
        pane_updates.addSubview(&updates_card);

        let upd_title_lbl = make_label("软件更新", 13.0, true, false, mtm);
        upd_title_lbl.setFrame(CGRect::new(CGPoint::new(14.0, 10.0), CGSize::new(220.0, 18.0)));
        updates_card.addSubview(&upd_title_lbl);
        let upd_sub_lbl = make_label("校验 Ed25519 签名清单并自动原子升级", 11.0, false, true, mtm);
        upd_sub_lbl.setFrame(CGRect::new(CGPoint::new(14.0, 30.0), CGSize::new(272.0, 15.0)));
        updates_card.addSubview(&upd_sub_lbl);
        let check_upd_btn = make_push_button(
            "检查更新…",
            CGRect::new(CGPoint::new(CARD_W - 114.0, 14.0), CGSize::new(100.0, 28.0)),
            mtm,
        );
        updates_card.addSubview(&check_upd_btn);

        updates_card.addSubview(&make_inset_separator(56.0, CARD_W, mtm));

        let auto_title_lbl = make_label("每天自动检查更新", 13.0, true, false, mtm);
        auto_title_lbl.setFrame(CGRect::new(CGPoint::new(14.0, 66.0), CGSize::new(240.0, 18.0)));
        updates_card.addSubview(&auto_title_lbl);
        let auto_sub_lbl = make_label("默认关闭，开启后每天最多静默检查一次", 11.0, false, true, mtm);
        auto_sub_lbl.setFrame(CGRect::new(CGPoint::new(14.0, 86.0), CGSize::new(290.0, 15.0)));
        updates_card.addSubview(&auto_sub_lbl);

        let auto_update_switch = NSSwitch::initWithFrame(
            NSSwitch::alloc(mtm),
            CGRect::new(CGPoint::ZERO, CGSize::new(38.0, 22.0)),
        );
        auto_update_switch.setControlSize(NSControlSize::Small);
        auto_update_switch.sizeToFit();
        let auto_sw_sz = auto_update_switch.frame().size;
        auto_update_switch.setFrame(CGRect::new(
            CGPoint::new(
                CARD_W - auto_sw_sz.width - 14.0,
                56.0 + (56.0 - auto_sw_sz.height) * 0.5,
            ),
            auto_sw_sz,
        ));
        auto_update_switch.setState(if load_auto_check_pref() {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
        updates_card.addSubview(&auto_update_switch);

        updates_card.addSubview(&make_inset_separator(112.0, CARD_W, mtm));

        let sys_title_lbl = make_label("访达扩展系统设置", 13.0, true, false, mtm);
        sys_title_lbl.setFrame(CGRect::new(CGPoint::new(14.0, 122.0), CGSize::new(240.0, 18.0)));
        updates_card.addSubview(&sys_title_lbl);
        let sys_sub_lbl = make_label("在 macOS 系统设置中管理 Meno 扩展", 11.0, false, true, mtm);
        sys_sub_lbl.setFrame(CGRect::new(CGPoint::new(14.0, 142.0), CGSize::new(272.0, 15.0)));
        updates_card.addSubview(&sys_sub_lbl);
        let about_sys_btn = make_push_button(
            "打开设置…",
            CGRect::new(CGPoint::new(CARD_W - 114.0, 126.0), CGSize::new(100.0, 28.0)),
            mtm,
        );
        updates_card.addSubview(&about_sys_btn);

        updates_card.addSubview(&make_inset_separator(168.0, CARD_W, mtm));

        let fb_title_lbl = make_label("诊断与反馈", 13.0, true, false, mtm);
        fb_title_lbl.setFrame(CGRect::new(CGPoint::new(14.0, 178.0), CGSize::new(200.0, 18.0)));
        updates_card.addSubview(&fb_title_lbl);
        let feedback_sub_lbl = make_label(feedback_default_sub(resolved_lang), 11.0, false, true, mtm);
        feedback_sub_lbl.setFrame(CGRect::new(CGPoint::new(14.0, 198.0), CGSize::new(236.0, 15.0)));
        updates_card.addSubview(&feedback_sub_lbl);
        let copy_ver_btn = make_push_button(
            "复制版本",
            CGRect::new(CGPoint::new(CARD_W - 196.0, 182.0), CGSize::new(86.0, 28.0)),
            mtm,
        );
        updates_card.addSubview(&copy_ver_btn);
        let issue_btn = make_push_button(
            "反馈问题…",
            CGRect::new(CGPoint::new(CARD_W - 104.0, 182.0), CGSize::new(90.0, 28.0)),
            mtm,
        );
        updates_card.addSubview(&issue_btn);

        let nav_bgs: [Retained<MenoCardView>; 3] = nav_bgs_vec.try_into().ok().unwrap();
        let nav_labels: [Retained<NSTextField>; 3] = nav_labels_vec.try_into().ok().unwrap();
        let nav_buttons: [Retained<NSButton>; 3] = nav_buttons_vec.try_into().ok().unwrap();

        let this = mtm.alloc::<Self>().set_ivars(SettingsWindowIvars {
            window,
            saved_config: RefCell::new(config.clone()),
            config: RefCell::new(config),
            active_tab: Cell::new(ActiveTab::General),
            type_filter: Cell::new(TypeFilter::All),
            search_query: RefCell::new(String::new()),
            last_ext_status: Cell::new(ExtensionStatus::Enabled),
            last_icloud_detected: Cell::new(false),
            nav_bgs,
            nav_labels,
            nav_buttons,
            sidebar_badge,
            sidebar_dot,
            sidebar_spinner,
            sidebar_check_iv,
            sidebar_status_lbl,
            sidebar_status_hit,
            pane_general,
            pane_types,
            pane_updates,
            gen_title_lbl,
            warning_banner,
            warning_title_lbl,
            enable_ext_btn,
            enable_ext_spinner,
            icloud_banner,
            icloud_banner_lbl,
            icloud_help_btn,
            general_body,
            sec1_lbl,
            preview_submenu,
            preview_flat,
            sec2_lbl,
            naming_title_lbl,
            naming_popup,
            naming_example_lbl,
            scope_title_lbl,
            scope_sub_lbl,
            scope_popup,
            theme_title_lbl,
            theme_sub_lbl,
            theme_seg,
            lang_title_lbl,
            lang_sub_lbl,
            lang_seg,
            footer_dot,
            footer_status_lbl,
            footer_sys_btn,
            types_title_lbl,
            search_field,
            filter_popup,
            rescan_btn,
            rescan_icon_iv,
            rescan_spinner,
            add_custom_btn,
            types_hint_lbl,
            list_doc_view,
            list_scroll,
            updates_title_lbl,
            hero_desc_lbl,
            hero_meta_lbl,
            upd_title_lbl,
            upd_sub_lbl,
            check_upd_btn,
            auto_title_lbl,
            auto_sub_lbl,
            auto_update_switch,
            sys_title_lbl,
            sys_sub_lbl,
            about_sys_btn,
            fb_title_lbl,
            copy_ver_btn,
            issue_btn,
            feedback_sub_lbl,
        });
        let ctrl: Retained<Self> = unsafe { msg_send![super(this), init] };

        let target: &AnyObject = &ctrl;
        unsafe {
            for btn in &ctrl.ivars().nav_buttons {
                btn.setTarget(Some(target));
                btn.setAction(Some(objc2::sel!(menoSelectTab:)));
            }
            ctrl.ivars().sidebar_status_hit.setTarget(Some(target));
            ctrl.ivars()
                .sidebar_status_hit
                .setAction(Some(objc2::sel!(menoEnableOrRefreshExtension:)));
            ctrl.ivars().enable_ext_btn.setTarget(Some(target));
            ctrl.ivars()
                .enable_ext_btn
                .setAction(Some(objc2::sel!(menoEnableOrRefreshExtension:)));
            ctrl.ivars().icloud_help_btn.setTarget(Some(target));
            ctrl.ivars()
                .icloud_help_btn
                .setAction(Some(objc2::sel!(menoShowICloudHelp:)));
            ctrl.ivars().footer_sys_btn.setTarget(Some(target));
            ctrl.ivars()
                .footer_sys_btn
                .setAction(Some(objc2::sel!(menoOpenSystemSettings:)));

            ctrl.ivars().preview_submenu.hit.setTarget(Some(target));
            ctrl.ivars()
                .preview_submenu
                .hit
                .setAction(Some(objc2::sel!(menoSelectSubmenuLayout:)));
            ctrl.ivars().preview_flat.hit.setTarget(Some(target));
            ctrl.ivars()
                .preview_flat
                .hit
                .setAction(Some(objc2::sel!(menoSelectFlatLayout:)));

            ctrl.ivars().naming_popup.setTarget(Some(target));
            ctrl.ivars()
                .naming_popup
                .setAction(Some(objc2::sel!(menoNamingPopupChanged:)));
            ctrl.ivars().scope_popup.setTarget(Some(target));
            ctrl.ivars()
                .scope_popup
                .setAction(Some(objc2::sel!(menoScopePopupChanged:)));
            ctrl.ivars()
                .theme_seg
                .set_target_action(target, objc2::sel!(menoThemeSegChanged:));
            ctrl.ivars()
                .lang_seg
                .set_target_action(target, objc2::sel!(menoLangSegChanged:));

            ctrl.ivars().search_field.setTarget(Some(target));
            ctrl.ivars()
                .search_field
                .setAction(Some(objc2::sel!(menoSearchChanged:)));
            ctrl.ivars().filter_popup.setTarget(Some(target));
            ctrl.ivars()
                .filter_popup
                .setAction(Some(objc2::sel!(menoFilterPopupChanged:)));
            ctrl.ivars().rescan_btn.setTarget(Some(target));
            ctrl.ivars()
                .rescan_btn
                .setAction(Some(objc2::sel!(menoRescanApps:)));
            ctrl.ivars().add_custom_btn.setTarget(Some(target));
            ctrl.ivars()
                .add_custom_btn
                .setAction(Some(objc2::sel!(menoAddCustomType:)));

            ctrl.ivars().check_upd_btn.setTarget(Some(target));
            ctrl.ivars()
                .check_upd_btn
                .setAction(Some(objc2::sel!(menoAboutCheckUpdates:)));
            ctrl.ivars().auto_update_switch.setTarget(Some(target));
            ctrl.ivars()
                .auto_update_switch
                .setAction(Some(objc2::sel!(menoAboutToggleAutoUpdate:)));
            ctrl.ivars().about_sys_btn.setTarget(Some(target));
            ctrl.ivars()
                .about_sys_btn
                .setAction(Some(objc2::sel!(menoOpenSystemSettings:)));
            ctrl.ivars().copy_ver_btn.setTarget(Some(target));
            ctrl.ivars()
                .copy_ver_btn
                .setAction(Some(objc2::sel!(menoAboutCopyVersion:)));
            ctrl.ivars().issue_btn.setTarget(Some(target));
            ctrl.ivars()
                .issue_btn
                .setAction(Some(objc2::sel!(menoAboutReportIssue:)));
        }

        ACTIVE_SETTINGS_CTRL.with(|cell| {
            *cell.borrow_mut() = Some(ctrl.clone());
        });

        ctrl.update_layout_cards();
        ctrl.apply_language_ui();
        ctrl.switch_tab(ActiveTab::General);
        Some(ctrl)
    }

    pub fn show(&self) {
        self.sync_auto_update_switch();
        self.ivars().window.makeKeyAndOrderFront(None);
        // Probe PlugInKit & iCloud status off the main thread so window display is instantaneous.
        self.refresh_extension_status_async(true);
    }

    pub fn sync_auto_update_switch(&self) {
        self.ivars()
            .auto_update_switch
            .setState(if load_auto_check_pref() {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
    }

    pub fn switch_tab(&self, tab: ActiveTab) {
        clear_active_hover_row();
        self.ivars().active_tab.set(tab);
        let idx = tab as usize;
        self.ivars().pane_general.setHidden(tab != ActiveTab::General);
        self.ivars().pane_types.setHidden(tab != ActiveTab::FileTypes);
        self.ivars().pane_updates.setHidden(tab != ActiveTab::Updates);

        let accent = NSColor::controlAccentColor();
        let primary = NSColor::labelColor();
        let semi_font = NSFont::systemFontOfSize_weight(13.0, unsafe {
            objc2_app_kit::NSFontWeightSemibold
        });
        let reg_font = NSFont::systemFontOfSize_weight(13.0, unsafe {
            objc2_app_kit::NSFontWeightRegular
        });

        for i in 0..3 {
            let selected = i == idx;
            self.ivars().nav_bgs[i].set_style(CardStyle::NavRow { selected });
            self.ivars().nav_labels[i].setFont(Some(if selected {
                &semi_font
            } else {
                &reg_font
            }));
            self.ivars().nav_labels[i].setTextColor(Some(if selected {
                &accent
            } else {
                &primary
            }));
        }
    }

    pub fn focus_search(&self) {
        self.switch_tab(ActiveTab::FileTypes);
        self.ivars().window.makeKeyAndOrderFront(None);
        let _ = self
            .ivars()
            .window
            .makeFirstResponder(Some(&self.ivars().search_field));
    }

    pub fn open_add_custom_sheet(&self) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        self.switch_tab(ActiveTab::FileTypes);
        self.ivars().window.makeKeyAndOrderFront(None);
        present_custom_type_sheet(&self.ivars().window, mtm, |new_entry| {
            ACTIVE_SETTINGS_CTRL.with(|cell| {
                if let Some(ref ctrl) = *cell.borrow() {
                    ctrl.insert_custom_entry(new_entry);
                }
            });
        });
    }

    fn insert_custom_entry(&self, entry: FileTypeEntry) {
        self.ivars().config.borrow_mut().file_types.insert(0, entry);
        self.persist_and_notify();
        self.rebuild_file_type_rows(true);
    }

    pub fn rescan_installed_apps_async(&self) {
        if RESCAN_IN_FLIGHT
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        RESCAN_HINT_SEQ.fetch_add(1, Ordering::SeqCst);
        let lang = current_lang();
        self.ivars().rescan_btn.setEnabled(false);
        self.start_rescan_spin();
        self.ivars().types_hint_lbl.setStringValue(&NSString::from_str(
            lang.pick("正在重新扫描本机已安装软件…", "Scanning installed applications…"),
        ));

        std::thread::spawn(|| {
            let started_at = Instant::now();
            let apps = scan_installed_apps();
            let scanned = build_file_types_from_apps(&apps);
            // Keep the native spinner visible briefly (~420ms) so fast scans give clear
            // visual confirmation instead of looking like an accidental blink.
            let min_spin = Duration::from_millis(420);
            if let Some(remaining) = min_spin.checked_sub(started_at.elapsed()) {
                std::thread::sleep(remaining);
            }
            DispatchQueue::main().exec_async(move || {
                RESCAN_IN_FLIGHT.store(false, Ordering::SeqCst);
                ACTIVE_SETTINGS_CTRL.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow() {
                        ctrl.apply_rescan_results(scanned);
                    }
                });
            });
        });
    }

    fn start_rescan_spin(&self) {
        self.ivars().rescan_icon_iv.setHidden(true);
        self.ivars().rescan_spinner.setHidden(false);
        unsafe { self.ivars().rescan_spinner.startAnimation(None) };
    }

    fn stop_rescan_spin_with_checkmark(&self, seq: u64) {
        unsafe { self.ivars().rescan_spinner.stopAnimation(None) };
        self.ivars().rescan_spinner.setHidden(true);
        let iv = &self.ivars().rescan_icon_iv;
        if let Some(img) = sf_symbol("checkmark.circle.fill", 14.5, false) {
            iv.setImage(Some(&img));
            iv.setContentTintColor(Some(&NSColor::systemGreenColor()));
        }
        iv.setHidden(false);

        dispatch_main_after(1100, move || {
            if RESCAN_HINT_SEQ.load(Ordering::SeqCst) == seq {
                ACTIVE_SETTINGS_CTRL.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow() {
                        let iv = &ctrl.ivars().rescan_icon_iv;
                        if let Some(img) = sf_symbol("arrow.clockwise.circle", 14.5, false) {
                            iv.setImage(Some(&img));
                            iv.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
                        }
                    }
                });
            }
        });
    }

    fn apply_rescan_results(&self, scanned: Vec<FileTypeEntry>) {
        let lang = current_lang();
        let seq = RESCAN_HINT_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
        self.stop_rescan_spin_with_checkmark(seq);
        self.ivars().rescan_btn.setEnabled(true);
        let (added_count, total_count) = {
            let mut cfg = self.ivars().config.borrow_mut();
            let existing_ids: HashSet<String> =
                cfg.file_types.iter().map(|e| e.id.clone()).collect();
            cfg.file_types = merge_scanned_types(&cfg.file_types, scanned);
            let added = cfg
                .file_types
                .iter()
                .filter(|e| !existing_ids.contains(&e.id))
                .count();
            (added, cfg.file_types.len())
        };
        if !self.persist_and_notify() {
            self.ivars().types_hint_lbl.setStringValue(&NSString::from_str(
                lang.pick(
                    "扫描结果未保存，可重新扫描",
                    "Scan results were not saved; please rescan",
                ),
            ));
            return;
        }
        self.rebuild_file_type_rows(false);

        let feedback = match (lang, added_count > 0) {
            (Lang::Zh, true) => {
                format!("扫描完成 · 新增 {added_count} 种文件类型（共 {total_count} 种）")
            }
            (Lang::Zh, false) => {
                format!("扫描完成 · 已是最新（共 {total_count} 种文件类型）")
            }
            (Lang::En, true) => {
                format!("Scan complete · Added {added_count} file types ({total_count} total)")
            }
            (Lang::En, false) => {
                format!("Scan complete · Up to date ({total_count} file types)")
            }
        };
        self.ivars()
            .types_hint_lbl
            .setStringValue(&NSString::from_str(&feedback));

        dispatch_main_after(2600, move || {
            if RESCAN_HINT_SEQ.load(Ordering::SeqCst) == seq {
                ACTIVE_SETTINGS_CTRL.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow() {
                        ctrl.ivars()
                            .types_hint_lbl
                            .setStringValue(&NSString::from_str(types_default_hint(
                                current_lang(),
                            )));
                    }
                });
            }
        });
    }

    fn enable_or_refresh_extension_async(&self) {
        if EXT_REFRESH_IN_FLIGHT
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        EXT_STATUS_SEQ.fetch_add(1, Ordering::SeqCst);
        let lang = current_lang();

        self.ivars().sidebar_dot.setHidden(true);
        self.ivars().sidebar_check_iv.setHidden(true);
        self.ivars().sidebar_spinner.setHidden(false);
        unsafe { self.ivars().sidebar_spinner.startAnimation(None) };
        self.ivars()
            .sidebar_status_lbl
            .setStringValue(&NSString::from_str(
                lang.pick("正在检查扩展…", "Checking extension…"),
            ));

        self.ivars().enable_ext_btn.setEnabled(false);
        self.ivars().enable_ext_btn.setHidden(true);
        self.ivars().enable_ext_spinner.setHidden(false);
        unsafe { self.ivars().enable_ext_spinner.startAnimation(None) };

        std::thread::spawn(|| {
            let started_at = Instant::now();
            let outcome = enable_finder_extension();
            let status = match &outcome {
                Ok(s) => *s,
                Err(_) => check_extension_status(),
            };
            let icloud_detected = is_icloud_desktop_synced();
            let min_spin = Duration::from_millis(420);
            if let Some(remaining) = min_spin.checked_sub(started_at.elapsed()) {
                std::thread::sleep(remaining);
            }
            DispatchQueue::main().exec_async(move || {
                EXT_REFRESH_IN_FLIGHT.store(false, Ordering::SeqCst);
                ACTIVE_SETTINGS_CTRL.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow() {
                        ctrl.finish_enable_or_refresh_extension(outcome, status, icloud_detected);
                    }
                });
            });
        });
    }

    fn finish_enable_or_refresh_extension(
        &self,
        outcome: Result<ExtensionStatus, String>,
        status: ExtensionStatus,
        icloud_detected: bool,
    ) {
        unsafe {
            self.ivars().sidebar_spinner.stopAnimation(None);
            self.ivars().enable_ext_spinner.stopAnimation(None);
        }
        self.ivars().sidebar_spinner.setHidden(true);
        self.ivars().enable_ext_spinner.setHidden(true);
        self.ivars().enable_ext_btn.setHidden(false);
        self.ivars().enable_ext_btn.setEnabled(true);
        self.ivars().sidebar_dot.setHidden(false);

        self.ivars().last_ext_status.set(status);
        self.ivars().last_icloud_detected.set(icloud_detected);
        self.apply_extension_status_snapshot(status, icloud_detected);

        let lang = current_lang();
        match outcome {
            Ok(_) => {
                post_config_changed_notification();
                let seq = EXT_STATUS_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
                self.ivars().sidebar_dot.setHidden(true);
                self.ivars().sidebar_check_iv.setHidden(false);
                self.ivars()
                    .sidebar_status_lbl
                    .setStringValue(&NSString::from_str(
                        lang.pick("访达扩展正常", "Extension Ready"),
                    ));
                dispatch_main_after(1100, move || {
                    if EXT_STATUS_SEQ.load(Ordering::SeqCst) == seq {
                        ACTIVE_SETTINGS_CTRL.with(|cell| {
                            if let Some(ref ctrl) = *cell.borrow() {
                                ctrl.ivars().sidebar_check_iv.setHidden(true);
                                ctrl.ivars().sidebar_dot.setHidden(false);
                                ctrl.apply_extension_status_snapshot(
                                    ctrl.ivars().last_ext_status.get(),
                                    ctrl.ivars().last_icloud_detected.get(),
                                );
                            }
                        });
                    }
                });
            }
            Err(err) => {
                if let Some(mtm) = MainThreadMarker::new() {
                    show_alert(
                        lang.pick(
                            "无法自动启用访达扩展",
                            "Could Not Enable Finder Extension Automatically",
                        ),
                        &err,
                        NSAlertStyle::Informational,
                        mtm,
                    );
                }
            }
        }
    }

    fn persist_and_notify(&self) -> bool {
        let ivars = self.ivars();
        let path = config_file_path();
        let result = save_config_to_path(
            &ivars.config.borrow(),
            &path,
            Some(&ivars.saved_config.borrow()),
        );
        if let Err(error) = result {
            let saved = ivars.saved_config.borrow().clone();
            let saved_theme = saved.theme;
            let saved_lang_pref = saved.language;
            ivars
                .naming_popup
                .selectItemAtIndex(isize::from(saved.naming_style == NamingStyle::Windows));
            ivars
                .scope_popup
                .selectItemAtIndex(isize::from(saved.watch_scope == WatchScope::HomeOnly));
            ivars.theme_seg.set_selected(saved_theme as usize);
            ivars.lang_seg.set_selected(lang_pref_index(saved_lang_pref));
            *ivars.config.borrow_mut() = saved;

            let resolved = saved_lang_pref.resolve(detect_system_lang());
            set_current_lang(resolved);
            apply_app_appearance(saved_theme, self.mtm());
            refresh_main_menu_for_language(self.mtm());

            self.update_layout_cards();
            self.apply_language_ui();
            let body = match resolved {
                Lang::Zh => format!("{error}\n\n配置位置：{}", path.display()),
                Lang::En => format!("{error}\n\nConfig path: {}", path.display()),
            };
            show_alert(
                resolved.pick("设置未保存", "Settings Not Saved"),
                &body,
                NSAlertStyle::Warning,
                self.mtm(),
            );
            return false;
        }
        ivars.saved_config.replace(ivars.config.borrow().clone());
        post_config_changed_notification();
        true
    }

    fn apply_language_ui(&self) {
        let lang = current_lang();
        let iv = self.ivars();

        // Sidebar navigation & tooltips
        let nav_titles = [
            lang.pick("通用", "General"),
            lang.pick("文件类型", "File Types"),
            lang.pick("关于与更新", "About & Updates"),
        ];
        let nav_tips = [
            lang.pick("菜单布局、命名、外观与语言 (⌘1)", "Layout, naming, appearance & language (⌘1)"),
            lang.pick("管理支持的新建文件类型 (⌘2)", "Manage enabled file types & templates (⌘2)"),
            lang.pick("版本信息与软件更新 (⌘3)", "Version info & software updates (⌘3)"),
        ];
        for i in 0..3 {
            iv.nav_labels[i].setStringValue(&NSString::from_str(nav_titles[i]));
            iv.nav_buttons[i].setToolTip(Some(&NSString::from_str(nav_tips[i])));
        }
        iv.sidebar_status_hit.setToolTip(Some(&NSString::from_str(
            lang.pick("点击刷新或一键启用访达扩展", "Click to refresh or enable Finder extension"),
        )));

        // General pane
        iv.gen_title_lbl
            .setStringValue(&NSString::from_str(lang.pick("通用", "General")));
        iv.enable_ext_btn
            .setTitle(&NSString::from_str(lang.pick("一键启用", "Enable")));
        iv.icloud_banner_lbl.setStringValue(&NSString::from_str(lang.pick(
            "检测到 iCloud 桌面同步，桌面右键受 macOS 系统限制",
            "iCloud Desktop sync detected — Desktop right-click is restricted",
        )));
        iv.icloud_help_btn
            .setTitle(&NSString::from_str(lang.pick("查看说明", "Details")));
        iv.sec1_lbl.setStringValue(&NSString::from_str(lang.pick(
            "右键菜单展示方式",
            "Context Menu Layout",
        )));
        iv.preview_submenu.apply_language(lang);
        iv.preview_flat.apply_language(lang);
        iv.sec2_lbl
            .setStringValue(&NSString::from_str(lang.pick("偏好设置", "Preferences")));
        iv.naming_title_lbl
            .setStringValue(&NSString::from_str(lang.pick("默认新建命名", "Default Naming")));
        if let Some(item0) = iv.naming_popup.itemAtIndex(0) {
            item0.setTitle(&NSString::from_str(lang.pick(
                "macOS 风格（未命名）",
                "macOS (Untitled)",
            )));
        }
        if let Some(item1) = iv.naming_popup.itemAtIndex(1) {
            item1.setTitle(&NSString::from_str(lang.pick(
                "Windows 风格（新建…）",
                "Windows (New…)",
            )));
        }
        iv.naming_popup.synchronizeTitleAndSelectedItem();
        iv.scope_title_lbl
            .setStringValue(&NSString::from_str(lang.pick("右键生效范围", "Active Scope")));
        iv.scope_sub_lbl.setStringValue(&NSString::from_str(lang.pick(
            "控制访达右键生效目录",
            "Folders where Finder right-click is active",
        )));
        if let Some(item0) = iv.scope_popup.itemAtIndex(0) {
            item0.setTitle(&NSString::from_str(lang.pick(
                "全部本地与外接磁盘",
                "All Local & External",
            )));
        }
        if let Some(item1) = iv.scope_popup.itemAtIndex(1) {
            item1.setTitle(&NSString::from_str(lang.pick(
                "仅用户主目录 (~)",
                "Home Folder Only (~)",
            )));
        }
        iv.scope_popup.synchronizeTitleAndSelectedItem();
        iv.theme_title_lbl
            .setStringValue(&NSString::from_str(lang.pick("外观模式", "Appearance")));
        iv.theme_sub_lbl.setStringValue(&NSString::from_str(lang.pick(
            "即时切换浅色、深色或跟随系统",
            "Switch light, dark, or match macOS",
        )));
        iv.theme_seg.set_titles([
            lang.pick("自动", "Auto"),
            lang.pick("浅色", "Light"),
            lang.pick("深色", "Dark"),
        ]);
        iv.lang_title_lbl.setStringValue(&NSString::from_str(lang.pick(
            "界面与菜单语言",
            "Language",
        )));
        iv.lang_sub_lbl.setStringValue(&NSString::from_str(lang.pick(
            "即时切换设置页与访达右键语言",
            "Applies to Settings and Finder right-click menu",
        )));
        iv.lang_seg
            .set_titles([lang.pick("自动", "Auto"), "中文", "EN"]);
        iv.footer_sys_btn
            .setTitle(&NSString::from_str(lang.pick("系统设置…", "Settings…")));

        // File types pane
        iv.types_title_lbl
            .setStringValue(&NSString::from_str(lang.pick("文件类型", "File Types")));
        iv.rescan_btn.setToolTip(Some(&NSString::from_str(lang.pick(
            "重新扫描本机已安装软件 (⌘R)",
            "Rescan installed applications (⌘R)",
        ))));
        iv.add_custom_btn.setToolTip(Some(&NSString::from_str(lang.pick(
            "添加自定义文件类型或模板 (⌘N)",
            "Add custom file type or template (⌘N)",
        ))));
        iv.search_field.setPlaceholderString(Some(&NSString::from_str(
            lang.pick(
                "搜索类型、后缀或软件名… (⌘F)",
                "Search type, extension, or app… (⌘F)",
            ),
        )));
        if !RESCAN_IN_FLIGHT.load(Ordering::SeqCst) {
            iv.types_hint_lbl
                .setStringValue(&NSString::from_str(types_default_hint(lang)));
        }

        // Updates & About pane
        iv.updates_title_lbl
            .setStringValue(&NSString::from_str(lang.pick("关于与更新", "About & Updates")));
        iv.hero_desc_lbl.setStringValue(&NSString::from_str(lang.pick(
            "纯 Rust 原生 macOS 访达右键「新建文件」工具",
            "Lightweight native Rust Finder “New File” utility for macOS",
        )));
        let (_ver, build_num, bundle_path) = current_bundle_info();
        let arch = current_release_arch();
        let origin_label = install_origin_label(&bundle_path, lang);
        iv.hero_meta_lbl.setStringValue(&NSString::from_str(&format!(
            "Build {build_num}  ·  {arch}  ·  {origin_label}"
        )));
        iv.upd_title_lbl
            .setStringValue(&NSString::from_str(lang.pick("软件更新", "Software Updates")));
        iv.upd_sub_lbl.setStringValue(&NSString::from_str(lang.pick(
            "校验 Ed25519 签名清单并自动原子升级",
            "Ed25519-verified manifest with atomic replacement",
        )));
        iv.check_upd_btn
            .setTitle(&NSString::from_str(lang.pick("检查更新…", "Check Now…")));
        iv.auto_title_lbl.setStringValue(&NSString::from_str(lang.pick(
            "每天自动检查更新",
            "Check Automatically Daily",
        )));
        iv.auto_sub_lbl.setStringValue(&NSString::from_str(lang.pick(
            "默认关闭，开启后每天最多静默检查一次",
            "Off by default; checks silently at most once per day",
        )));
        iv.sys_title_lbl.setStringValue(&NSString::from_str(lang.pick(
            "访达扩展系统设置",
            "Finder Extension Settings",
        )));
        iv.sys_sub_lbl.setStringValue(&NSString::from_str(lang.pick(
            "在 macOS 系统设置中管理 Meno 扩展",
            "Manage Meno in macOS System Settings",
        )));
        iv.about_sys_btn
            .setTitle(&NSString::from_str(lang.pick("打开设置…", "Settings…")));
        iv.fb_title_lbl
            .setStringValue(&NSString::from_str(lang.pick("诊断与反馈", "Diagnostics & Feedback")));
        iv.feedback_sub_lbl
            .setStringValue(&NSString::from_str(feedback_default_sub(lang)));
        iv.copy_ver_btn
            .setTitle(&NSString::from_str(lang.pick("复制版本", "Copy Info")));
        iv.issue_btn
            .setTitle(&NSString::from_str(lang.pick("反馈问题…", "Feedback…")));

        self.update_naming_preview();
        self.apply_extension_status_snapshot(
            iv.last_ext_status.get(),
            iv.last_icloud_detected.get(),
        );
        self.rebuild_file_type_rows(false);
    }

    fn update_layout_cards(&self) {
        let is_submenu = self.ivars().config.borrow().menu_layout == MenuLayout::Submenu;
        self.ivars().preview_submenu.set_selected(is_submenu);
        self.ivars().preview_flat.set_selected(!is_submenu);
    }

    fn update_naming_preview(&self) {
        let lang = current_lang();
        let style = self.ivars().config.borrow().naming_style;
        let preview = match (lang, style) {
            (Lang::Zh, NamingStyle::MacOS) => "示例：未命名.docx、未命名 2.docx",
            (Lang::Zh, NamingStyle::Windows) => "示例：新建 Word 文档.docx、新建 Word 文档 (2).docx",
            (Lang::En, NamingStyle::MacOS) => "e.g. Untitled.docx, Untitled 2.docx",
            (Lang::En, NamingStyle::Windows) => {
                "e.g. New Word Document.docx, New Word Document (2).docx"
            }
        };
        self.ivars()
            .naming_example_lbl
            .setStringValue(&NSString::from_str(preview));
    }

    fn refresh_extension_status_async(&self, run_dedup: bool) {
        let seq = STATUS_PROBE_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
        std::thread::spawn(move || {
            if run_dedup {
                deduplicate_extension_registrations();
            }
            let status = check_extension_status();
            let icloud_detected = is_icloud_desktop_synced();
            DispatchQueue::main().exec_async(move || {
                if STATUS_PROBE_SEQ.load(Ordering::SeqCst) != seq
                    || EXT_REFRESH_IN_FLIGHT.load(Ordering::SeqCst)
                {
                    return;
                }
                ACTIVE_SETTINGS_CTRL.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow() {
                        ctrl.ivars().last_ext_status.set(status);
                        ctrl.ivars().last_icloud_detected.set(icloud_detected);
                        ctrl.apply_extension_status_snapshot(status, icloud_detected);
                    }
                });
            });
        });
    }

    fn apply_extension_status_snapshot(&self, status: ExtensionStatus, icloud_detected: bool) {
        let lang = current_lang();
        match status {
            ExtensionStatus::Enabled => {
                self.ivars().warning_banner.setHidden(true);
                self.ivars().icloud_banner.setHidden(!icloud_detected);
                let body_y = if icloud_detected {
                    HEADER_H + 54.0
                } else {
                    HEADER_H + 4.0
                };
                self.ivars().general_body.setFrame(CGRect::new(
                    CGPoint::new(0.0, body_y),
                    CGSize::new(DETAIL_W, WIN_H - body_y - 8.0),
                ));
                self.ivars()
                    .footer_dot
                    .set_style(CardStyle::StatusDot(DotTone::Green));
                self.ivars()
                    .sidebar_dot
                    .set_style(CardStyle::StatusDot(DotTone::Green));
                if !EXT_REFRESH_IN_FLIGHT.load(Ordering::SeqCst)
                    && self.ivars().sidebar_check_iv.isHidden()
                {
                    self.ivars()
                        .sidebar_status_lbl
                        .setStringValue(&NSString::from_str(
                            lang.pick("访达扩展已启用", "Extension Active"),
                        ));
                }
                self.ivars().footer_status_lbl.setStringValue(&NSString::from_str(
                    lang.pick(
                        "访达扩展已启用 · 关闭窗口即自动退出主程序",
                        "Finder extension active · App exits on close",
                    ),
                ));
            }
            ExtensionStatus::Disabled => {
                self.ivars().icloud_banner.setHidden(true);
                self.ivars()
                    .warning_title_lbl
                    .setStringValue(&NSString::from_str(lang.pick(
                        "访达扩展尚未启用，右键菜单暂不可用",
                        "Finder extension is disabled; right-click menu unavailable",
                    )));
                self.ivars().warning_banner.setHidden(false);
                self.ivars().general_body.setFrame(CGRect::new(
                    CGPoint::new(0.0, HEADER_H + 54.0),
                    CGSize::new(DETAIL_W, WIN_H - HEADER_H - 62.0),
                ));
                self.ivars()
                    .footer_dot
                    .set_style(CardStyle::StatusDot(DotTone::Amber));
                self.ivars()
                    .sidebar_dot
                    .set_style(CardStyle::StatusDot(DotTone::Amber));
                if !EXT_REFRESH_IN_FLIGHT.load(Ordering::SeqCst) {
                    self.ivars()
                        .sidebar_status_lbl
                        .setStringValue(&NSString::from_str(
                            lang.pick("扩展未启用 · 点击启用", "Disabled · Click to enable"),
                        ));
                }
                self.ivars().footer_status_lbl.setStringValue(&NSString::from_str(
                    lang.pick(
                        "点击上方「一键启用」或在系统设置中勾选 Meno 扩展",
                        "Click Enable above or turn on Meno in System Settings",
                    ),
                ));
            }
            ExtensionStatus::NotRegistered | ExtensionStatus::Unavailable => {
                let (warning, sidebar, footer) = if status == ExtensionStatus::Unavailable {
                    (
                        lang.pick(
                            "暂时无法读取访达扩展状态",
                            "Temporarily unable to read Finder extension status",
                        ),
                        lang.pick("状态未知 · 点击重试", "Unknown · Click to retry"),
                        lang.pick(
                            "请稍后刷新，或在系统设置中查看扩展状态",
                            "Refresh shortly or inspect extension in System Settings",
                        ),
                    )
                } else {
                    (
                        lang.pick(
                            "未检测到访达扩展注册，请先安装并启用",
                            "Finder extension not registered yet",
                        ),
                        lang.pick("扩展未注册 · 点击修复", "Not registered · Repair"),
                        lang.pick(
                            "请将 Meno.app 移至「应用程序」后点击一键启用",
                            "Move Meno.app to Applications, then click Enable",
                        ),
                    )
                };
                self.ivars().icloud_banner.setHidden(true);
                self.ivars()
                    .warning_title_lbl
                    .setStringValue(&NSString::from_str(warning));
                self.ivars().warning_banner.setHidden(false);
                self.ivars().general_body.setFrame(CGRect::new(
                    CGPoint::new(0.0, HEADER_H + 54.0),
                    CGSize::new(DETAIL_W, WIN_H - HEADER_H - 62.0),
                ));
                self.ivars()
                    .footer_dot
                    .set_style(CardStyle::StatusDot(DotTone::Red));
                self.ivars()
                    .sidebar_dot
                    .set_style(CardStyle::StatusDot(DotTone::Red));
                if !EXT_REFRESH_IN_FLIGHT.load(Ordering::SeqCst) {
                    self.ivars()
                        .sidebar_status_lbl
                        .setStringValue(&NSString::from_str(sidebar));
                }
                self.ivars().footer_status_lbl.setStringValue(&NSString::from_str(footer));
            }
        }
    }

    fn update_counts_and_previews(&self) {
        let lang = current_lang();
        let cfg = self.ivars().config.borrow();
        let enabled_items: Vec<(String, String)> = cfg
            .file_types
            .iter()
            .filter(|e| e.enabled)
            .map(|e| {
                (
                    localized_type_name(e, lang).into_owned(),
                    e.extension.clone(),
                )
            })
            .collect();
        let enabled = enabled_items.len();
        let total = cfg.file_types.len();
        let custom = cfg
            .file_types
            .iter()
            .filter(|e| e.source == EntrySource::Custom)
            .count();

        self.ivars()
            .sidebar_badge
            .setStringValue(&NSString::from_str(&format!("{enabled}")));

        let popup = &self.ivars().filter_popup;
        if let Some(item0) = popup.itemAtIndex(0) {
            item0.setTitle(&NSString::from_str(&format!(
                "{} ({total})",
                lang.pick("全部", "All")
            )));
        }
        if let Some(item1) = popup.itemAtIndex(1) {
            item1.setTitle(&NSString::from_str(&format!(
                "{} ({enabled})",
                lang.pick("已启用", "Enabled")
            )));
        }
        if let Some(item2) = popup.itemAtIndex(2) {
            item2.setTitle(&NSString::from_str(&format!(
                "{} ({custom})",
                lang.pick("自定义", "Custom")
            )));
        }
        popup.synchronizeTitleAndSelectedItem();

        self.ivars()
            .preview_submenu
            .update_sample_items(&enabled_items, lang);
        self.ivars()
            .preview_flat
            .update_sample_items(&enabled_items, lang);
    }

    fn rebuild_file_type_rows(&self, reset_scroll: bool) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let lang = current_lang();
        self.update_counts_and_previews();

        clear_active_hover_row();
        let prev_scroll = self.ivars().list_scroll.contentView().bounds().origin;
        let doc = &self.ivars().list_doc_view;
        let existing_subviews = doc.subviews();
        for sub in existing_subviews.iter() {
            sub.removeFromSuperview();
        }

        let cfg = self.ivars().config.borrow();
        let filter = self.ivars().type_filter.get();
        let query = self.ivars().search_query.borrow().clone();

        let visible_indices: Vec<usize> = cfg
            .file_types
            .iter()
            .enumerate()
            .filter(|(_, e)| match filter {
                TypeFilter::All => true,
                TypeFilter::Enabled => e.enabled,
                TypeFilter::Custom => e.source == EntrySource::Custom,
            })
            .filter(|(_, e)| {
                if query.is_empty() {
                    return true;
                }
                let loc_name = localized_type_name(e, lang);
                e.display_name.to_ascii_lowercase().contains(&query)
                    || loc_name.to_ascii_lowercase().contains(&query)
                    || e.extension.to_ascii_lowercase().contains(&query)
                    || e.app_name.as_deref().is_some_and(|a| {
                        a.to_ascii_lowercase().contains(&query)
                            || localized_app_name(a, lang).to_ascii_lowercase().contains(&query)
                    })
            })
            .map(|(i, _)| i)
            .collect();

        let row_h = 46.0;
        let doc_w = self.ivars().list_scroll.contentSize().width;
        let content_h = self.ivars().list_scroll.contentSize().height;
        let total_h = ((visible_indices.len() as f64) * row_h).max(content_h);
        doc.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(doc_w, total_h)));

        if visible_indices.is_empty() {
            let empty_lbl = make_label(
                if filter == TypeFilter::Custom {
                    lang.pick(
                        "暂无自定义类型，点击右上角「+」即可添加",
                        "No custom types yet — click “+” above to add one",
                    )
                } else {
                    lang.pick("未找到匹配的文件类型", "No matching file types")
                },
                12.5,
                false,
                true,
                mtm,
            );
            empty_lbl.setAlignment(NSTextAlignment::Center);
            empty_lbl.setFrame(CGRect::new(
                CGPoint::new(20.0, (content_h - 18.0) * 0.45),
                CGSize::new(doc_w - 40.0, 18.0),
            ));
            doc.addSubview(&empty_lbl);
            doc.scrollPoint(CGPoint::ZERO);
            return;
        }

        let target: &AnyObject = self;
        let reorder_enabled =
            query.is_empty() && matches!(filter, TypeFilter::All | TypeFilter::Enabled);
        let visible_count = visible_indices.len();

        for (visual_pos, &idx) in visible_indices.iter().enumerate() {
            let entry = &cfg.file_types[idx];
            let y = (visual_pos as f64) * row_h;

            let row = MenoHoverRowView::new(
                CGRect::new(CGPoint::new(0.0, y), CGSize::new(doc_w, row_h)),
                mtm,
            );

            if visual_pos + 1 < visible_count {
                row.addSubview(&make_inset_separator(row_h - 0.5, doc_w, mtm));
            }

            let icon = icon_for_extension(&entry.extension, 24.0);
            let icon_view = NSImageView::imageViewWithImage(&icon, mtm);
            icon_view.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            icon_view.setFrame(CGRect::new(
                CGPoint::new(14.0, 11.0),
                CGSize::new(24.0, 24.0),
            ));
            row.addSubview(&icon_view);

            let display = localized_type_name(entry, lang);
            let name_lbl = make_file_type_title_label(display.as_ref(), &entry.extension, mtm);
            row.addSubview(&name_lbl);

            let subtitle = format_entry_subtitle(entry, lang);
            let sub_lbl = make_label(&subtitle, 11.0, false, true, mtm);
            row.addSubview(&sub_lbl);

            let toggle = NSSwitch::initWithFrame(
                NSSwitch::alloc(mtm),
                CGRect::new(CGPoint::ZERO, CGSize::new(38.0, 22.0)),
            );
            toggle.setControlSize(NSControlSize::Small);
            toggle.sizeToFit();
            let sw_sz = toggle.frame().size;
            let toggle_x = doc_w - sw_sz.width - 16.0;
            toggle.setFrame(CGRect::new(
                CGPoint::new(toggle_x, (row_h - sw_sz.height) * 0.5),
                sw_sz,
            ));
            toggle.setState(if entry.enabled {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
            toggle.setTag(idx as isize);
            unsafe {
                toggle.setTarget(Some(target));
                toggle.setAction(Some(objc2::sel!(menoToggleTypeSwitch:)));
            }
            row.addSubview(&toggle);

            let mut action_w = 0.0;
            if reorder_enabled {
                action_w += 46.0;
            }
            if entry.source == EntrySource::Custom {
                action_w += 24.0;
            }

            let mut text_right_edge = toggle_x - 10.0;
            if action_w > 0.0 {
                let actions_x = toggle_x - 8.0 - action_w;
                text_right_edge = actions_x - 8.0;
                let action_box = MenoFlippedView::new(
                    CGRect::new(CGPoint::new(actions_x, 12.0), CGSize::new(action_w, 22.0)),
                    mtm,
                );

                let mut cursor = action_w;
                if reorder_enabled {
                    cursor -= 23.0;
                    let down_btn = make_symbol_icon_button(
                        "chevron.down",
                        lang.pick("下移顺序", "Move Down"),
                        CGRect::new(CGPoint::new(cursor, 0.0), CGSize::new(21.0, 22.0)),
                        idx as isize,
                        target,
                        objc2::sel!(menoMoveDown:),
                        mtm,
                    );
                    down_btn.setEnabled(visual_pos + 1 < visible_count);
                    action_box.addSubview(&down_btn);

                    cursor -= 23.0;
                    let up_btn = make_symbol_icon_button(
                        "chevron.up",
                        lang.pick("上移顺序", "Move Up"),
                        CGRect::new(CGPoint::new(cursor, 0.0), CGSize::new(21.0, 22.0)),
                        idx as isize,
                        target,
                        objc2::sel!(menoMoveUp:),
                        mtm,
                    );
                    up_btn.setEnabled(visual_pos > 0);
                    action_box.addSubview(&up_btn);
                }

                if entry.source == EntrySource::Custom {
                    cursor -= 24.0;
                    let del_btn = make_symbol_icon_button(
                        "trash",
                        lang.pick("删除自定义类型", "Delete Custom Type"),
                        CGRect::new(CGPoint::new(cursor, 0.0), CGSize::new(21.0, 22.0)),
                        idx as isize,
                        target,
                        objc2::sel!(menoDeleteCustom:),
                        mtm,
                    );
                    action_box.addSubview(&del_btn);
                }

                row.addSubview(&action_box);
                row.set_hover_reveal_view(action_box.into_super());
            }

            let text_max_w = (text_right_edge - 46.0).max(140.0);
            name_lbl.setFrame(CGRect::new(
                CGPoint::new(46.0, 6.0),
                CGSize::new(text_max_w, 17.0),
            ));
            sub_lbl.setFrame(CGRect::new(
                CGPoint::new(46.0, 24.5),
                CGSize::new(text_max_w, 15.0),
            ));

            doc.addSubview(&row);
        }

        if reset_scroll {
            doc.scrollPoint(CGPoint::ZERO);
        } else {
            let max_y = (total_h - content_h).max(0.0);
            doc.scrollPoint(CGPoint::new(0.0, prev_scroll.y.clamp(0.0, max_y)));
        }
    }
}

const fn lang_pref_index(pref: LanguagePref) -> usize {
    match pref {
        LanguagePref::Auto => 0,
        LanguagePref::Zh => 1,
        LanguagePref::En => 2,
    }
}

fn format_entry_subtitle(entry: &FileTypeEntry, lang: Lang) -> String {
    let mut parts: Vec<std::borrow::Cow<'_, str>> = Vec::with_capacity(2);
    match entry.source {
        EntrySource::Custom => {
            parts.push(std::borrow::Cow::Borrowed(
                lang.pick("自定义类型", "Custom Type"),
            ));
        }
        EntrySource::Builtin | EntrySource::Discovered => {
            if let Some(ref app) = entry.app_name {
                let nice = friendly_app_name(app, entry.app_bundle_id.as_deref());
                parts.push(std::borrow::Cow::Owned(
                    localized_app_name(&nice, lang).into_owned(),
                ));
            }
        }
    }
    if entry.template_kind == TemplateKind::CustomFile {
        parts.push(std::borrow::Cow::Borrowed(
            lang.pick("自定义模板", "Custom Template"),
        ));
    } else if entry.template_kind.has_structured_template() {
        parts.push(std::borrow::Cow::Borrowed(
            lang.pick("内置合法模板", "Built-in Valid Template"),
        ));
    } else {
        parts.push(std::borrow::Cow::Borrowed(
            lang.pick("空白文本", "Blank Text"),
        ));
    }
    parts.join("  ·  ")
}

fn install_origin_label(bundle_path: &std::path::Path, lang: Lang) -> &'static str {
    match detect_install_origin(bundle_path) {
        InstallOrigin::Homebrew => "Homebrew Cask",
        InstallOrigin::StandaloneWritable => lang.pick("独立安装包", "Standalone App"),
        InstallOrigin::ReadOnly => lang.pick("只读目录", "Read-only Volume"),
        InstallOrigin::Development => lang.pick("开发构建", "Dev Build"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_settings_leaves_invalid_config_intact_and_accepts_repair() {
        let dir = std::env::temp_dir().join(format!("meno-settings-load-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("config.json");
        let broken = br#"{"file_types": ["#;
        fs::write(&path, broken).unwrap();
        assert!(load_settings_config(&path).is_err());
        assert_eq!(fs::read(&path).unwrap(), broken);

        let repaired =
            br#"{"naming_style":"windows","file_types":[{"id":"txt","extension":"txt"}]}"#;
        fs::write(&path, repaired).unwrap();
        let config = load_settings_config(&path).unwrap();
        assert_eq!(config.naming_style, NamingStyle::Windows);
        assert_eq!(config.file_types[0].id, "txt");
        assert_eq!(fs::read(&path).unwrap(), repaired);
        fs::remove_file(&path).unwrap();
        fs::remove_dir(&dir).unwrap();
    }
}
