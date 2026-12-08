use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{DeclaredClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate, NSBackingStoreType,
    NSControlStateValueOff, NSControlStateValueOn, NSEventModifierFlags, NSMenu, NSMenuItem,
    NSScreen, NSWindow, NSWindowCollectionBehavior, NSWindowDelegate, NSWindowStyleMask,
    NSWindowTitleVisibility,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSNotification, NSObject, NSObjectProtocol, NSString, NSURL};

use crate::core::gallery::GalleryBatch;
use crate::core::i18n::{LangPref, current_lang};
use crate::core::prefs::ThemeMode;
use crate::decode::cache::ImageLoader;
use crate::ui::canvas_view::{VeloCanvasView, canvas_ns_bg};
use crate::ui::nsurl_to_path;
use crate::ui::prefs_store::{
    apply_app_appearance, init_language_from_defaults, is_dark_appearance, load_auto_check_pref,
    load_open_in_new_window_pref, load_theme_mode, save_auto_check_pref, save_lang_pref,
    save_open_in_new_window_pref, save_theme_mode,
};
use crate::ui::updater;

#[derive(Clone)]
struct WindowEntry {
    window: Retained<NSWindow>,
    canvas: Retained<VeloCanvasView>,
}

pub struct AppDelegateIvars {
    loader: Arc<ImageLoader>,
    windows: RefCell<Vec<WindowEntry>>,
    pending_paths: RefCell<Vec<PathBuf>>,
    launched: Cell<bool>,
    open_in_new_window: Cell<bool>,
    auto_check_updates: Cell<bool>,
    lang_pref: Cell<LangPref>,
    theme_mode: Cell<ThemeMode>,
    cascade_counter: Cell<usize>,
    new_window_pref_item: RefCell<Option<Retained<NSMenuItem>>>,
    auto_update_pref_item: RefCell<Option<Retained<NSMenuItem>>>,
    theme_items: RefCell<Vec<(ThemeMode, Retained<NSMenuItem>)>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = AppDelegateIvars]
    pub struct VeloAppDelegate;

    unsafe impl NSObjectProtocol for VeloAppDelegate {}

    unsafe impl NSWindowDelegate for VeloAppDelegate {
        #[unsafe(method(windowWillClose:))]
        fn window_will_close(&self, notification: &NSNotification) {
            let Some(obj) = notification.object() else {
                return;
            };
            let closed_ptr: *const AnyObject = Retained::as_ptr(&obj);
            let mut removed = Vec::new();
            {
                let mut windows = self.ivars().windows.borrow_mut();
                let mut idx = 0;
                while idx < windows.len() {
                    let win_ptr: *const AnyObject = Retained::as_ptr(&windows[idx].window).cast();
                    if win_ptr == closed_ptr {
                        removed.push(windows.remove(idx));
                    } else {
                        idx += 1;
                    }
                }
            }
            for entry in removed {
                entry.canvas.cleanup_for_close();
                entry.window.setDelegate(None);
                entry.window.setContentView(None);
            }
        }
    }

    unsafe impl NSApplicationDelegate for VeloAppDelegate {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn application_did_finish_launching(&self, _notification: &NSNotification) {
            let mtm = MainThreadMarker::from(self);
            let app = NSApplication::sharedApplication(mtm);
            app.setActivationPolicy(NSApplicationActivationPolicy::Regular);

            // Apply saved appearance (Auto / Light / Dark) before creating any window
            apply_app_appearance(self.ivars().theme_mode.get(), mtm);

            self.setup_main_menu(mtm);
            self.ivars().launched.set(true);

            let pending = std::mem::take(&mut *self.ivars().pending_paths.borrow_mut());
            if pending.is_empty() {
                let win = self.create_window(mtm);
                win.makeKeyAndOrderFront(None);
            } else {
                self.open_paths(&pending, mtm);
            }

            #[allow(deprecated)]
            app.activateIgnoringOtherApps(true);

            // Opt-in daily update check (no-op by default so zero background network calls occur)
            updater::maybe_schedule_daily_auto_check(Vec::new);
        }

        #[unsafe(method(application:openURLs:))]
        fn application_open_urls(&self, _application: &NSApplication, urls: &NSArray<NSURL>) {
            let paths: Vec<PathBuf> = urls.iter().filter_map(|u| nsurl_to_path(&u)).collect();
            if paths.is_empty() {
                return;
            }
            if self.ivars().launched.get() {
                let mtm = MainThreadMarker::from(self);
                self.open_paths(&paths, mtm);
                #[allow(deprecated)]
                NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
            } else {
                self.ivars().pending_paths.borrow_mut().extend(paths);
            }
        }

        #[unsafe(method(application:openFile:))]
        fn application_open_file(&self, _sender: &NSApplication, filename: &NSString) -> bool {
            let path = PathBuf::from(filename.to_string());
            if self.ivars().launched.get() {
                let mtm = MainThreadMarker::from(self);
                self.open_paths(&[path], mtm);
                #[allow(deprecated)]
                NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
            } else {
                self.ivars().pending_paths.borrow_mut().push(path);
            }
            true
        }

        #[unsafe(method(applicationShouldTerminateAfterLastWindowClosed:))]
        fn should_terminate_after_last_window_closed(&self, _sender: &NSApplication) -> bool {
            !updater::is_downloading_update()
        }

        #[unsafe(method_id(applicationDockMenu:))]
        fn application_dock_menu(&self, _sender: &NSApplication) -> Option<Retained<NSMenu>> {
            let mtm = MainThreadMarker::from(self);
            let lang = current_lang();
            let menu = NSMenu::new(mtm);
            let delegate_target: Option<&AnyObject> = Some(self as &AnyObject);
            add_menu_item(
                &menu,
                lang.pick("新建窗口", "New Window"),
                delegate_target,
                Some(objc2::sel!(veloNewWindow:)),
                "",
                NSEventModifierFlags::empty(),
                mtm,
            );
            Some(menu)
        }
    }

    impl VeloAppDelegate {
        #[unsafe(method(veloNewWindow:))]
        fn act_new_window(&self, _sender: Option<&AnyObject>) {
            let mtm = MainThreadMarker::from(self);
            let win = self.create_window(mtm);
            win.makeKeyAndOrderFront(None);
        }

        #[unsafe(method(veloToggleOpenInNewWindow:))]
        fn act_toggle_open_in_new_window(&self, _sender: Option<&AnyObject>) {
            let next = !self.ivars().open_in_new_window.get();
            self.ivars().open_in_new_window.set(next);
            save_open_in_new_window_pref(next);
            if let Some(ref item) = *self.ivars().new_window_pref_item.borrow() {
                item.setState(if next {
                    NSControlStateValueOn
                } else {
                    NSControlStateValueOff
                });
            }
        }

        #[unsafe(method(veloAbout:))]
        fn act_about(&self, _sender: Option<&AnyObject>) {
            let mtm = MainThreadMarker::from(self);
            updater::show_about_dialog(mtm);
        }

        #[unsafe(method(veloCheckForUpdates:))]
        fn act_check_for_updates(&self, _sender: Option<&AnyObject>) {
            let open_files = self.collect_open_file_paths();
            updater::start_update_check(true, open_files);
        }

        #[unsafe(method(veloToggleAutoCheckUpdates:))]
        fn act_toggle_auto_check_updates(&self, _sender: Option<&AnyObject>) {
            let next = !self.ivars().auto_check_updates.get();
            self.ivars().auto_check_updates.set(next);
            save_auto_check_pref(next);
            if let Some(ref item) = *self.ivars().auto_update_pref_item.borrow() {
                item.setState(if next {
                    NSControlStateValueOn
                } else {
                    NSControlStateValueOff
                });
            }
        }

        #[unsafe(method(veloThemeAuto:))]
        fn act_theme_auto(&self, _sender: Option<&AnyObject>) {
            self.set_theme_mode(ThemeMode::Auto);
        }

        #[unsafe(method(veloThemeLight:))]
        fn act_theme_light(&self, _sender: Option<&AnyObject>) {
            self.set_theme_mode(ThemeMode::Light);
        }

        #[unsafe(method(veloThemeDark:))]
        fn act_theme_dark(&self, _sender: Option<&AnyObject>) {
            self.set_theme_mode(ThemeMode::Dark);
        }

        #[unsafe(method(veloLangSystem:))]
        fn act_lang_system(&self, _sender: Option<&AnyObject>) {
            self.set_lang_pref(LangPref::System);
        }

        #[unsafe(method(veloLangZh:))]
        fn act_lang_zh(&self, _sender: Option<&AnyObject>) {
            self.set_lang_pref(LangPref::Zh);
        }

        #[unsafe(method(veloLangEn:))]
        fn act_lang_en(&self, _sender: Option<&AnyObject>) {
            self.set_lang_pref(LangPref::En);
        }
    }
);

