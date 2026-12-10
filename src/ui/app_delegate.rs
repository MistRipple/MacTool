use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{
    DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate, NSControlStateValueOff,
    NSControlStateValueOn, NSMenu, NSMenuItem, NSOpenPanel,
};
use objc2_foundation::{NSArray, NSNotification, NSObject, NSObjectProtocol, NSString, NSURL};

use zipo::core::archive::suggest_output_archive_path;
use zipo::core::config::load_config;
use zipo::core::formats::ArchiveFormat;
use zipo::core::handoff::{HandoffActionKind, consume_pending_action, parse_zipo_handoff_url};
use zipo::core::i18n::{Lang, current_lang, detect_system_lang, set_current_lang};
use zipo::core::model::{CompressOptions, CompressionLevel, EncryptionMode, ExtractMode};

use crate::ui::archive_window::{ZipoWindowController, pick_destination_folder};
use crate::ui::settings_window::{SettingsTab, ZipoSettingsController};
use crate::ui::sheets::{CompressDialog, run_compress_with_progress, run_extract_with_progress};
use crate::ui::updater_ui::{
    current_bundle_info, load_auto_check_pref, maybe_schedule_daily_auto_check,
    save_auto_check_pref, start_update_check,
};
use crate::ui::widgets::{apply_app_appearance, show_alert};
use crate::ui::{cleanup_preview_cache, has_active_tasks, open_system_extensions_settings};

thread_local! {
    static ACTIVE_DELEGATE: RefCell<Option<Retained<ZipoAppDelegate>>> =
        const { RefCell::new(None) };
    static OPEN_WINDOWS: RefCell<Vec<Retained<ZipoWindowController>>> =
        const { RefCell::new(Vec::new()) };
    static SETTINGS_CTRL: RefCell<Option<Retained<ZipoSettingsController>>> =
        const { RefCell::new(None) };
    static AUTO_UPDATE_MENU_ITEM: RefCell<Option<Retained<NSMenuItem>>> =
        const { RefCell::new(None) };
}

pub fn with_window_by_addr(addr: usize, f: impl FnOnce(&ZipoWindowController)) {
    OPEN_WINDOWS.with(|list| {
        if let Some(w) = list.borrow().iter().find(|w| w.window_addr() == addr) {
            f(w);
        }
    });
}

pub fn reload_window_archive_with_password(addr: usize, path: PathBuf, password: String) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    with_window_by_addr(addr, |w| {
        w.load_archive(path, Some(password), mtm);
    });
}

pub fn notify_window_closed(addr: usize) {
    OPEN_WINDOWS.with(|list| {
        list.borrow_mut().retain(|w| w.window_addr() != addr);
    });
}

pub fn with_settings_ctrl(f: impl FnOnce(&ZipoSettingsController)) {
    SETTINGS_CTRL.with(|cell| {
        if let Some(ref ctrl) = *cell.borrow() {
            f(ctrl);
        }
    });
}

pub fn open_settings_window(mtm: MainThreadMarker) {
    SETTINGS_CTRL.with(|cell| {
        let mut guard = cell.borrow_mut();
        if let Some(ref ctrl) = *guard {
            ctrl.show();
        } else {
            let ctrl = ZipoSettingsController::new(mtm);
            ctrl.show();
            *guard = Some(ctrl);
        }
    });
}

pub fn refresh_all_windows_for_language(mtm: MainThreadMarker) {
    ACTIVE_DELEGATE.with(|cell| {
        if let Some(ref d) = *cell.borrow() {
            d.setup_main_menu(mtm);
        }
    });
    OPEN_WINDOWS.with(|list| {
        for w in list.borrow().iter() {
            w.refresh_for_language(mtm);
        }
    });
    SETTINGS_CTRL.with(|cell| {
        if let Some(ref ctrl) = *cell.borrow() {
            ctrl.refresh_for_language(mtm);
        }
    });
}

