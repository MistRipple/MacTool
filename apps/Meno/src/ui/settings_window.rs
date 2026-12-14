use objc2::Message;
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
    MenoHoverRowView, apply_app_appearance, clear_active_hover_row, make_inset_separator,
    make_label, make_push_button, make_sidebar_icon_badge, make_symbol_icon_button,
    make_transparent_hit_button, set_file_type_title, sf_symbol, show_alert,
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
    file_rows: RefCell<rows::FileRows>,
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
        #[unsafe(method(menoFileListScrolled:))]
        fn file_list_scrolled(&self,_:&objc2_foundation::NSNotification){ self.mount_file_rows(); }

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
            let (ver, build, bundle_path) = current_bundle_info(env!("CARGO_PKG_VERSION"));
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

mod catalog;
mod integration;
mod layout;
mod rows;

impl MenoSettingsController {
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
        self.ivars()
            .pane_general
            .setHidden(tab != ActiveTab::General);
        self.ivars()
            .pane_types
            .setHidden(tab != ActiveTab::FileTypes);
        self.ivars()
            .pane_updates
            .setHidden(tab != ActiveTab::Updates);

        let accent = NSColor::controlAccentColor();
        let primary = NSColor::labelColor();
        let semi_font =
            NSFont::systemFontOfSize_weight(13.0, unsafe { objc2_app_kit::NSFontWeightSemibold });
        let reg_font =
            NSFont::systemFontOfSize_weight(13.0, unsafe { objc2_app_kit::NSFontWeightRegular });

        for i in 0..3 {
            let selected = i == idx;
            self.ivars().nav_bgs[i].set_style(CardStyle::NavRow { selected });
            self.ivars().nav_labels[i].setFont(Some(if selected { &semi_font } else { &reg_font }));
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
            ivars
                .lang_seg
                .set_selected(lang_pref_index(saved_lang_pref));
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
            lang.pick(
                "菜单布局、命名、外观与语言 (⌘1)",
                "Layout, naming, appearance & language (⌘1)",
            ),
            lang.pick(
                "管理支持的新建文件类型 (⌘2)",
                "Manage enabled file types & templates (⌘2)",
            ),
            lang.pick(
                "版本信息与软件更新 (⌘3)",
                "Version info & software updates (⌘3)",
            ),
        ];
        for i in 0..3 {
            iv.nav_labels[i].setStringValue(&NSString::from_str(nav_titles[i]));
            iv.nav_buttons[i].setToolTip(Some(&NSString::from_str(nav_tips[i])));
        }
        iv.sidebar_status_hit
            .setToolTip(Some(&NSString::from_str(lang.pick(
                "点击刷新或一键启用访达扩展",
                "Click to refresh or enable Finder extension",
            ))));

