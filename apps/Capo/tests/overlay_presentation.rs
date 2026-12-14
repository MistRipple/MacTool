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
        check_scroll_editor(mtm);
        check_fitted_preview(mtm, &capture);
        check_pin_resolution(mtm);
        for mode in [
            OverlayInitialMode::Snapshot,
            OverlayInitialMode::ScrollPick,
            OverlayInitialMode::RecordPick,
        ] {
            check_mode(mtm, &capture, mode);
        }
    });
}

fn check_scroll_editor(mtm: MainThreadMarker) {
    use capo::platform::pasteboard::sample_cgimage_pixel;
    use objc2_app_kit::{NSScrollView, NSTextField};
    use objc2_quartz_core::CATransaction;
    let (w, h) = (480usize, 12000usize);
    let mut data = [14, 29, 180, 255].repeat(w * h);
    for px in data[4 * w * (h - 512)..].chunks_exact_mut(4) {
        px.copy_from_slice(&[15, 185, 54, 255]);
    }
    let pixels = RgbaBuffer::from_rgba(w as u32, h as u32, data).unwrap();
    let capture = DisplayCapture {
        display_id: 7,
        cg_bounds: Rect::new(0., 0., 240., 300.),
        pixel_width: w,
        pixel_height: h,
        backing_scale: 2.,
        image: rgba_to_cgimage(&pixels, None).unwrap(),
    };
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = events.clone();
    let frame = CGRect::new(CGPoint::new(-800., 0.), CGSize::new(800., 600.));
    let pin = Rect::new(-720., 40., 20., 500.);
    let window = CapoOverlayWindow::scroll_editor(
        frame,
        &capture,
        pin,
        true,
        true,
        Rc::new(RefCell::new(Some(Box::new(move |action| {
            if !matches!(action, OverlayAction::HoverDisplay(_)) {
                sink.borrow_mut().push(action)
            }
        })))),
        mtm,
    )
    .expect("the last continuous image is editable");
    window.setAlphaValue(0.);
    window.setIgnoresMouseEvents(true);
    window.display();
    let editor = window.overlay_view().unwrap();
    let root = window.contentView().unwrap();
    let scroll = root
        .subviews()
        .iter()
        .find_map(|v| v.downcast::<NSScrollView>().ok())
        .unwrap();
    let bar = root
        .subviews()
        .iter()
        .find_map(|v| v.downcast::<CapoToolbarView>().ok())
        .unwrap();
    let title = root
        .subviews()
        .iter()
        .find_map(|v| v.downcast::<NSTextField>().ok())
        .unwrap()
        .stringValue()
        .to_string();
    assert!(
        title.contains("480 × 12000") && (title.contains("已拼接") || title.contains("Stitched"))
    );
    assert!(window.attachedSheet().is_none());
    assert!(
        events.borrow().is_empty(),
        "preview must not export on arrival"
    );
    assert!(bar.viewWithTag(204).is_none() && bar.viewWithTag(205).is_none());
    let button = |tag| {
        let b = bar
            .viewWithTag(tag)
            .unwrap()
            .downcast::<NSButton>()
            .unwrap();
        assert!(b.isEnabled());
        unsafe { b.sendAction_to(b.action(), b.target().as_deref()) };
    };
    let placement = bar.frame();
    assert_eq!(editor.bounds().size.height, 6000.);
    assert_eq!(scroll.documentVisibleRect().origin.y, 0.);
    let chrome = editor.subviews().objectAtIndex(1);
    assert!(chrome.frame().size.height < 1000.);
    editor.scrollPoint(CGPoint::new(0., 6000.));
    CATransaction::flush();
    let visible = scroll.documentVisibleRect();
    assert!(visible.origin.y > 5500. && visible.max().y >= 5999.);
    assert!(chrome.frame().origin.y > 5000. && chrome.frame().size.height < 1000.);
    assert_eq!(placement, bar.frame());
    let backdrop = editor.subviews().objectAtIndex(0);
    assert_eq!(
        backdrop.layer().unwrap().frame(),
        chrome.layer().unwrap().frame(),
        "the hosted image must scroll to the same document offset as the annotations"
    );
    let event =
        |kind, x, y| mouse_event(kind, editor.convertPoint_toView(CGPoint::new(x, y), None));
    button(101);
    editor.mouseDown(&event(NSEventType::LeftMouseDown, 30., 5900.));
    editor.mouseDragged(&event(NSEventType::LeftMouseDragged, 180., 5960.));
    editor.mouseUp(&event(NSEventType::LeftMouseUp, 180., 5960.));
    editor.rightMouseDown(&event(NSEventType::RightMouseDown, 30., 5900.));
    assert!(!bar.isHidden());
    assert!(events.borrow().is_empty());
    let exported = |marked| {
        let actions = events.take();
        let [action] = actions.as_slice() else {
            panic!("expected exactly one explicit export")
        };
        let image = match action {
            OverlayAction::Copy(img) | OverlayAction::Save(img) => img,
            OverlayAction::Pin {
                image,
                global_appkit_rect,
                backing_scale,
            } => {
                assert_eq!((*global_appkit_rect, *backing_scale), (pin, 2.));
                image
            }
            _ => panic!("unexpected action"),
        };
        assert_eq!(
            (CGImage::width(Some(image)), CGImage::height(Some(image))),
            (w, h)
        );
        assert!(sample_cgimage_pixel(image, 15, 15).unwrap().b > 140);
        assert!(sample_cgimage_pixel(image, 15, 11985).unwrap().g > 140);
        assert_eq!(
            sample_cgimage_pixel(image, 150, 11800).unwrap().r > 145,
            marked
        );
    };
    // Exercise AppKit's actual layer composition, independently of the export renderer.
    window.display();
    CATransaction::flush();
    let rendered = render_view(&root);
    let at = |x, y| {
        let pt = editor.convertPoint_toView(CGPoint::new(x, y), Some(&root));
        sample_cgimage_pixel(
            &rendered,
            pt.x as i32,
            (root.bounds().size.height - pt.y) as i32,
        )
        .unwrap()
    };
    assert!(at(75., 5700.).b > 140);
    assert!(at(75., 5930.).g > 140);
    assert!(at(75., 5900.).r > 145);
    button(207);
    exported(true);
    button(201);
    button(206);
    exported(false);
    button(202);
    button(209);
    exported(true);
    editor.keyDown(&key_event("\u{1b}", 53, NSEventModifierFlags::empty()));
    assert!(matches!(events.take().as_slice(), [OverlayAction::Cancel]));
    window.orderOut(None);
    window.setContentView(None);
    assert!(window.overlay_view().is_none());
    println!(
        "PASS scrolling preview, bottom annotation, undo, redo, full-resolution exports and cancel"
    );
}

