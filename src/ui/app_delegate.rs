use std::cell::{Cell, RefCell};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{define_class, msg_send, DeclaredClass, MainThreadMarker, MainThreadOnly, Message};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameDarkAqua, NSApplication,
    NSApplicationActivationPolicy, NSApplicationDelegate, NSBackingStoreType, NSColor,
    NSControlStateValueOff, NSControlStateValueOn, NSEventModifierFlags, NSMenu, NSMenuItem,
    NSScreen, NSWindow, NSWindowCollectionBehavior, NSWindowDelegate, NSWindowStyleMask,
    NSWindowTitleVisibility,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSArray, NSNotification, NSObject, NSObjectProtocol, NSString, NSUserDefaults, NSURL,
};

use crate::decode::cache::ImageLoader;
use crate::ui::canvas_view::VeloCanvasView;
use crate::ui::nsurl_to_path;
use crate::ui::updater_ui;

const PREF_OPEN_IN_NEW_WINDOW: &str = "openInNewWindow";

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
    cascade_counter: Cell<usize>,
    new_window_pref_item: RefCell<Option<Retained<NSMenuItem>>>,
    auto_update_pref_item: RefCell<Option<Retained<NSMenuItem>>>,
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
            updater_ui::maybe_schedule_daily_auto_check(Vec::new);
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
            !updater_ui::is_downloading_update()
        }

        #[unsafe(method_id(applicationDockMenu:))]
        fn application_dock_menu(&self, _sender: &NSApplication) -> Option<Retained<NSMenu>> {
            let mtm = MainThreadMarker::from(self);
            let menu = NSMenu::new(mtm);
            let delegate_target: Option<&AnyObject> = Some(self as &AnyObject);
            add_menu_item(
                &menu,
                "新建窗口",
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
            updater_ui::show_about_dialog(mtm);
        }

        #[unsafe(method(veloCheckForUpdates:))]
        fn act_check_for_updates(&self, _sender: Option<&AnyObject>) {
            let open_files = self.collect_open_file_paths();
            updater_ui::start_update_check(true, open_files);
        }

        #[unsafe(method(veloToggleAutoCheckUpdates:))]
        fn act_toggle_auto_check_updates(&self, _sender: Option<&AnyObject>) {
            let next = !self.ivars().auto_check_updates.get();
            self.ivars().auto_check_updates.set(next);
            updater_ui::save_auto_check_pref(next);
            if let Some(ref item) = *self.ivars().auto_update_pref_item.borrow() {
                item.setState(if next {
                    NSControlStateValueOn
                } else {
                    NSControlStateValueOff
                });
            }
        }
    }
);

impl VeloAppDelegate {
    pub fn new(initial_paths: Vec<PathBuf>, mtm: MainThreadMarker) -> Retained<Self> {
        let open_in_new_window = load_open_in_new_window_pref();
        let auto_check_updates = updater_ui::load_auto_check_pref();
        let this = mtm.alloc::<Self>().set_ivars(AppDelegateIvars {
            loader: Arc::new(ImageLoader::new()),
            windows: RefCell::new(Vec::new()),
            pending_paths: RefCell::new(initial_paths),
            launched: Cell::new(false),
            open_in_new_window: Cell::new(open_in_new_window),
            auto_check_updates: Cell::new(auto_check_updates),
            cascade_counter: Cell::new(0),
            new_window_pref_item: RefCell::new(None),
            auto_update_pref_item: RefCell::new(None),
        });
        unsafe { msg_send![super(this), init] }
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
        let mut unique_paths: Vec<PathBuf> = Vec::new();
        for p in paths {
            let canon = canonicalize_loose(p);
            if !unique_paths.iter().any(|u| canonicalize_loose(u) == canon) {
                unique_paths.push(p.clone());
            }
        }

        let open_new_pref = self.ivars().open_in_new_window.get();
        let multi_select = unique_paths.len() > 1;
        let total = unique_paths.len();

        for (idx, path) in unique_paths.into_iter().enumerate() {
            // Only the final (frontmost) window in a multi-file batch prefetches neighbors;
            // background windows decode only their own displayed image to avoid prefetch storms.
            let should_prefetch = idx + 1 == total;
            self.open_single_path(&path, open_new_pref || multi_select, should_prefetch, mtm);
        }
    }