impl VeloAppDelegate {
    pub fn new(initial_paths: Vec<PathBuf>, mtm: MainThreadMarker) -> Retained<Self> {
        let (lang_pref, _resolved_lang) = init_language_from_defaults();
        let theme_mode = load_theme_mode();
        let open_in_new_window = load_open_in_new_window_pref();
        let auto_check_updates = load_auto_check_pref();

        let this = mtm.alloc::<Self>().set_ivars(AppDelegateIvars {
            loader: Arc::new(ImageLoader::new()),
            windows: RefCell::new(Vec::new()),
            pending_paths: RefCell::new(initial_paths),
            launched: Cell::new(false),
            open_in_new_window: Cell::new(open_in_new_window),
            auto_check_updates: Cell::new(auto_check_updates),
            lang_pref: Cell::new(lang_pref),
            theme_mode: Cell::new(theme_mode),
            cascade_counter: Cell::new(0),
            new_window_pref_item: RefCell::new(None),
            auto_update_pref_item: RefCell::new(None),
            theme_items: RefCell::new(Vec::new()),
        });
        unsafe { msg_send![super(this), init] }
    }

    fn set_theme_mode(&self, mode: ThemeMode) {
        let mtm = MainThreadMarker::from(self);
        self.ivars().theme_mode.set(mode);
        save_theme_mode(mode);
        apply_app_appearance(mode, mtm);

        for (item_mode, item) in self.ivars().theme_items.borrow().iter() {
            item.setState(if *item_mode == mode {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
        }

        // Propagate immediately to every open window & progress window
        let windows = self.ivars().windows.borrow().clone();
        for entry in &windows {
            entry.canvas.apply_appearance();
        }
        updater::refresh_progress_appearance();
    }

    fn set_lang_pref(&self, pref: LangPref) {
        let mtm = MainThreadMarker::from(self);
        self.ivars().lang_pref.set(pref);
        let resolved = save_lang_pref(pref);

        // Live-rebuild menu bar with new language and refresh all open windows in-place
        self.setup_main_menu(mtm);
        let windows = self.ivars().windows.borrow().clone();
        for entry in &windows {
            entry.canvas.apply_language(resolved);
        }
    }

    fn collect_open_file_paths(&self) -> Vec<PathBuf> {
        self.ivars()
            .windows
            .borrow()
            .iter()
            .filter_map(|entry| entry.canvas.current_file_path())
            .collect()
    }

    fn open_paths(&self, paths: &[PathBuf], mtm: MainThreadMarker) {
        let mut seen = HashSet::new();
        let unique_paths: Vec<_> = paths
            .iter()
            .map(|p| canonicalize_loose(p))
            .filter(|p| seen.insert(p.clone()))
            .collect();
        let total = unique_paths.len();
        let reuse_active = total == 1 && !self.ivars().open_in_new_window.get();

        let mut open_files = HashMap::new();
        let mut empty_windows = VecDeque::new();
        for entry in self.ivars().windows.borrow().iter() {
            if let Some(path) = entry.canvas.current_file_path() {
                open_files
                    .entry(canonicalize_loose(&path))
                    .or_insert_with(|| entry.window.retain());
            } else if entry.canvas.is_empty() {
                empty_windows.push_back(entry.clone());
            }
        }

        let mut galleries = GalleryBatch::default();
        let last_new_idx = unique_paths
            .iter()
            .rposition(|p| !open_files.contains_key(p));
        for (idx, path) in unique_paths.into_iter().enumerate() {
            if let Some(win) = open_files.get(&path) {
                win.makeKeyAndOrderFront(None);
                continue;
            }
            let entry = empty_windows
                .pop_front()
                .or_else(|| {
                    if !reuse_active {
                        return None;
                    }
                    let windows = self.ivars().windows.borrow();
                    windows
                        .iter()
                        .find(|e| e.window.isKeyWindow())
                        .or_else(|| windows.last())
                        .cloned()
                })
                .unwrap_or_else(|| self.create_window_entry(mtm));

            let should_prefetch = Some(idx) == last_new_idx;
            let last = idx + 1 == total;
            entry
                .canvas
                .open_gallery_with_prefetch(galleries.open_resolved(&path), should_prefetch);
            entry.window.makeKeyAndOrderFront(None);
            if !last {
                if let Some(current) = entry.canvas.current_file_path() {
                    if current != path {
                        open_files
                            .entry(canonicalize_loose(&current))
                            .or_insert(entry.window);
                    }
                } else if entry.canvas.is_empty() {
                    empty_windows.push_front(entry);
                }
            }
        }
    }

    fn create_window(&self, mtm: MainThreadMarker) -> Retained<NSWindow> {
        self.create_window_entry(mtm).window
    }

    fn create_window_entry(&self, mtm: MainThreadMarker) -> WindowEntry {
        let open_count = self.ivars().windows.borrow().len();
        let cascade_index = if open_count == 0 {
            self.ivars().cascade_counter.set(0);
            0
        } else {
            let next = self.ivars().cascade_counter.get() + 1;
            self.ivars().cascade_counter.set(next);
            next
        };

        let offset = ((cascade_index % 6) as f64) * 28.0;
        let rect = if let Some(screen) = NSScreen::mainScreen(mtm) {
            let vf = screen.visibleFrame();
            let w = (vf.size.width * 0.72).clamp(840.0, 1240.0);
            let h = (vf.size.height * 0.76).clamp(580.0, 820.0);
            let x = (vf.origin.x + (vf.size.width - w) * 0.5 + offset)
                .clamp(vf.origin.x, (vf.origin.x + vf.size.width - w).max(vf.origin.x));
            let y = (vf.origin.y + (vf.size.height - h) * 0.5 - offset)
                .clamp(vf.origin.y, (vf.origin.y + vf.size.height - h).max(vf.origin.y));
            CGRect::new(CGPoint::new(x, y), CGSize::new(w, h))
        } else {
            CGRect::new(
                CGPoint::new(120.0 + offset, 120.0),
                CGSize::new(1180.0, 780.0),
            )
        };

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

        window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        window.setTitlebarAppearsTransparent(true);
        window.setMovableByWindowBackground(false);
        window.setMinSize(CGSize::new(480.0, 340.0));
        window.setCollectionBehavior(NSWindowCollectionBehavior::FullScreenPrimary);
        window.setExcludedFromWindowsMenu(false);
        window.setTitle(&NSString::from_str("Velo"));

        unsafe { window.setReleasedWhenClosed(false) };
        window.setDelegate(Some(ProtocolObject::from_ref(self)));

        let content_bounds = CGRect::new(CGPoint::ZERO, rect.size);
        let canvas = VeloCanvasView::new(
            content_bounds,
            Arc::clone(&self.ivars().loader),
            cascade_index,
            mtm,
        );
        window.setContentView(Some(&canvas));
        window.setBackgroundColor(Some(&canvas_ns_bg(is_dark_appearance(&canvas))));
        canvas.apply_appearance();
        window.makeFirstResponder(Some(&canvas));

        let entry = WindowEntry { window, canvas };
        self.ivars().windows.borrow_mut().push(entry.clone());
        entry
    }

    fn setup_main_menu(&self, mtm: MainThreadMarker) {
        let app = NSApplication::sharedApplication(mtm);
        let lang = current_lang();
        let main_menu = NSMenu::new(mtm);
        let delegate_target: Option<&AnyObject> = Some(self as &AnyObject);

        // App menu
        let app_menu_item = NSMenuItem::new(mtm);
        let app_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Velo"));
        let (ver, build, _) = updater::current_bundle_info();
        add_menu_item(
            &app_menu,
            lang.pick("关于 Velo", "About Velo"),
            delegate_target,
            Some(objc2::sel!(veloAbout:)),
            "",
            NSEventModifierFlags::empty(),
            mtm,
        );
        let ver_label = match lang {
            crate::core::i18n::Lang::Zh => format!("版本 v{ver} ({build})"),
            crate::core::i18n::Lang::En => format!("Version v{ver} ({build})"),
        };
        let version_item = add_menu_item(
            &app_menu,
            &ver_label,
            None,
            None,
            "",
            NSEventModifierFlags::empty(),
            mtm,
        );
        version_item.setEnabled(false);
        app_menu.addItem(&NSMenuItem::separatorItem(mtm));

        add_menu_item(
            &app_menu,
            lang.pick("检查更新…", "Check for Updates…"),
            delegate_target,
            Some(objc2::sel!(veloCheckForUpdates:)),
            "",
            NSEventModifierFlags::empty(),
            mtm,
        );
        let auto_update_item = add_menu_item(
            &app_menu,
            lang.pick("自动检查更新（每天）", "Check for Updates Daily"),
            delegate_target,
            Some(objc2::sel!(veloToggleAutoCheckUpdates:)),
            "",
            NSEventModifierFlags::empty(),
            mtm,
        );
        auto_update_item.setState(if self.ivars().auto_check_updates.get() {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
        *self.ivars().auto_update_pref_item.borrow_mut() = Some(auto_update_item);
        app_menu.addItem(&NSMenuItem::separatorItem(mtm));

        // Appearance submenu (Follow System / Light / Dark)
        let theme_menu_item = NSMenuItem::new(mtm);
        theme_menu_item.setTitle(&NSString::from_str(lang.pick("外观", "Appearance")));
        let theme_menu = NSMenu::initWithTitle(
            NSMenu::alloc(mtm),
            &NSString::from_str(lang.pick("外观", "Appearance")),
        );
        let cur_theme = self.ivars().theme_mode.get();
        let mut theme_items = Vec::with_capacity(3);
        for (mode, title, sel) in [
            (
                ThemeMode::Auto,
                lang.pick("跟随系统", "Follow System"),
                objc2::sel!(veloThemeAuto:),
            ),
            (
                ThemeMode::Light,
                lang.pick("浅色", "Light"),
                objc2::sel!(veloThemeLight:),
            ),
            (
                ThemeMode::Dark,
                lang.pick("深色", "Dark"),
                objc2::sel!(veloThemeDark:),
            ),
        ] {
            let item = add_menu_item(
                &theme_menu,
                title,
                delegate_target,
                Some(sel),
                "",
                NSEventModifierFlags::empty(),
                mtm,
            );
            item.setState(if cur_theme == mode {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
            theme_items.push((mode, item));
        }
        *self.ivars().theme_items.borrow_mut() = theme_items;
        theme_menu_item.setSubmenu(Some(&theme_menu));
        app_menu.addItem(&theme_menu_item);

        // Language submenu (Follow System / 中文 / English)
        let lang_menu_item = NSMenuItem::new(mtm);
        lang_menu_item.setTitle(&NSString::from_str(lang.pick("语言", "Language")));
        let lang_menu = NSMenu::initWithTitle(
            NSMenu::alloc(mtm),
            &NSString::from_str(lang.pick("语言", "Language")),
        );
        let cur_lang_pref = self.ivars().lang_pref.get();
        for (pref, title, sel) in [
            (
                LangPref::System,
                lang.pick("跟随系统", "Follow System"),
                objc2::sel!(veloLangSystem:),
            ),
            (LangPref::Zh, "中文", objc2::sel!(veloLangZh:)),
            (LangPref::En, "English", objc2::sel!(veloLangEn:)),
        ] {
            let item = add_menu_item(
                &lang_menu,
                title,
                delegate_target,
                Some(sel),
                "",
                NSEventModifierFlags::empty(),
                mtm,
            );
            item.setState(if cur_lang_pref == pref {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
        }
        lang_menu_item.setSubmenu(Some(&lang_menu));
        app_menu.addItem(&lang_menu_item);

        let pref_item = add_menu_item(
            &app_menu,
            lang.pick("打开文件时新建窗口", "Open Files in New Window"),
            delegate_target,
            Some(objc2::sel!(veloToggleOpenInNewWindow:)),
            "",
            NSEventModifierFlags::empty(),
            mtm,
        );
        pref_item.setState(if self.ivars().open_in_new_window.get() {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
        *self.ivars().new_window_pref_item.borrow_mut() = Some(pref_item);
        app_menu.addItem(&NSMenuItem::separatorItem(mtm));

        add_menu_item(
            &app_menu,
            lang.pick("退出 Velo", "Quit Velo"),
            None,
            Some(objc2::sel!(terminate:)),
            "q",
            NSEventModifierFlags::Command,
            mtm,
        );
        app_menu_item.setSubmenu(Some(&app_menu));
        main_menu.addItem(&app_menu_item);

        // File menu
        let file_menu_item = NSMenuItem::new(mtm);
        let file_menu = NSMenu::initWithTitle(
            NSMenu::alloc(mtm),
            &NSString::from_str(lang.pick("文件", "File")),
        );
        add_menu_item(
            &file_menu,
            lang.pick("新建窗口", "New Window"),
            delegate_target,
            Some(objc2::sel!(veloNewWindow:)),
            "n",
            NSEventModifierFlags::Command,
            mtm,
        );
        add_menu_item(
            &file_menu,
            lang.pick("打开图片或文件夹…", "Open Image or Folder…"),
            None,
            Some(objc2::sel!(veloOpenDialog:)),
            "o",
            NSEventModifierFlags::Command,
            mtm,
        );
        add_menu_item(
            &file_menu,
            lang.pick("在访达中显示", "Reveal in Finder"),
            None,
            Some(objc2::sel!(veloRevealInFinder:)),
            "r",
            NSEventModifierFlags::Command,
            mtm,
        );
        file_menu.addItem(&NSMenuItem::separatorItem(mtm));
        add_menu_item(
            &file_menu,
            lang.pick("复制图片", "Copy Image"),
            None,
            Some(objc2::sel!(veloCopyImage:)),
            "c",
            NSEventModifierFlags::Command,
            mtm,
        );
        add_menu_item(
            &file_menu,
            lang.pick("复制文件路径", "Copy File Path"),
            None,
            Some(objc2::sel!(veloCopyPath:)),
            "c",
            NSEventModifierFlags::Command | NSEventModifierFlags::Shift,
            mtm,
        );
        file_menu.addItem(&NSMenuItem::separatorItem(mtm));
        add_menu_item(
            &file_menu,
            lang.pick("关闭窗口", "Close Window"),
            None,
            Some(objc2::sel!(performClose:)),
            "w",
            NSEventModifierFlags::Command,
            mtm,
        );
        file_menu_item.setSubmenu(Some(&file_menu));
        main_menu.addItem(&file_menu_item);

        // View menu
        let view_menu_item = NSMenuItem::new(mtm);
        let view_menu = NSMenu::initWithTitle(
            NSMenu::alloc(mtm),
            &NSString::from_str(lang.pick("显示", "View")),
        );
        add_menu_item(
            &view_menu,
            lang.pick("适应窗口", "Fit to Window"),
            None,
            Some(objc2::sel!(veloResetFit:)),
            "0",
            NSEventModifierFlags::Command,
            mtm,
        );
        add_menu_item(
            &view_menu,
            lang.pick("实际大小 (100%)", "Actual Size (100%)"),
            None,
            Some(objc2::sel!(veloActualSize:)),
            "1",
            NSEventModifierFlags::Command,
            mtm,
        );
        add_menu_item(
            &view_menu,
            lang.pick("放大", "Zoom In"),
            None,
            Some(objc2::sel!(veloZoomIn:)),
            "=",
            NSEventModifierFlags::Command,
            mtm,
        );
        add_menu_item(
            &view_menu,
            lang.pick("缩小", "Zoom Out"),
            None,
            Some(objc2::sel!(veloZoomOut:)),
            "-",
            NSEventModifierFlags::Command,
            mtm,
        );
        view_menu.addItem(&NSMenuItem::separatorItem(mtm));
        add_menu_item(
            &view_menu,
            lang.pick("固定/隐藏信息栏", "Pin / Hide Info Bar"),
            None,
            Some(objc2::sel!(veloToggleInfoPin:)),
            "i",
            NSEventModifierFlags::Command,
            mtm,
        );
        add_menu_item(
            &view_menu,
            lang.pick("进入/退出全屏", "Toggle Full Screen"),
            None,
            Some(objc2::sel!(veloToggleFullscreen:)),
            "f",
            NSEventModifierFlags::Command | NSEventModifierFlags::Control,
            mtm,
        );
        view_menu_item.setSubmenu(Some(&view_menu));
        main_menu.addItem(&view_menu_item);

        // Window menu
        let window_menu_item = NSMenuItem::new(mtm);
        let window_menu = NSMenu::initWithTitle(
            NSMenu::alloc(mtm),
            &NSString::from_str(lang.pick("窗口", "Window")),
        );
        add_menu_item(
            &window_menu,
            lang.pick("最小化", "Minimize"),
            None,
            Some(objc2::sel!(performMiniaturize:)),
            "m",
            NSEventModifierFlags::Command,
            mtm,
        );
        add_menu_item(
            &window_menu,
            lang.pick("缩放", "Zoom"),
            None,
            Some(objc2::sel!(performZoom:)),
            "",
            NSEventModifierFlags::empty(),
            mtm,
        );
        window_menu.addItem(&NSMenuItem::separatorItem(mtm));
        add_menu_item(
            &window_menu,
            lang.pick("前置全部窗口", "Bring All to Front"),
            None,
            Some(objc2::sel!(arrangeInFront:)),
            "",
            NSEventModifierFlags::empty(),
            mtm,
        );
        window_menu_item.setSubmenu(Some(&window_menu));
        main_menu.addItem(&window_menu_item);

        app.setMainMenu(Some(&main_menu));
        app.setWindowsMenu(Some(&window_menu));
    }
}

fn canonicalize_loose(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn add_menu_item(
    menu: &NSMenu,
    title: &str,
    target: Option<&AnyObject>,
    action: Option<objc2::runtime::Sel>,
    key: &str,
    mods: NSEventModifierFlags,
    mtm: MainThreadMarker,
) -> Retained<NSMenuItem> {
    let title_ns = NSString::from_str(title);
    let key_ns = NSString::from_str(key);
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &title_ns,
            action,
            &key_ns,
        )
    };
    item.setKeyEquivalentModifierMask(mods);
    unsafe { item.setTarget(target) };
    menu.addItem(&item);
    item
}