fn render_view(view: &objc2_app_kit::NSView) -> objc2_core_foundation::CFRetained<CGImage> {
    use capo::platform::pasteboard::display_p3_colorspace;
    use objc2_core_graphics::{
        CGBitmapContextCreate, CGBitmapContextCreateImage, CGImageAlphaInfo, CGImageByteOrderInfo,
    };
    let size = view.bounds().size;
    let width = size.width as usize;
    let ctx = unsafe {
        CGBitmapContextCreate(
            std::ptr::null_mut(),
            width,
            size.height as usize,
            8,
            width * 4,
            Some(&display_p3_colorspace()),
            CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0,
        )
    }
    .unwrap();
    view.layer().unwrap().renderInContext(&ctx);
    CGBitmapContextCreateImage(Some(&ctx)).unwrap()
}

fn check_fitted_preview(mtm: MainThreadMarker, capture: &DisplayCapture) {
    use objc2_app_kit::NSTextField;
    let copied = Rc::new(Cell::new(None));
    let sink = copied.clone();
    let frame = CGRect::new(CGPoint::ZERO, CGSize::new(517., 650.));
    let window = CapoOverlayWindow::scroll_editor(
        frame,
        capture,
        capture.cg_bounds,
        false,
        false,
        Rc::new(RefCell::new(Some(Box::new(move |action| match action {
            OverlayAction::Copy(image) => sink.set(Some((
                CGImage::width(Some(&image)),
                CGImage::height(Some(&image)),
            ))),
            OverlayAction::HoverDisplay(_) => (),
            _ => panic!("unexpected action during review"),
        })))),
        mtm,
    )
    .unwrap();
    window.setAlphaValue(0.);
    window.setIgnoresMouseEvents(true);
    window.display();
    let view = window.overlay_view().unwrap();
    let root = window.contentView().unwrap();
    let scroll = view.enclosingScrollView().unwrap();
    let bar = root
        .subviews()
        .iter()
        .find_map(|v| v.downcast::<CapoToolbarView>().ok())
        .unwrap();
    let title = root
        .subviews()
        .iter()
        .find_map(|v| v.downcast::<NSTextField>().ok())
        .unwrap()
        .stringValue()
        .to_string();
    assert!(
        title.contains("1600 × 900") && !title.contains("已拼接") && !title.contains("Stitched")
    );
    assert!(view.bounds().size.width < capture.cg_bounds.width);
    let width = scroll.documentVisibleRect().size.width;
    let zoom_buttons: Vec<_> = root
        .subviews()
        .iter()
        .filter_map(|v| v.downcast::<NSButton>().ok())
        .collect();
    assert_eq!(zoom_buttons.len(), 2);
    let click = |actual: bool| {
        let button = zoom_buttons
            .iter()
            .find(|button| (button.title().to_string() == "100%") == actual)
            .unwrap();
        assert!(unsafe { button.sendAction_to(button.action(), button.target().as_deref()) });
    };
    let check_native = || {
        let physical_width =
            view.bounds().size.width * scroll.magnification() * window.backingScaleFactor();
        assert!((physical_width - capture.pixel_width as f64).abs() < 0.01);
    };
    click(true);
    check_native();
    click(false);
    assert_eq!(scroll.magnification(), 1.);
    scroll.setMagnification(2.);
    assert!(scroll.documentVisibleRect().size.width < width);
    view.keyDown(&key_event("0", 29, NSEventModifierFlags::Command));
    check_native();
    view.keyDown(&key_event("1", 18, NSEventModifierFlags::empty()));
    assert!(bar.frame().max().y < scroll.frame().origin.y);
    assert!(copied.get().is_none() && window.attachedSheet().is_none());
    view.keyDown(&key_event("\r", 36, NSEventModifierFlags::empty()));
    assert_eq!(
        copied.get(),
        Some((capture.pixel_width, capture.pixel_height))
    );
    window.setContentView(None);
    println!("PASS fitted preview, magnification, compact toolbar and full-size copy on Return");
}