        // General pane
        iv.gen_title_lbl
            .setStringValue(&NSString::from_str(lang.pick("通用", "General")));
        iv.enable_ext_btn
            .setTitle(&NSString::from_str(lang.pick("一键启用", "Enable")));
        iv.icloud_banner_lbl
            .setStringValue(&NSString::from_str(lang.pick(
                "检测到 iCloud 桌面同步，桌面右键受 macOS 系统限制",
                "iCloud Desktop sync detected — Desktop right-click is restricted",
            )));
        iv.icloud_help_btn
            .setTitle(&NSString::from_str(lang.pick("查看说明", "Details")));
        iv.sec1_lbl.setStringValue(&NSString::from_str(
            lang.pick("右键菜单展示方式", "Context Menu Layout"),
        ));
        iv.preview_submenu.apply_language(lang);
        iv.preview_flat.apply_language(lang);
        iv.sec2_lbl
            .setStringValue(&NSString::from_str(lang.pick("偏好设置", "Preferences")));
        iv.naming_title_lbl.setStringValue(&NSString::from_str(
            lang.pick("默认新建命名", "Default Naming"),
        ));
        if let Some(item0) = iv.naming_popup.itemAtIndex(0) {
            item0.setTitle(&NSString::from_str(
                lang.pick("macOS 风格（未命名）", "macOS (Untitled)"),
            ));
        }
        if let Some(item1) = iv.naming_popup.itemAtIndex(1) {
            item1.setTitle(&NSString::from_str(
                lang.pick("Windows 风格（新建…）", "Windows (New…)"),
            ));
        }
        iv.naming_popup.synchronizeTitleAndSelectedItem();
        iv.scope_title_lbl.setStringValue(&NSString::from_str(
            lang.pick("右键生效范围", "Active Scope"),
        ));
        iv.scope_sub_lbl
            .setStringValue(&NSString::from_str(lang.pick(
                "控制访达右键生效目录",
                "Folders where Finder right-click is active",
            )));
        if let Some(item0) = iv.scope_popup.itemAtIndex(0) {
            item0.setTitle(&NSString::from_str(
                lang.pick("全部本地与外接磁盘", "All Local & External"),
            ));
        }
        if let Some(item1) = iv.scope_popup.itemAtIndex(1) {
            item1.setTitle(&NSString::from_str(
                lang.pick("仅用户主目录 (~)", "Home Folder Only (~)"),
            ));
        }
        iv.scope_popup.synchronizeTitleAndSelectedItem();
        iv.theme_title_lbl
            .setStringValue(&NSString::from_str(lang.pick("外观模式", "Appearance")));
        iv.theme_sub_lbl
            .setStringValue(&NSString::from_str(lang.pick(
                "即时切换浅色、深色或跟随系统",
                "Switch light, dark, or match macOS",
            )));
        iv.theme_seg.set_titles([
            lang.pick("自动", "Auto"),
            lang.pick("浅色", "Light"),
            lang.pick("深色", "Dark"),
        ]);
        iv.lang_title_lbl
            .setStringValue(&NSString::from_str(lang.pick("界面与菜单语言", "Language")));
        iv.lang_sub_lbl
            .setStringValue(&NSString::from_str(lang.pick(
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
        iv.add_custom_btn
            .setToolTip(Some(&NSString::from_str(lang.pick(
                "添加自定义文件类型或模板 (⌘N)",
                "Add custom file type or template (⌘N)",
            ))));
        iv.search_field
            .setPlaceholderString(Some(&NSString::from_str(lang.pick(
                "搜索类型、后缀或软件名… (⌘F)",
                "Search type, extension, or app… (⌘F)",
            ))));
        if !RESCAN_IN_FLIGHT.load(Ordering::SeqCst) {
            iv.types_hint_lbl
                .setStringValue(&NSString::from_str(types_default_hint(lang)));
        }

        // Updates & About pane
        iv.updates_title_lbl.setStringValue(&NSString::from_str(
            lang.pick("关于与更新", "About & Updates"),
        ));
        iv.hero_desc_lbl
            .setStringValue(&NSString::from_str(lang.pick(
                "纯 Rust 原生 macOS 访达右键「新建文件」工具",
                "Lightweight native Rust Finder “New File” utility for macOS",
            )));
        let (_ver, build_num, bundle_path) = current_bundle_info(env!("CARGO_PKG_VERSION"));
        let arch = current_release_arch();
        let origin_label = install_origin_label(&bundle_path, lang);
        iv.hero_meta_lbl
            .setStringValue(&NSString::from_str(&format!(
                "Build {build_num}  ·  {arch}  ·  {origin_label}"
            )));
        iv.upd_title_lbl.setStringValue(&NSString::from_str(
            lang.pick("软件更新", "Software Updates"),
        ));
        iv.upd_sub_lbl.setStringValue(&NSString::from_str(lang.pick(
            "校验 Ed25519 签名清单并自动原子升级",
            "Ed25519-verified manifest with atomic replacement",
        )));
        iv.check_upd_btn
            .setTitle(&NSString::from_str(lang.pick("检查更新…", "Check Now…")));
        iv.auto_title_lbl.setStringValue(&NSString::from_str(
            lang.pick("每天自动检查更新", "Check Automatically Daily"),
        ));
        iv.auto_sub_lbl
            .setStringValue(&NSString::from_str(lang.pick(
                "默认关闭，开启后每天最多静默检查一次",
                "Off by default; checks silently at most once per day",
            )));
        iv.sys_title_lbl.setStringValue(&NSString::from_str(
            lang.pick("访达扩展系统设置", "Finder Extension Settings"),
        ));
        iv.sys_sub_lbl.setStringValue(&NSString::from_str(lang.pick(
            "在 macOS 系统设置中管理 Meno 扩展",
            "Manage Meno in macOS System Settings",
        )));
        iv.about_sys_btn
            .setTitle(&NSString::from_str(lang.pick("打开设置…", "Settings…")));
        iv.fb_title_lbl.setStringValue(&NSString::from_str(
            lang.pick("诊断与反馈", "Diagnostics & Feedback"),
        ));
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
            (Lang::Zh, NamingStyle::Windows) => {
                "示例：新建 Word 文档.docx、新建 Word 文档 (2).docx"
            }
            (Lang::En, NamingStyle::MacOS) => "e.g. Untitled.docx, Untitled 2.docx",
            (Lang::En, NamingStyle::Windows) => {
                "e.g. New Word Document.docx, New Word Document (2).docx"
            }
        };
        self.ivars()
            .naming_example_lbl
            .setStringValue(&NSString::from_str(preview));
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
