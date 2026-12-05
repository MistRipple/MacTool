use std::cell::RefCell;
use std::path::{Path, PathBuf};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{define_class, msg_send, DeclaredClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameDarkAqua, NSApplication,
    NSApplicationActivationPolicy, NSApplicationDelegate, NSBackingStoreType, NSColor,
    NSEventModifierFlags, NSMenu, NSMenuItem, NSScreen, NSWindow, NSWindowCollectionBehavior,
    NSWindowStyleMask, NSWindowTitleVisibility,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSNotification, NSObject, NSObjectProtocol, NSString, NSURL};

use crate::ui::canvas_view::VeloCanvasView;
use crate::ui::nsurl_to_path;

pub struct AppDelegateIvars {
    window: RefCell<Option<Retained<NSWindow>>>,
    canvas: RefCell<Option<Retained<VeloCanvasView>>>,
    initial_path: RefCell<Option<PathBuf>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = AppDelegateIvars]
    pub struct VeloAppDelegate;

    unsafe impl NSObjectProtocol for VeloAppDelegate {}

    unsafe impl NSApplicationDelegate for VeloAppDelegate {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn application_did_finish_launching(&self, _notification: &NSNotification) {
            let mtm = MainThreadMarker::from(self);
            let app = NSApplication::sharedApplication(mtm);
            app.setActivationPolicy(NSApplicationActivationPolicy::Regular);

            self.setup_window(mtm);
            self.setup_main_menu(mtm);

            if let Some(path) = self.ivars().initial_path.borrow_mut().take() {
                self.open_path(&path);
            }

            if let Some(ref win) = *self.ivars().window.borrow() {
                win.makeKeyAndOrderFront(None);
            }
            #[allow(deprecated)]
            app.activateIgnoringOtherApps(true);
        }

        #[unsafe(method(application:openURLs:))]
        fn application_open_urls(&self, _application: &NSApplication, urls: &NSArray<NSURL>) {
            for url in urls.iter() {
                if let Some(path) = nsurl_to_path(&url) {
                    if self.ivars().canvas.borrow().is_some() {
                        self.open_path(&path);
                        if let Some(ref win) = *self.ivars().window.borrow() {
                            win.makeKeyAndOrderFront(None);
                        }
                        let mtm = MainThreadMarker::from(self);
                        #[allow(deprecated)]
                        NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
                    } else {
                        *self.ivars().initial_path.borrow_mut() = Some(path);
                    }
                    break;
                }
            }
        }

        #[unsafe(method(application:openFile:))]
        fn application_open_file(&self, _sender: &NSApplication, filename: &NSString) -> bool {
            let path = PathBuf::from(filename.to_string());
            if self.ivars().canvas.borrow().is_some() {
                self.open_path(&path);
                if let Some(ref win) = *self.ivars().window.borrow() {
                    win.makeKeyAndOrderFront(None);
                }
            } else {
                *self.ivars().initial_path.borrow_mut() = Some(path);
            }
            true
        }

        #[unsafe(method(applicationShouldTerminateAfterLastWindowClosed:))]
        fn should_terminate_after_last_window_closed(&self, _sender: &NSApplication) -> bool {
            true
        }
    }
);

impl VeloAppDelegate {
    pub fn new(initial_path: Option<PathBuf>, mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(AppDelegateIvars {
            window: RefCell::new(None),
            canvas: RefCell::new(None),
            initial_path: RefCell::new(initial_path),
        });
        unsafe { msg_send![super(this), init] }
    }

    fn open_path(&self, path: &Path) {
        if let Some(ref canvas) = *self.ivars().canvas.borrow() {
            canvas.open_path(path);
        }
    }

