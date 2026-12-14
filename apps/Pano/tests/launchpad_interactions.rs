use std::cell::RefCell;
use std::rc::Rc;

use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{NSApplication, NSEvent, NSEventModifierFlags, NSEventType, NSTextView};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSDate, NSRunLoop, NSString};
use objc2_quartz_core::{CAMediaTiming, CATransaction};
use pano::core::i18n::{self, AppLanguage};
use pano::core::model::{AppEntry, AppSettings, FolderItem, GridItem, LayoutData};
use pano::core::theme::{self, ResolvedTheme};
use pano::ui::launchpad_view::{LaunchpadAction, PanoLaunchpadView};
use pano::ui::window::PanoWindow;

fn key_event(window: &PanoWindow, text: &str, code: u16) -> Retained<NSEvent> {
    let chars = NSString::from_str(text);
    NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
        NSEventType::KeyDown, CGPoint::ZERO, NSEventModifierFlags::empty(), 0.0,
        window.windowNumber(), None, &chars, &chars, false, code,
    ).unwrap()
}

fn main() {
    let mtm = MainThreadMarker::new().unwrap();
    let _app = NSApplication::sharedApplication(mtm);
    let frame = CGRect::new(CGPoint::ZERO, CGSize::new(1280.0, 800.0));
    let window = PanoWindow::new(frame, mtm);
    let actions = Rc::new(RefCell::new(Vec::new()));
    let sink = actions.clone();
    let settings = AppSettings {
        cols: 7,
        rows: 5,
        language: AppLanguage::Zh,
        ..AppSettings::default()
    };
    i18n::set_active_language(settings.language);
    theme::set_resolved_theme(ResolvedTheme::Dark);
    let view = PanoLaunchpadView::new(
        frame,
        settings.clone(),
        0,
        move |a| sink.borrow_mut().push(a),
        mtm,
    );
    window.setContentView(Some(&view));

    let apps: Vec<_> = ["Aster", "Birch"]
        .map(|name| AppEntry {
            path: format!("/pano-test-fixtures/{name}.app"),
            bundle_id: format!("dev.test.{name}"),
            display_name: name.into(),
            english_name: name.into(),
            category: String::new(),
            is_utility: false,
        })
        .into();
    let paths: Vec<_> = apps.iter().map(|app| app.path.clone()).collect();
    let layout = LayoutData {
        pages: vec![vec![GridItem::Folder(FolderItem {
            id: "folder-1".into(),
            name: "Tools".into(),
            apps: paths.clone(),
        })]],
        ..LayoutData::default()
    };
    view.set_data(apps, layout, settings);
    view.prepare_for_show();
    view.begin_open_animation(false);

    window.setAlphaValue(0.);
    window.setIgnoresMouseEvents(true);
    window.orderBack(None);
    window.display();
    NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.7));
    // Icon centers in the top row of this window's 7 × 5 grid.
    let first_icon_x = 250.0;
    let second_icon_x = 380.0;
    let event_at = |kind, x, y| {
        let tile = view.convertPoint_toView(CGPoint::new(x, y), None);
        NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            kind, tile, NSEventModifierFlags::empty(), 0.0, window.windowNumber(), None, 1, 1, 1.0,
        ).unwrap()
    };
    let mouse_event = |kind, x| event_at(kind, x, 155.);
    // Both folder members match. Click Birch while Aster is the default selection.
    view.keyDown(&key_event(&window, "r", 15));
    CATransaction::flush();
    view.mouseDown(&mouse_event(NSEventType::LeftMouseDown, second_icon_x));
    view.mouseUp(&mouse_event(NSEventType::LeftMouseUp, second_icon_x));
    assert!(
        matches!(actions.take().as_slice(), [LaunchpadAction::Dismiss, LaunchpadAction::LaunchApp(path)] if *path == paths[1])
    );

    let choose_folder_action = |title| {
        view.prepare_for_show();
        CATransaction::flush();
        let menu = view
            .menuForEvent(&mouse_event(NSEventType::RightMouseDown, first_icon_x))
            .unwrap();
        let index = menu.indexOfItemWithTitle(&NSString::from_str(title));
        assert!(index >= 0, "missing folder action {title}");
        menu.performActionForItemAtIndex(index);
    };
    choose_folder_action("打开文件夹");
    view.keyDown(&key_event(&window, "\u{1b}", 53));
    assert!(
        actions.borrow().is_empty(),
        "Escape should close the folder and keep Pano open"
    );
    choose_folder_action("重命名文件夹");
    let editor = window
        .firstResponder()
        .unwrap()
        .downcast::<NSTextView>()
        .unwrap();
    editor.setString(&NSString::from_str("Utilities"));
    assert!(window.makeFirstResponder(Some(&view)));
    assert_eq!(
        view.snapshot_layout().find_folder("folder-1").unwrap().name,
        "Utilities"
    );
    assert!(matches!(
        actions.take().as_slice(),
        [LaunchpadAction::LayoutChanged]
    ));
    choose_folder_action("解散文件夹");
    assert_eq!(
        view.snapshot_layout().pages,
        vec![vec![GridItem::app(&paths[0]), GridItem::app(&paths[1])]]
    );
    assert!(matches!(
        actions.take().as_slice(),
        [LaunchpadAction::LayoutChanged]
    ));
    // Verify live English language switching without rebuilding/crashing.
    let en = AppSettings {
        language: AppLanguage::En,
        ..AppSettings::default()
    };
    i18n::set_active_language(en.language);
    theme::set_resolved_theme(ResolvedTheme::Light);
    view.update_settings_only(en);
    view.apply_language(i18n::Lang::En);
    let bg_menu = view
        .menuForEvent(&mouse_event(NSEventType::RightMouseDown, 1000.0))
        .unwrap();
    assert!(
        bg_menu.indexOfItemWithTitle(&NSString::from_str("Refresh Apps")) >= 0,
        "expected English background menu item"
    );
    assert!(
        bg_menu.indexOfItemWithTitle(&NSString::from_str("Language")) >= 0,
        "expected Language submenu in English"
    );
    assert!(
        bg_menu.indexOfItemWithTitle(&NSString::from_str("Appearance")) < 0,
        "manual Appearance submenu should not be exposed"
    );

    println!("Search click, folder actions, and bilingual menus passed");

    let settings = AppSettings {
        cols: 7,
        rows: 5,
        language: AppLanguage::En,
        ..Default::default()
    };
    let apps = ["Other", "App Store", "Navicat"].map(|name| AppEntry {
        path: format!("/pano-test-fixtures/{name}.app"),
        bundle_id: format!("test.{name}"),
        display_name: name.into(),
        english_name: name.into(),
        category: String::new(),
        is_utility: false,
    });
    let layout = |order: &[usize]| LayoutData {
        pages: vec![
            order
                .iter()
                .map(|&i| GridItem::app(&apps[i].path))
                .collect(),
        ],
        ..Default::default()
    };
    let at = |x| {
        view.menuForEvent(&mouse_event(NSEventType::RightMouseDown, x))
            .unwrap()
    };
    let perform = |menu: &objc2_app_kit::NSMenu, title: &str| {
        let idx = menu.indexOfItemWithTitle(&NSString::from_str(title));
        assert!(idx >= 0, "{title} missing");
        menu.performActionForItemAtIndex(idx);
    };
    let launched = || {
        actions
            .take()
            .into_iter()
            .filter_map(|a| match a {
                LaunchpadAction::LaunchApp(p) => Some(p),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    view.set_data(&apps, layout(&[0, 1, 2]), settings.clone());
    view.prepare_for_show();
    NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.35));
    // Slow the layer clock to sample the beginning of a real reflow regardless of CI load.
    let host = view.layer().unwrap();
    host.setSpeed(0.01);
    CATransaction::flush();
    perform(&at(253.), "Hide App");
    CATransaction::flush();
    assert_eq!(view.snapshot_layout().pages, layout(&[1, 2]).pages);
    view.mouseDown(&mouse_event(NSEventType::LeftMouseDown, 382.));
    view.mouseUp(&mouse_event(NSEventType::LeftMouseUp, 382.));
    assert_eq!(
        launched(),
        [apps[1].path.clone()],
        "click must follow the visible icon"
    );
    perform(&at(382.), "Open");
    assert_eq!(
        launched(),
        [apps[1].path.clone()],
        "context menu must follow the visible icon"
    );
    host.setSpeed(1.);
    CATransaction::flush();
    NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.35));
    let before = at(253.);
    let current = at(382.);
    perform(&before, "Open");
    assert!(
        launched().is_empty(),
        "an old menu cannot act on the latest menu's app"
    );
    perform(&current, "Open");
    assert_eq!(launched(), [apps[2].path.clone()]);

    view.mouseDown(&mouse_event(NSEventType::LeftMouseDown, 253.));
    let before = at(253.);
    view.set_data(&apps, layout(&[2, 1]), settings.clone());
    view.mouseUp(&mouse_event(NSEventType::LeftMouseUp, 253.));
    assert!(launched().is_empty(), "a refresh must cancel a held click");
    perform(&before, "Open");
    assert!(
        launched().is_empty(),
        "a stale menu must not target a replacement"
    );
    // The target page changes synchronously. The previous page is still on screen.
    let mut pages = layout(&[2, 1]);
    pages.pages.push(vec![GridItem::app(&apps[0].path)]);
    view.set_data(&apps, pages, settings.clone());
    CATransaction::flush();
    view.keyDown(&key_event(&window, "", 121));
    view.mouseDown(&mouse_event(NSEventType::LeftMouseDown, 253.));
    view.mouseUp(&mouse_event(NSEventType::LeftMouseUp, 253.));
    assert_eq!(
        launched(),
        [apps[2].path.clone()],
        "page changes must follow visible tiles"
    );
    view.keyDown(&key_event(&window, "", 116));
    view.keyDown(&key_event(&window, "a", 0));
    CATransaction::flush();
    view.mouseDown(&mouse_event(NSEventType::LeftMouseDown, 253.));
    assert!(view.is_busy_interacting());
    view.keyDown(&key_event(&window, "v", 9));
    view.mouseUp(&mouse_event(NSEventType::LeftMouseUp, 253.));
    assert!(
        launched().is_empty(),
        "a changed query must cancel the old click"
    );
    assert!(!view.is_busy_interacting());
    CATransaction::flush();
    view.keyDown(&key_event(&window, "\r", 36));
    assert_eq!(
        launched(),
        [apps[2].path.clone()],
        "return must activate the selected result"
    );
    view.prepare_for_show();
    view.set_data(&apps, layout(&[1, 2]), settings.clone());
    NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.4));
    view.mouseDown(&mouse_event(NSEventType::LeftMouseDown, 253.));
    view.mouseDragged(&mouse_event(NSEventType::LeftMouseDragged, 382.));
    view.mouseUp(&mouse_event(NSEventType::LeftMouseUp, 382.));
    assert!(launched().is_empty(), "dragging must not launch a tile");
    let grouped = view.snapshot_layout();
    let [GridItem::Folder(folder)] = grouped.pages[0].as_slice() else {
        panic!("expected a folder after merging two visible apps")
    };
    assert_eq!(folder.apps.len(), 2);
    NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.4));
    perform(&at(253.), "Open Folder");
    NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.7));
    view.mouseDown(&event_at(NSEventType::LeftMouseDown, 382., 410.));
    view.mouseUp(&event_at(NSEventType::LeftMouseUp, 382., 410.));
    assert_eq!(
        launched(),
        [folder.apps[1].clone()],
        "click must resolve inside the open folder"
    );
    view.keyDown(&key_event(&window, "", 124));
    view.keyDown(&key_event(&window, "\r", 36));
    assert_eq!(
        launched(),
        [folder.apps[0].clone()],
        "folder keyboard selection"
    );
    window.orderOut(None);
    println!("Animated grid and stale action checks passed");
}
