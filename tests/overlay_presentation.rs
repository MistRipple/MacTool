use std::cell::{Cell, RefCell};
use std::rc::Rc;

use capo::core::geometry::{Point, Rect};
use capo::core::pixel_ops::RgbaBuffer;
use capo::platform::capture::DisplayCapture;
use capo::platform::pasteboard::rgba_to_cgimage;
use capo::platform::window_snap::SnapCandidate;
use capo::ui::overlay_view::{CapoOverlayView, OverlayAction, OverlayInitialMode};
use capo::ui::overlay_window::CapoOverlayWindow;
use capo::ui::toolbar::{CapoToolbarView, TOOLBAR_PRIMARY_HEIGHT};
use objc2::MainThreadMarker;
use objc2::rc::{Retained, autoreleasepool};
use objc2_app_kit::{NSApplication, NSButton, NSEvent, NSEventModifierFlags, NSEventType};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGImage;
use objc2_foundation::NSString;

fn mouse_event(kind: NSEventType, point: CGPoint) -> Retained<NSEvent> {
    NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        kind, point, NSEventModifierFlags::empty(), 0.0, 0, None, 0, 1, 0.0,
    ).unwrap()
}

fn key_event(text: &str, code: u16, modifiers: NSEventModifierFlags) -> Retained<NSEvent> {
    let key = NSString::from_str(text);
    NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
        NSEventType::KeyDown, CGPoint::ZERO, modifiers, 0.0, 0, None, &key, &key, false, code,
    ).unwrap()
}

fn toolbar(view: &CapoOverlayView) -> Option<Retained<CapoToolbarView>> {
    view.subviews()
        .iter()
        .find_map(|child| child.downcast().ok())
}

fn check_mode(mtm: MainThreadMarker, capture: &DisplayCapture, mode: OverlayInitialMode) {
    let completed = Rc::new(Cell::new(None));
    let callback_result = Rc::clone(&completed);
    let view = CapoOverlayView::new(
        capture,
        capture.cg_bounds,
        Vec::new(),
        mode,
        true,
        Rc::new(RefCell::new(Some(Box::new(move |action| {
            let mode = match action {
                OverlayAction::Cancel => OverlayInitialMode::Snapshot,
                OverlayAction::StartScrollCapture { .. } => OverlayInitialMode::ScrollPick,
                OverlayAction::StartRecording { .. } => OverlayInitialMode::RecordPick,
                _ => return,
            };
            callback_result.set(Some(mode));
        })))),
        mtm,
    );
    let window = CapoOverlayWindow::new(view.bounds(), mtm);
    window.setContentView(Some(&view));
    window.display(); // AppKit assembles the backing layer tree during the first display pass.
    assert!(toolbar(&view).is_none());

    let children = view.subviews();
    let backdrop = children.objectAtIndex(0);
    let chrome = children.objectAtIndex(1);
    let backdrop_layer = backdrop.layer().unwrap();
    let chrome_layer = chrome.layer().unwrap();
    let parent = backdrop_layer.superlayer().unwrap();
    assert_eq!(Some(&parent), chrome_layer.superlayer().as_ref());
    let layers = unsafe { parent.sublayers() }.unwrap();
    assert!(layers.indexOfObject(&backdrop_layer) < layers.indexOfObject(&chrome_layer));
    assert!(chrome.hitTest(CGPoint::new(60.0, 30.0)).is_none());

    // Deliver events to the detached view so mouseDown cannot order a window front.
    window.setContentView(None);
    let start = CGPoint::new(20.0, 20.0);
    let end = CGPoint::new(320.0, 180.0);
    view.mouseDown(&mouse_event(NSEventType::LeftMouseDown, start));
    view.mouseDragged(&mouse_event(NSEventType::LeftMouseDragged, end));
    assert!(toolbar(&view).is_none());
    if mode == OverlayInitialMode::Snapshot {
        // Selecting Rectangle by shortcut during a drag precedes the first toolbar mount.
        view.keyDown(&key_event("1", 18, NSEventModifierFlags::empty()));
    }
    view.mouseUp(&mouse_event(NSEventType::LeftMouseUp, end));
    if mode == OverlayInitialMode::Snapshot {
        let mounted = toolbar(&view).unwrap();
        assert!(!mounted.isHidden());
        assert!(mounted.frame().size.height > TOOLBAR_PRIMARY_HEIGHT);
        let button = |tag| {
            mounted
                .viewWithTag(tag)
                .unwrap()
                .downcast::<NSButton>()
                .unwrap()
        };
        assert!(!button(201).isEnabled() && !button(202).isEnabled()); // undo and redo
        let rect = button(101);
        unsafe { rect.sendAction_to(rect.action(), rect.target().as_deref()) };
        assert_eq!(mounted.frame().size.height, TOOLBAR_PRIMARY_HEIGHT);
        let cancel = button(208);
        unsafe { cancel.sendAction_to(cancel.action(), cancel.target().as_deref()) };
        view.rightMouseDown(&mouse_event(NSEventType::RightMouseDown, end));
        assert!(mounted.isHidden());
        view.set_initial_full_selection();
        assert!(!mounted.isHidden());
        assert!(std::ptr::eq(&*toolbar(&view).unwrap(), &*mounted));
    } else {
        assert!(toolbar(&view).is_none());
    }
    assert_eq!(completed.get(), Some(mode));
    assert!(!window.isVisible());
}