fn check_pin_resolution(mtm: MainThreadMarker) {
    use capo::core::pin_state::PinState;
    use capo::platform::pasteboard::{cgimage_to_rgba, display_p3_colorspace};
    use capo::ui::pin_window::{CapoPinPanel, CapoPinView};
    use objc2_app_kit::NSScreen;
    use objc2_core_graphics::{
        CGBitmapContextCreate, CGBitmapContextCreateImage, CGContext, CGImageAlphaInfo,
        CGImageByteOrderInfo,
    };
    use objc2_quartz_core::CATransaction;
    let screens = NSScreen::screens(mtm);
    let bs = screens.objectAtIndex(0).backingScaleFactor();
    let desktop_height = screens
        .iter()
        .map(|s| s.frame().max().y)
        .reduce(f64::max)
        .unwrap()
        - screens
            .iter()
            .map(|s| s.frame().origin.y)
            .reduce(f64::min)
            .unwrap();
    for (width, height) in [(880, 6080), (881, 241)] {
        // A 1px pattern vanishes when the original 25% raster is stretched back to 100%.
        let mut bytes = vec![255u8; width * height * 4];
        for y in 0..height {
            for x in 0..width {
                let c = if x < width / 2 { x % 2 } else { y % 2 };
                bytes[(y * width + x) * 4..][..3].fill((c * 255) as u8);
            }
        }
        let source = RgbaBuffer::from_rgba(width as u32, height as u32, bytes).unwrap();
        let mut state = PinState::new(1, width as f64, height as f64, bs);
        let (w, h) = state.fit_into(width as f64 / (4. * bs), height as f64 / (4. * bs));
        let frame = CGRect::new(CGPoint::new(64., 46.), CGSize::new(w, h));
        let win = CapoPinPanel::new(frame, mtm);
        win.setAlphaValue(0.);
        win.setIgnoresMouseEvents(true);
        let view = CapoPinView::new(
            state,
            rgba_to_cgimage(&source, None).unwrap(),
            frame.size,
            true,
            |_| {},
            |_| {},
            mtm,
        );
        win.setContentView(Some(&view));
        win.display();
        CATransaction::flush();
        let host = view.subviews().objectAtIndex(0).layer().unwrap();
        let surface = unsafe { host.sublayers() }.unwrap().objectAtIndex(0);
        surface.displayIfNeeded();
        view.keyDown(&key_event("0", 29, NSEventModifierFlags::empty()));
        let check = || {
            win.display();
            CATransaction::flush();
            surface.displayIfNeeded();
            let f = surface.frame();
            let full = host.bounds().size;
            assert_eq!(
                (full.width * bs, full.height * bs),
                (width as f64, height as f64)
            );
            assert!(f.size.height <= desktop_height + 384.);
            let w = (f.size.width * bs).round() as usize;
            let h = (f.size.height * bs).round() as usize;
            assert!(w > 64 && h > 64);
            let ctx = unsafe {
                CGBitmapContextCreate(
                    std::ptr::null_mut(),
                    w,
                    h,
                    8,
                    w * 4,
                    Some(&display_p3_colorspace()),
                    CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0,
                )
            }
            .unwrap();
            CGContext::scale_ctm(Some(&ctx), bs, bs);
            surface.renderInContext(&ctx);
            let buf = cgimage_to_rgba(&CGBitmapContextCreateImage(Some(&ctx)).unwrap()).unwrap();
            let x0 = (f.origin.x * bs).round() as usize;
            let y0 = height - (f.max().y * bs).round() as usize;
            for y in [8, h / 2, h - 9] {
                for x in 8..w - 8 {
                    assert_eq!(
                        buf.data[4 * (y * w + x)],
                        source.data[4 * ((y + y0) * width + x + x0)],
                        "pin {width}x{height} on {bs}x at {x},{y}, layer {f:?}"
                    );
                }
            }
            f
        };
        let initial = check();
        if height > 1000 {
            win.setFrameOrigin(CGPoint::new(12., 10.));
            let moved = check();
            assert!(moved.origin.y < initial.origin.y);
        }
        // Even with the top-left corner offscreen, the thumbnail must be
        // reachable, and expanding it should restore the exact source region.
        let toggle = || {
            let _: () = unsafe { objc2::msg_send![&*view, menuToggleCollapse: &*win] };
        };
        let before = win.frame();
        toggle();
        assert_eq!(surface.frame().size, CGSize::new(72., 72.));
        toggle();
        assert_eq!(win.frame(), before);
        check();
        win.setContentView(None);
    }
    println!("PASS pixel-accurate pin zoom, odd dimensions and bounded redraw on move");
}