    fn setup_window(&self, mtm: MainThreadMarker) {
        // Compute a generous centered window (~75% of screen up to 1280x820)
        let rect = if let Some(screen) = NSScreen::mainScreen(mtm) {
            let vf = screen.visibleFrame();
            let w = (vf.size.width * 0.76).clamp(840.0, 1320.0);
            let h = (vf.size.height * 0.80).clamp(580.0, 860.0);
            let x = vf.origin.x + (vf.size.width - w) * 0.5;
            let y = vf.origin.y + (vf.size.height - h) * 0.5;
            CGRect::new(CGPoint::new(x, y), CGSize::new(w, h))
        } else {
            CGRect::new(CGPoint::new(120.0, 120.0), CGSize::new(1180.0, 780.0))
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

        // Immersive minimalist dark chrome: transparent edge-to-edge titlebar
        window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        window.setTitlebarAppearsTransparent(true);
        window.setMovableByWindowBackground(false);
        window.setMinSize(CGSize::new(480.0, 340.0));
        window.setBackgroundColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
            0.075, 0.075, 0.088, 1.0,
        )));
        window.setCollectionBehavior(NSWindowCollectionBehavior::FullScreenPrimary);
        window.setTitle(&NSString::from_str("Velo"));
        if let Some(dark) = unsafe { NSAppearance::appearanceNamed(NSAppearanceNameDarkAqua) } {
            window.setAppearance(Some(&dark));
        }

        let content_bounds = CGRect::new(CGPoint::ZERO, rect.size);
        let canvas = VeloCanvasView::new(content_bounds, mtm);
        window.setContentView(Some(&canvas));
        window.makeFirstResponder(Some(&canvas));

        *self.ivars().window.borrow_mut() = Some(window);
        *self.ivars().canvas.borrow_mut() = Some(canvas);
    }

    fn setup_main_menu(&self, mtm: MainThreadMarker) {
        let app = NSApplication::sharedApplication(mtm);
        let main_menu = NSMenu::new(mtm);
        let canvas_opt = self.ivars().canvas.borrow();
        let target: Option<&AnyObject> = canvas_opt.as_deref().map(|c| c as &AnyObject);

        // App menu
        let app_menu_item = NSMenuItem::new(mtm);
        let app_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Velo"));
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

        // File menu
        let file_menu_item = NSMenuItem::new(mtm);
        let file_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("文件"));
        add_menu_item(
            &file_menu,
            "打开图片或文件夹…",
            target,
            Some(objc2::sel!(veloOpenDialog:)),
            "o",
            NSEventModifierFlags::Command,
            mtm,
        );
        add_menu_item(
            &file_menu,
            "在访达中显示",
            target,
            Some(objc2::sel!(veloRevealInFinder:)),
            "r",
            NSEventModifierFlags::Command,
            mtm,
        );
        file_menu.addItem(&NSMenuItem::separatorItem(mtm));
        add_menu_item(
            &file_menu,
            "复制图片",
            target,
            Some(objc2::sel!(veloCopyImage:)),
            "c",
            NSEventModifierFlags::Command,
            mtm,
        );
        add_menu_item(
            &file_menu,
            "复制文件路径",
            target,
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

        // View menu
        let view_menu_item = NSMenuItem::new(mtm);
        let view_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("显示"));
        add_menu_item(
            &view_menu,
            "适应窗口",
            target,
            Some(objc2::sel!(veloResetFit:)),
            "0",
            NSEventModifierFlags::Command,
            mtm,
        );
        add_menu_item(
            &view_menu,
            "实际大小 (100%)",
            target,
            Some(objc2::sel!(veloActualSize:)),
            "1",
            NSEventModifierFlags::Command,
            mtm,
        );
        add_menu_item(
            &view_menu,
            "放大",
            target,
            Some(objc2::sel!(veloZoomIn:)),
            "=",
            NSEventModifierFlags::Command,
            mtm,
        );
        add_menu_item(
            &view_menu,
            "缩小",
            target,
            Some(objc2::sel!(veloZoomOut:)),
            "-",
            NSEventModifierFlags::Command,
            mtm,
        );
        view_menu.addItem(&NSMenuItem::separatorItem(mtm));
        add_menu_item(
            &view_menu,
            "固定/隐藏信息栏",
            target,
            Some(objc2::sel!(veloToggleInfoPin:)),
            "i",
            NSEventModifierFlags::Command,
            mtm,
        );
        add_menu_item(
            &view_menu,
            "进入/退出全屏",
            target,
            Some(objc2::sel!(veloToggleFullscreen:)),
            "f",
            NSEventModifierFlags::Command | NSEventModifierFlags::Control,
            mtm,
        );
        view_menu_item.setSubmenu(Some(&view_menu));
        main_menu.addItem(&view_menu_item);

        app.setMainMenu(Some(&main_menu));
    }
}

fn add_menu_item(
    menu: &NSMenu,
    title: &str,
    target: Option<&AnyObject>,
    action: Option<objc2::runtime::Sel>,
    key: &str,
    mods: NSEventModifierFlags,
    mtm: MainThreadMarker,
) {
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
}