fn check_first_copy(mtm: MainThreadMarker, capture: &DisplayCapture) {
    // Put both overlapping windows under the same stationary pointer at local (100, 70).
    let mouse = NSEvent::mouseLocation();
    let pointer = Point::new(mouse.x, mouse.y);
    let bounds = capture.cg_bounds;
    let screen = Rect::new(
        mouse.x - 100.0,
        mouse.y + 70.0 - bounds.height,
        bounds.width,
        bounds.height,
    );
    let a = SnapCandidate {
        window_id: 11,
        label: "A".into(),
        local_rect: Rect::new(32.0, 25.0, 190.0, 110.0),
    };
    let b = SnapCandidate {
        window_id: 12,
        label: "B".into(),
        local_rect: Rect::new(70.0, 40.0, 300.0, 120.0),
    };
    let command_c = key_event("c", 8, NSEventModifierFlags::Command);
    let enter = key_event("\r", 36, NSEventModifierFlags::empty());
    for (candidates, key, expected_pixels) in [
        (vec![a.clone(), b.clone()], &command_c, (380, 220)),
        (vec![b, a], &enter, (600, 240)),
        (
            vec![],
            &command_c,
            (capture.pixel_width, capture.pixel_height),
        ),
    ] {
        let copied = Rc::new(Cell::new(None));
        let output = Rc::clone(&copied);
        let view = CapoOverlayView::new(
            capture,
            screen,
            candidates,
            OverlayInitialMode::Snapshot,
            true,
            Rc::new(RefCell::new(Some(Box::new(move |action| {
                if let OverlayAction::Copy(image) = action {
                    output.set(Some((
                        CGImage::width(Some(&image)),
                        CGImage::height(Some(&image)),
                    )));
                }
            })))),
            mtm,
        );
        let window = CapoOverlayWindow::new(
            CGRect::new(
                CGPoint::new(screen.x, screen.y),
                CGSize::new(screen.width, screen.height),
            ),
            mtm,
        );
        window.setContentView(Some(&view));
        assert!(view.sync_pointer(pointer));
        assert!(window.makeFirstResponder(Some(&view)));
        view.keyDown(key);
        assert_eq!(copied.get(), Some(expected_pixels));
        assert!(toolbar(&view).is_none());
        assert!(!window.isVisible());
        window.setContentView(None);
    }
}

fn main() {
    autoreleasepool(|_| {
        let mtm = MainThreadMarker::new().unwrap();
        let _app = NSApplication::sharedApplication(mtm);
        let bounds = Rect::new(0.0, 0.0, 800.0, 450.0);
        let pixels =
            RgbaBuffer::from_rgba(1600, 900, [18, 38, 80, 255].repeat(1600 * 900)).unwrap();
        let capture = DisplayCapture {
            display_id: 1,
            cg_bounds: bounds,
            pixel_width: 1600,
            pixel_height: 900,
            backing_scale: 2.0,
            image: rgba_to_cgimage(&pixels, None).unwrap(),
        };
        check_first_copy(mtm, &capture);
        for mode in [
            OverlayInitialMode::Snapshot,
            OverlayInitialMode::ScrollPick,
            OverlayInitialMode::RecordPick,
        ] {
            check_mode(mtm, &capture, mode);
        }
    });
}