    fn open_single_path(
        &self,
        path: &Path,
        prefer_new_window: bool,
        should_prefetch: bool,
        mtm: MainThreadMarker,
    ) {
        let target_canon = canonicalize_loose(path);

        // 1. If an open window is ALREADY displaying this exact file, focus it instead of duplicating.
        let existing_same = {
            let windows = self.ivars().windows.borrow();
            windows.iter().find_map(|entry| {
                let cur = entry.canvas.current_file_path()?;
                if canonicalize_loose(&cur) == target_canon {
                    Some(entry.window.retain())
                } else {
                    None
                }
            })
        };
        if let Some(win) = existing_same {
            win.makeKeyAndOrderFront(None);
            return;
        }

        // 2. If there is an empty welcome window open, reuse it cleanly.
        let empty_slot = {
            let windows = self.ivars().windows.borrow();
            windows.iter().find_map(|entry| {
                if entry.canvas.is_empty() {
                    Some((entry.window.retain(), entry.canvas.retain()))
                } else {
                    None
                }
            })
        };
        if let Some((win, canvas)) = empty_slot {
            canvas.open_path_with_prefetch(path, should_prefetch);
            win.makeKeyAndOrderFront(None);
            return;
        }

        // 3. Respect user preference: open a new cascaded window (default) or reuse the active window.
        if !prefer_new_window {
            let reuse_slot = {
                let windows = self.ivars().windows.borrow();
                windows
                    .iter()
                    .find(|e| e.window.isKeyWindow())
                    .or_else(|| windows.last())
                    .map(|e| (e.window.retain(), e.canvas.retain()))
            };
            if let Some((win, canvas)) = reuse_slot {
                canvas.open_path_with_prefetch(path, should_prefetch);
                win.makeKeyAndOrderFront(None);
                return;
            }
        }

        // Create a fresh window sharing the process-wide ImageLoader pool
        let (win, canvas) = self.create_window_entry(mtm);
        canvas.open_path_with_prefetch(path, should_prefetch);
        win.makeKeyAndOrderFront(None);
    }

    fn create_window(&self, mtm: MainThreadMarker) -> Retained<NSWindow> {
        self.create_window_entry(mtm).0
    }