pub fn sync_menu_auto_update_checkmark(enabled: bool) {
    AUTO_UPDATE_MENU_ITEM.with(|cell| {
        if let Some(ref item) = *cell.borrow() {
            item.setState(if enabled {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
        }
    });
}

pub fn open_archive_in_window(path: PathBuf, mtm: MainThreadMarker) {
    let canonical = std::fs::canonicalize(&path).unwrap_or(path);
    let existing = OPEN_WINDOWS.with(|list| {
        list.borrow()
            .iter()
            .find(|w| w.archive_path().as_deref() == Some(canonical.as_path()))
            .cloned()
    });
    if let Some(win) = existing {
        win.show();
        return;
    }

    let empty_welcome = OPEN_WINDOWS.with(|list| {
        list.borrow()
            .iter()
            .find(|w| w.is_welcome_empty())
            .cloned()
    });
    if let Some(win) = empty_welcome {
        win.load_archive(canonical, None, mtm);
        win.show();
        return;
    }

    let existing_count = OPEN_WINDOWS.with(|list| list.borrow().len());
    let win = ZipoWindowController::new_for_archive(canonical, mtm);
    win.cascade_by(existing_count);
    OPEN_WINDOWS.with(|list| list.borrow_mut().push(win));
}

pub fn handle_dropped_paths(paths: Vec<PathBuf>, mtm: MainThreadMarker) {
    if paths.is_empty() {
        return;
    }
    let all_archives = paths.iter().all(|p| p.is_file() && ArchiveFormat::is_supported_archive(p));
    if all_archives {
        for p in paths {
            open_archive_in_window(p, mtm);
        }
    } else {
        CompressDialog::show(paths, mtm);
    }
}

pub fn open_archive_panel(mtm: MainThreadMarker) {
    let lang = current_lang();
    let panel = NSOpenPanel::openPanel(mtm);
    panel.setCanChooseFiles(true);
    panel.setCanChooseDirectories(false);
    panel.setAllowsMultipleSelection(true);
    panel.setPrompt(Some(&NSString::from_str(lang.pick("打开", "Open"))));
    if panel.runModal() == objc2_app_kit::NSModalResponseOK {
        let urls = panel.URLs();
        for url in urls.iter() {
            if let Some(path) = url.path() {
                let pb = PathBuf::from(path.to_string());
                if ArchiveFormat::is_supported_archive(&pb) {
                    open_archive_in_window(pb, mtm);
                } else {
                    show_alert(
                        None,
                        lang.pick("不支持的归档格式", "Unsupported Archive"),
                        &pb.to_string_lossy(),
                        true,
                        mtm,
                    );
                }
            }
        }
    }
}

pub fn open_new_compress_panel(mtm: MainThreadMarker) {
    let lang = current_lang();
    let panel = NSOpenPanel::openPanel(mtm);
    panel.setCanChooseFiles(true);
    panel.setCanChooseDirectories(true);
    panel.setAllowsMultipleSelection(true);
    panel.setPrompt(Some(&NSString::from_str(
        lang.pick("选择待压缩项目", "Select Items to Compress"),
    )));
    if panel.runModal() == objc2_app_kit::NSModalResponseOK {
        let urls = panel.URLs();
        let mut paths = Vec::new();
        for url in urls.iter() {
            if let Some(path) = url.path() {
                paths.push(PathBuf::from(path.to_string()));
            }
        }
        if !paths.is_empty() {
            CompressDialog::show(paths, mtm);
        }
    }
}

fn execute_handoff_action(id: &str, mtm: MainThreadMarker) {
    let lang = current_lang();
    let action = match consume_pending_action(id) {
        Ok(a) => a,
        Err(err) => {
            show_alert(
                None,
                lang.pick("无法执行访达操作", "Finder Action Failed"),
                &err,
                true,
                mtm,
            );
            return;
        }
    };
    if action.paths.is_empty() {
        return;
    }

    match action.kind {
        HandoffActionKind::Preview => {
            for p in action.paths {
                open_archive_in_window(p, mtm);
            }
        }
        HandoffActionKind::SmartExtract => {
            for p in action.paths {
                let dest = action
                    .target_dir
                    .clone()
                    .or_else(|| p.parent().map(Path::to_path_buf))
                    .unwrap_or_else(|| PathBuf::from("."));
                run_extract_with_progress(p, dest, ExtractMode::Smart, None, None, mtm);
            }
        }
        HandoffActionKind::ExtractHere => {
            for p in action.paths {
                let dest = action
                    .target_dir
                    .clone()
                    .or_else(|| p.parent().map(Path::to_path_buf))
                    .unwrap_or_else(|| PathBuf::from("."));
                run_extract_with_progress(p, dest, ExtractMode::Direct, None, None, mtm);
            }
        }
        HandoffActionKind::ExtractTo => {
            if let Some(dest) = pick_destination_folder(mtm) {
                for p in action.paths {
                    run_extract_with_progress(
                        p,
                        dest.clone(),
                        ExtractMode::Smart,
                        None,
                        None,
                        mtm,
                    );
                }
            }
        }
        HandoffActionKind::QuickCompressZip => {
            let cfg = load_config().ok().flatten().unwrap_or_default();
            let output_path = suggest_output_archive_path(&action.paths, ArchiveFormat::Zip);
            let opts = CompressOptions {
                sources: action.paths,
                output_path,
                format: ArchiveFormat::Zip,
                level: CompressionLevel::Normal,
                encryption: EncryptionMode::None,
                password: None,
                encrypt_headers: false,
                exclude_macos_metadata: cfg.exclude_macos_metadata,
            };
            run_compress_with_progress(opts, mtm);
        }
        HandoffActionKind::CompressWithOptions => {
            CompressDialog::show(action.paths, mtm);
        }
    }
}

pub struct AppDelegateIvars {
    handled_launch_urls: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = AppDelegateIvars]
    pub struct ZipoAppDelegate;

    unsafe impl NSObjectProtocol for ZipoAppDelegate {}

    unsafe impl NSApplicationDelegate for ZipoAppDelegate {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn did_finish_launching(&self, _notification: &NSNotification) {
            let mtm = MainThreadMarker::new().expect("applicationDidFinishLaunching on main thread");
            let app = NSApplication::sharedApplication(mtm);
            app.setActivationPolicy(NSApplicationActivationPolicy::Regular);

            let sys_lang = detect_system_lang();
            if let Ok(Some(cfg)) = load_config() {
                set_current_lang(cfg.language.resolve(sys_lang));
                apply_app_appearance(cfg.theme, mtm);
            } else {
                set_current_lang(sys_lang);
            }

            self.setup_main_menu(mtm);

            // Handle CLI file arguments if launched from terminal
            let cli_paths: Vec<PathBuf> = std::env::args()
                .skip(1)
                .filter(|a| !a.starts_with('-'))
                .map(PathBuf::from)
                .filter(|p| p.exists())
                .collect();
            if !cli_paths.is_empty() {
                self.ivars().handled_launch_urls.set(true);
                handle_dropped_paths(cli_paths, mtm);
            } else if !self.ivars().handled_launch_urls.get() {
                let win = ZipoWindowController::new_welcome(mtm);
                OPEN_WINDOWS.with(|list| list.borrow_mut().push(win));
            }

            #[allow(deprecated)]
            app.activateIgnoringOtherApps(true);

            maybe_schedule_daily_auto_check();
        }

        #[unsafe(method(application:openURLs:))]
        fn open_urls(&self, _app: &NSApplication, urls: &NSArray<NSURL>) {
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            self.ivars().handled_launch_urls.set(true);

            let mut file_paths = Vec::new();
            for url in urls.iter() {
                let abs = url.absoluteString().map(|s| s.to_string()).unwrap_or_default();
                if abs.starts_with("zipo://settings") {
                    open_settings_window(mtm);
                    if abs.contains("tab=finder") {
                        with_settings_ctrl(|c| c.switch_tab(SettingsTab::Finder, mtm));
                    } else if abs.contains("tab=updates") {
                        with_settings_ctrl(|c| c.switch_tab(SettingsTab::Updates, mtm));
                    } else {
                        with_settings_ctrl(|c| c.switch_tab(SettingsTab::General, mtm));
                    }
                    #[allow(deprecated)]
                    NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
                } else if let Some(handoff_id) = parse_zipo_handoff_url(&abs) {
                    execute_handoff_action(&handoff_id, mtm);
                } else if url.isFileURL()
                    && let Some(path) = url.path()
                {
                    let pb = PathBuf::from(path.to_string());
                    if pb.exists() {
                        file_paths.push(pb);
                    }
                }
            }
            if !file_paths.is_empty() {
                handle_dropped_paths(file_paths, mtm);
            }
            #[allow(deprecated)]
            NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
        }

        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn should_handle_reopen(&self, _sender: &NSApplication, has_visible_windows: bool) -> bool {
            if !has_visible_windows && let Some(mtm) = MainThreadMarker::new() {
                let existing_welcome = OPEN_WINDOWS.with(|list| {
                    list.borrow()
                        .iter()
                        .find(|w| w.is_welcome_empty())
                        .cloned()
                });
                if let Some(w) = existing_welcome {
                    w.show();
                } else {
                    let win = ZipoWindowController::new_welcome(mtm);
                    OPEN_WINDOWS.with(|list| list.borrow_mut().push(win));
                }
            }
            true
        }

        #[unsafe(method(applicationShouldTerminateAfterLastWindowClosed:))]
        fn should_terminate_after_last_window_closed(&self, _sender: &NSApplication) -> bool {
            !has_active_tasks()
        }

        #[unsafe(method(applicationWillTerminate:))]
        fn will_terminate(&self, _notification: &NSNotification) {
            cleanup_preview_cache();
        }
    }

    impl ZipoAppDelegate {
        #[unsafe(method(zipoMenuAbout:))]
        fn act_about(&self, _sender: Option<&AnyObject>) {
            if let Some(mtm) = MainThreadMarker::new() {
                open_settings_window(mtm);
                with_settings_ctrl(|c| c.switch_tab(SettingsTab::Updates, mtm));
            }
        }

        #[unsafe(method(zipoMenuSettings:))]
        fn act_settings(&self, _sender: Option<&AnyObject>) {
            if let Some(mtm) = MainThreadMarker::new() {
                open_settings_window(mtm);
            }
        }

        #[unsafe(method(zipoMenuFinderExt:))]
        fn act_finder_ext(&self, _sender: Option<&AnyObject>) {
            open_system_extensions_settings();
        }

        #[unsafe(method(zipoMenuCheckUpdates:))]
        fn act_check_updates(&self, _sender: Option<&AnyObject>) {
            start_update_check(true, None);
        }

        #[unsafe(method(zipoMenuToggleAutoUpdate:))]
        fn act_toggle_auto_update(&self, _sender: Option<&AnyObject>) {
            let next = !load_auto_check_pref();
            save_auto_check_pref(next);
            sync_menu_auto_update_checkmark(next);
        }

        #[unsafe(method(zipoMenuOpenArchive:))]
        fn act_open_archive(&self, _sender: Option<&AnyObject>) {
            if let Some(mtm) = MainThreadMarker::new() {
                open_archive_panel(mtm);
            }
        }

        #[unsafe(method(zipoMenuNewCompress:))]
        fn act_new_compress(&self, _sender: Option<&AnyObject>) {
            if let Some(mtm) = MainThreadMarker::new() {
                open_new_compress_panel(mtm);
            }
        }
    }
);

impl ZipoAppDelegate {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(AppDelegateIvars {
            handled_launch_urls: Cell::new(false),
        });
        let delegate: Retained<Self> = unsafe { msg_send![super(this), init] };
        ACTIVE_DELEGATE.with(|cell| {
            *cell.borrow_mut() = Some(delegate.clone());
        });
        delegate
    }

    pub fn setup_main_menu(&self, mtm: MainThreadMarker) {
        let app = NSApplication::sharedApplication(mtm);
        let main_menu = NSMenu::new(mtm);
        let target: &AnyObject = self;
        let (ver, _, _) = current_bundle_info();
        let lang = current_lang();

        // 1. Zipo App Menu
        let app_menu_item = NSMenuItem::new(mtm);
        main_menu.addItem(&app_menu_item);
        let app_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Zipo"));
        unsafe {
            let about_title = match lang {
                Lang::Zh => format!("关于 Zipo (v{ver})"),
                Lang::En => format!("About Zipo (v{ver})"),
            };
            let about = NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(&about_title),
                Some(objc2::sel!(zipoMenuAbout:)),
                &NSString::from_str(""),
            );
            about.setTarget(Some(target));
            app_menu.addItem(&about);
            app_menu.addItem(&NSMenuItem::separatorItem(mtm));

            let settings = NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(lang.pick("偏好设置…", "Settings…")),
                Some(objc2::sel!(zipoMenuSettings:)),
                &NSString::from_str(","),
            );
            settings.setTarget(Some(target));
            app_menu.addItem(&settings);

            let check_upd = NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(lang.pick("检查更新…", "Check for Updates…")),
                Some(objc2::sel!(zipoMenuCheckUpdates:)),
                &NSString::from_str(""),
            );
            check_upd.setTarget(Some(target));
            app_menu.addItem(&check_upd);

            let auto_upd = NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(lang.pick("自动检查更新（每天）", "Check Automatically (Daily)")),
                Some(objc2::sel!(zipoMenuToggleAutoUpdate:)),
                &NSString::from_str(""),
            );
            auto_upd.setTarget(Some(target));
            auto_upd.setState(if load_auto_check_pref() {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
            app_menu.addItem(&auto_upd);
            AUTO_UPDATE_MENU_ITEM.with(|c| *c.borrow_mut() = Some(auto_upd));

            let ext_item = NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(lang.pick("打开系统访达扩展设置…", "Finder Extension Settings…")),
                Some(objc2::sel!(zipoMenuFinderExt:)),
                &NSString::from_str(""),
            );
            ext_item.setTarget(Some(target));
            app_menu.addItem(&ext_item);

            app_menu.addItem(&NSMenuItem::separatorItem(mtm));

            let quit = NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(lang.pick("退出 Zipo", "Quit Zipo")),
                Some(objc2::sel!(terminate:)),
                &NSString::from_str("q"),
            );
            app_menu.addItem(&quit);
        }
        app_menu_item.setSubmenu(Some(&app_menu));

        // 2. File Menu
        let file_menu_item = NSMenuItem::new(mtm);
        main_menu.addItem(&file_menu_item);
        let file_menu = NSMenu::initWithTitle(
            NSMenu::alloc(mtm),
            &NSString::from_str(lang.pick("文件", "File")),
        );
        unsafe {
            let open_item = NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(lang.pick("打开压缩包…", "Open Archive…")),
                Some(objc2::sel!(zipoMenuOpenArchive:)),
                &NSString::from_str("o"),
            );
            open_item.setTarget(Some(target));
            file_menu.addItem(&open_item);

            let new_item = NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(lang.pick("新建加密压缩…", "New Archive…")),
                Some(objc2::sel!(zipoMenuNewCompress:)),
                &NSString::from_str("n"),
            );
            new_item.setTarget(Some(target));
            file_menu.addItem(&new_item);

            file_menu.addItem(&NSMenuItem::separatorItem(mtm));

            let close_win = NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(lang.pick("关闭窗口", "Close Window")),
                Some(objc2::sel!(performClose:)),
                &NSString::from_str("w"),
            );
            file_menu.addItem(&close_win);
        }
        file_menu_item.setSubmenu(Some(&file_menu));

        // 3. Standard Edit Menu (⌘Z / ⌘X / ⌘C / ⌘V / ⌘A)
        let edit_menu_item = NSMenuItem::new(mtm);
        main_menu.addItem(&edit_menu_item);
        let edit_menu = NSMenu::initWithTitle(
            NSMenu::alloc(mtm),
            &NSString::from_str(lang.pick("编辑", "Edit")),
        );
        unsafe {
            for (title, sel, key) in [
                (lang.pick("撤销", "Undo"), objc2::sel!(undo:), "z"),
                (lang.pick("剪切", "Cut"), objc2::sel!(cut:), "x"),
                (lang.pick("复制", "Copy"), objc2::sel!(copy:), "c"),
                (lang.pick("粘贴", "Paste"), objc2::sel!(paste:), "v"),
                (lang.pick("全选", "Select All"), objc2::sel!(selectAll:), "a"),
            ] {
                let item = NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &NSString::from_str(title),
                    Some(sel),
                    &NSString::from_str(key),
                );
                edit_menu.addItem(&item);
            }
        }
        edit_menu_item.setSubmenu(Some(&edit_menu));

        app.setMainMenu(Some(&main_menu));
    }
}