    fn create_window_entry(&self, mtm: MainThreadMarker) -> (Retained<NSWindow>, Retained<VeloCanvasView>) {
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
        window.setBackgroundColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
            0.075, 0.075, 0.088, 1.0,
        )));
        window.setCollectionBehavior(NSWindowCollectionBehavior::FullScreenPrimary);
        window.setExcludedFromWindowsMenu(false);
        window.setTitle(&NSString::from_str("Velo"));
        if let Some(dark) = unsafe { NSAppearance::appearanceNamed(NSAppearanceNameDarkAqua) } {
            window.setAppearance(Some(&dark));
        }

        // Keep window owned cleanly by our WindowEntry vec until windowWillClose releases it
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
        window.makeFirstResponder(Some(&canvas));

        let ret = (window.retain(), canvas.retain());
        self.ivars()
            .windows
            .borrow_mut()
            .push(WindowEntry { window, canvas });
        ret
    }

    fn setup_main_menu(&self, mtm: MainThreadMarker) {
        let app = NSApplication::sharedApplication(mtm);
        let main_menu = NSMenu::new(mtm);
        let delegate_target: Option<&AnyObject> = Some(self as &AnyObject);

        // App menu (about, visible version info, update actions, and persistent toggles)
        let app_menu_item = NSMenuItem::new(mtm);
        let app_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Velo"));
        let (ver, build, _) = updater_ui::current_bundle_info();
        add_menu_item(
            &app_menu,
            "关于 Velo",
            delegate_target,
            Some(objc2::sel!(veloAbout:)),
            "",
            NSEventModifierFlags::empty(),
            mtm,
        );
        let version_item = add_menu_item(
            &app_menu,
            &format!("版本 v{ver} ({build})"),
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
            "检查更新…",
            delegate_target,
            Some(objc2::sel!(veloCheckForUpdates:)),
            "",
            NSEventModifierFlags::empty(),
            mtm,
        );
        let auto_update_item = add_menu_item(
            &app_menu,
            "自动检查更新（每天）",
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
        let pref_item = add_menu_item(
            &app_menu,
            "打开文件时新建窗口",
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
            "退出 Velo",
            None,
            Some(objc2::sel!(terminate:)),
            "q",
            NSEventModifierFlags::Command,
            mtm,
        );
        app_menu_item.setSubmenu(Some(&app_menu));
        main_menu.addItem(&app_menu_item);

        // File menu (target: None routes automatically via First Responder to whichever window has focus!)
        let file_menu_item = NSMenuItem::new(mtm);
        let file_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("文件"));
        add_menu_item(
            &file_menu,
            "新建窗口",
            delegate_target,
            Some(objc2::sel!(veloNewWindow:)),
            "n",
            NSEventModifierFlags::Command,
            mtm,
        );
        add_menu_item(
            &file_menu,
            "打开图片或文件夹…",
            None,
            Some(objc2::sel!(veloOpenDialog:)),
            "o",
            NSEventModifierFlags::Command,
            mtm,
        );
        add_menu_item(
            &file_menu,
            "在访达中显示",
            None,
            Some(objc2::sel!(veloRevealInFinder:)),
            "r",
            NSEventModifierFlags::Command,
            mtm,
        );
        file_menu.addItem(&NSMenuItem::separatorItem(mtm));
        add_menu_item(
            &file_menu,
            "复制图片",
            None,
            Some(objc2::sel!(veloCopyImage:)),
            "c",
            NSEventModifierFlags::Command,
            mtm,
        );
        add_menu_item(
            &file_menu,
            "复制文件路径",
            None,
            Some(objc2::sel!(veloCopyPath:)),
            "c",
            NSEventModifierFlags::Command | NSEventModifierFlags::Shift,
            mtm,
        );
        file_menu.addItem(&NSMenuItem::separatorItem(mtm));
        add_menu_item(
            &file_menu,
            "关闭窗口",
            None,
            Some(objc2::sel!(performClose:)),
            "w",
            NSEventModifierFlags::Command,
            mtm,
        );
        file_menu_item.setSubmenu(Some(&file_menu));
        main_menu.addItem(&file_menu_item);

        // View menu (First Responder chain -> active window)
        let view_menu_item = NSMenuItem::new(mtm);
        let view_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("显示"));
        add_menu_item(
            &view_menu,
            "适应窗口",
            None,
            Some(objc2::sel!(veloResetFit:)),
            "0",
            NSEventModifierFlags::Command,
            mtm,
        );
        add_menu_item(
            &view_menu,
            "实际大小 (100%)",
            None,
            Some(objc2::sel!(veloActualSize:)),
            "1",
            NSEventModifierFlags::Command,
            mtm,
        );
        add_menu_item(
            &view_menu,
            "放大",
            None,
            Some(objc2::sel!(veloZoomIn:)),
            "=",
            NSEventModifierFlags::Command,
            mtm,
        );
        add_menu_item(
            &view_menu,
            "缩小",
            None,
            Some(objc2::sel!(veloZoomOut:)),
            "-",
            NSEventModifierFlags::Command,
            mtm,
        );
        view_menu.addItem(&NSMenuItem::separatorItem(mtm));
        add_menu_item(
            &view_menu,
            "固定/隐藏信息栏",
            None,
            Some(objc2::sel!(veloToggleInfoPin:)),
            "i",
            NSEventModifierFlags::Command,
            mtm,
        );
        add_menu_item(
            &view_menu,
            "进入/退出全屏",
            None,
            Some(objc2::sel!(veloToggleFullscreen:)),
            "f",
            NSEventModifierFlags::Command | NSEventModifierFlags::Control,
            mtm,
        );
        view_menu_item.setSubmenu(Some(&view_menu));
        main_menu.addItem(&view_menu_item);

        // Window menu: registering via setWindowsMenu lets macOS automatically list every
        // open file window in BOTH the Window menu AND the Dock icon right-click menu.
        let window_menu_item = NSMenuItem::new(mtm);
        let window_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("窗口"));
        add_menu_item(
            &window_menu,
            "最小化",
            None,
            Some(objc2::sel!(performMiniaturize:)),
            "m",
            NSEventModifierFlags::Command,
            mtm,
        );
        add_menu_item(
            &window_menu,
            "缩放",
            None,
            Some(objc2::sel!(performZoom:)),
            "",
            NSEventModifierFlags::empty(),
            mtm,
        );
        window_menu.addItem(&NSMenuItem::separatorItem(mtm));
        add_menu_item(
            &window_menu,
            "前置全部窗口",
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

fn load_open_in_new_window_pref() -> bool {
    let defaults = NSUserDefaults::standardUserDefaults();
    let key = NSString::from_str(PREF_OPEN_IN_NEW_WINDOW);
    if defaults.objectForKey(&key).is_none() {
        true // Default: open new window on double-click (unless already showing that exact file)
    } else {
        defaults.boolForKey(&key)
    }
}

fn save_open_in_new_window_pref(val: bool) {
    let defaults = NSUserDefaults::standardUserDefaults();
    let key = NSString::from_str(PREF_OPEN_IN_NEW_WINDOW);
    defaults.setBool_forKey(val, &key);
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
