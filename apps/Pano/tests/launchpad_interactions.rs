use std::cell::RefCell;
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::{AnyThread, MainThreadMarker};
use objc2_app_kit::{
    NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
    NSAppearanceNameVibrantLight, NSApplication, NSBitmapImageRep, NSButton, NSColor, NSColorSpace,
    NSEvent, NSEventModifierFlags, NSEventType, NSForegroundColorAttributeName, NSPopUpButton,
    NSSlider, NSTextField, NSTextView, NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial,
    NSVisualEffectState,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGColor, CGImage};
use objc2_foundation::{NSDate, NSObjectProtocol, NSRunLoop, NSString};
use objc2_quartz_core::{CALayer, CAMediaTiming, CATransaction, kCAGravityResizeAspectFill};
use pano::core::i18n::{self, AppLanguage};
use pano::core::model::{AppEntry, AppSettings, BackgroundMode, FolderItem, GridItem, LayoutData};
use pano::core::theme::{self, ResolvedTheme};
use pano::ui::glass::{GlassStyle, PassThroughView, PassThroughVisualEffectView};
use pano::ui::launchpad_view::{LaunchpadAction, PanoLaunchpadView};
use pano::ui::settings_window::{SettingsEvent, SettingsWindowController};
use pano::ui::tile_layer::rgba_tuple_cgcolor;
use pano::ui::window::{MenuBarCoverWindow, PanoWindow};

fn backdrop_host(parent: &NSView) -> Retained<PassThroughView> {
    let host = parent
        .subviews()
        .objectAtIndex(0)
        .downcast::<PassThroughView>()
        .unwrap();
    assert!(host.hitTest(host.frame().origin).is_none());
    assert!(host.layer().unwrap().masksToBounds());
    let scrim = host
        .subviews()
        .lastObject()
        .unwrap()
        .downcast::<PassThroughView>()
        .unwrap();
    let surface = host.subviews().objectAtIndex(1);
    assert_eq!(scrim.frame(), surface.frame());
    assert!(surface.layer().unwrap().masksToBounds());
    host
}

fn check_white_text(color: &NSColor) {
    let rgb = color
        .colorUsingColorSpace(&NSColorSpace::sRGBColorSpace())
        .unwrap();
    assert!(rgb.redComponent() > 0.95 && rgb.greenComponent() > 0.95 && rgb.blueComponent() > 0.95);
    assert!(rgb.alphaComponent() >= 0.85);
}

fn check_canvas(view: &PanoLaunchpadView, strip: &NSView, mode: BackgroundMode) {
    let (appearance, tint) = match mode {
        BackgroundMode::Live => (unsafe { NSAppearanceNameAqua }, theme::LIVE_SCRIM_RGBA),
        BackgroundMode::Image => (unsafe { NSAppearanceNameDarkAqua }, theme::IMAGE_SCRIM_RGBA),
    };
    for host in [&*backdrop_host(view), strip] {
        let window = host.window().unwrap();
        assert_eq!(&*window.effectiveAppearance().name(), appearance);
        assert_eq!(&*host.effectiveAppearance().name(), appearance);
        let scrim = host.subviews().lastObject().unwrap();
        assert!(!scrim.isHidden());
        let color = scrim.layer().unwrap().backgroundColor().unwrap();
        assert!(CGColor::equal_to_color(
            Some(&color),
            Some(&rgba_tuple_cgcolor(tint))
        ));
    }
    let fields: Vec<_> = view
        .subviews()
        .iter()
        .filter_map(|child| child.downcast::<NSTextField>().ok())
        .collect();
    assert_eq!(fields.len(), 2);
    let search = fields.iter().find(|field| !field.isHidden()).unwrap();
    check_white_text(&search.textColor().unwrap());
    let placeholder = search.placeholderAttributedString().unwrap();
    let hint = unsafe {
        placeholder.attribute_atIndex_effectiveRange(
            NSForegroundColorAttributeName,
            0,
            std::ptr::null_mut(),
        )
    };
    check_white_text(&hint.unwrap().downcast::<NSColor>().unwrap());
    let rename = fields.iter().find(|field| field.isHidden()).unwrap();
    let color = rename.textColor().unwrap();
    match mode {
        BackgroundMode::Live => assert!(color.redComponent() < 0.25),
        BackgroundMode::Image => assert!(color.redComponent() > 0.95),
    }
    let pill = view.subviews().objectAtIndex(2);
    let overlay = pill.subviews().lastObject().unwrap();
    let glyphs = unsafe { overlay.layer().unwrap().sublayers() }.unwrap();
    assert_eq!(glyphs.len(), 3);
    for glyph in glyphs.iter() {
        check_white_bitmap(&glyph);
    }
}

fn first_tile(strip: &NSView) -> Retained<CALayer> {
    let root = strip.layer().unwrap();
    let grid = unsafe { root.sublayers() }.unwrap().objectAtIndex(0);
    unsafe { grid.sublayers() }.unwrap().objectAtIndex(0)
}

fn first_tile_label(strip: &NSView) -> Retained<CALayer> {
    unsafe { first_tile(strip).sublayers() }
        .unwrap()
        .lastObject()
        .unwrap()
}

fn tile_icon(tile: &CALayer) -> Retained<CALayer> {
    unsafe { tile.sublayers() }.unwrap().objectAtIndex(2)
}

fn check_white_bitmap(layer: &CALayer) -> Retained<CGImage> {
    let image = unsafe { Retained::cast_unchecked::<CGImage>(layer.contents().unwrap()) };
    let bitmap = NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), &image);
    let size = layer.bounds().size;
    assert_eq!(layer.contentsScale(), 2.0);
    assert_eq!(bitmap.pixelsWide(), (size.width * 2.0) as isize);
    assert_eq!(bitmap.pixelsHigh(), (size.height * 2.0) as isize);
    let mut white_pixels = 0;
    for row in 0..bitmap.pixelsHigh() {
        for column in 0..bitmap.pixelsWide() {
            let color = bitmap.colorAtX_y(column, row).unwrap();
            if color.alphaComponent() > 0.95
                && color.redComponent() > 0.95
                && color.greenComponent() > 0.95
                && color.blueComponent() > 0.95
            {
                white_pixels += 1;
            }
        }
    }
    assert!(white_pixels > 20);
    image
}

fn image_layer(host: &NSView) -> Retained<CALayer> {
    let surface = host
        .subviews()
        .iter()
        .find_map(|child| child.downcast::<PassThroughView>().ok())
        .unwrap();
    let layer = unsafe { surface.layer().unwrap().sublayers() }
        .unwrap()
        .objectAtIndex(0);
    assert_eq!(&*layer.contentsGravity(), unsafe {
        kCAGravityResizeAspectFill
    });
    layer
}

fn live_backdrop(parent: &NSView) -> Retained<PassThroughVisualEffectView> {
    let effects: Vec<_> = parent
        .subviews()
        .iter()
        .filter_map(|child| child.downcast::<PassThroughVisualEffectView>().ok())
        .collect();
    assert_eq!(effects.len(), 1);
    let effect = &effects[0];
    let name = effect.effectiveAppearance().name();
    assert!(unsafe { &*name == NSAppearanceNameAqua || &*name == NSAppearanceNameVibrantLight });
    assert_eq!(effect.material(), NSVisualEffectMaterial::FullScreenUI);
    assert_eq!(
        effect.blendingMode(),
        NSVisualEffectBlendingMode::BehindWindow
    );
    assert_eq!(effect.state(), NSVisualEffectState::Active);
    assert!(!effect.isHidden());
    assert!(effect.hitTest(effect.frame().origin).is_none());
    assert_eq!(effect.frame(), parent.bounds());
    effect.clone()
}

fn key_event(window: &PanoWindow, text: &str, code: u16) -> Retained<NSEvent> {
    let chars = NSString::from_str(text);
    NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
        NSEventType::KeyDown, CGPoint::ZERO, NSEventModifierFlags::empty(), 0.0,
        window.windowNumber(), None, &chars, &chars, false, code,
    ).unwrap()
}

fn check_background_picker(mtm: MainThreadMarker) {
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = events.clone();
    let mut settings = AppSettings::default();
    let controller = SettingsWindowController::new(
        settings.clone(),
        move |event| sink.borrow_mut().push(event),
        mtm,
    );
    let content = controller.window().unwrap().contentView().unwrap();
    let slider_for = |action| {
        content
            .subviews()
            .iter()
            .filter_map(|child| child.downcast::<NSSlider>().ok())
            .find(|slider| slider.action() == Some(action))
            .unwrap()
    };
    let button_for = |action| {
        content
            .subviews()
            .iter()
            .filter_map(|child| child.downcast::<NSButton>().ok())
            .find(|button| button.action() == Some(action))
            .unwrap()
    };
    let slider = slider_for(objc2::sel!(onBlurChanged:));
    let reset = button_for(objc2::sel!(onBlurReset:));
    let size = slider_for(objc2::sel!(onIconScaleChanged:));
    let size_reset = button_for(objc2::sel!(onIconScaleReset:));
    assert_eq!((size.minValue(), size.maxValue()), (75.0, 125.0));
    assert!(size.isContinuous());
    assert_eq!(size.doubleValue(), 100.0);
    assert!(!size_reset.isEnabled());
    assert!(size.frame().origin.y > slider.frame().origin.y);
    assert_eq!((slider.minValue(), slider.maxValue()), (0.0, 100.0));
    assert!(slider.isContinuous());
    assert_eq!(slider.doubleValue(), 100.0);
    assert!(!reset.isEnabled());
    let slide = |value: f64| {
        slider.setDoubleValue(value);
        assert!(unsafe { slider.sendAction_to(slider.action(), slider.target().as_deref()) });
        let Some(SettingsEvent::BlurChanged(strength)) = events.borrow_mut().pop() else {
            panic!("slider must preview changes immediately");
        };
        assert!(
            content
                .subviews()
                .iter()
                .filter_map(|child| child.downcast::<NSTextField>().ok())
                .any(|label| label.stringValue().to_string() == format!("{strength}%"))
        );
        strength
    };
    settings.set_blur_strength(slide(29.8));
    assert_eq!(settings.live_blur, 30);
    assert!(reset.isEnabled());
    for (value, expected) in [(75.0, 75), (125.0, 125), (111.8, 112)] {
        size.setDoubleValue(value);
        assert!(unsafe { size.sendAction_to(size.action(), size.target().as_deref()) });
        assert!(matches!(
            events.borrow_mut().pop(),
            Some(SettingsEvent::IconScaleChanged(percent)) if percent == expected
        ));
        assert_eq!(slider.doubleValue(), 30.0);
        assert!(size_reset.isEnabled());
        settings.icon_scale = expected;
    }
    let popup = content
        .subviews()
        .iter()
        .filter_map(|child| child.downcast::<NSPopUpButton>().ok())
        .find(|popup| popup.numberOfItems() == 2)
        .unwrap();
    let select = |index| {
        popup.selectItemAtIndex(index);
        assert!(unsafe { popup.sendAction_to(popup.action(), popup.target().as_deref()) });
    };
    assert_eq!(popup.indexOfSelectedItem(), 0);
    select(1);
    assert!(matches!(
        events.borrow_mut().pop(),
        Some(SettingsEvent::UseBackground(BackgroundMode::Image))
    ));
    assert_eq!(
        popup.indexOfSelectedItem(),
        0,
        "unconfirmed selection must not change the saved mode"
    );
    settings.has_background_image = true;
    settings.background = BackgroundMode::Image;
    controller.sync_from_external(&settings, 0);
    assert_eq!(popup.indexOfSelectedItem(), 1);
    assert_eq!(size.doubleValue(), 112.0);
    assert_eq!(slider.doubleValue(), 100.0);
    settings.set_blur_strength(slide(0.0));
    settings.set_blur_strength(slide(100.0));
    controller.apply_language(i18n::Lang::En);
    assert_eq!(reset.title().to_string(), "Default");
    assert_eq!(size_reset.title().to_string(), "Default");
    assert_eq!(
        popup.titleOfSelectedItem().unwrap().to_string(),
        "Custom Image"
    );
    select(0);
    assert!(matches!(
        events.borrow_mut().pop(),
        Some(SettingsEvent::UseBackground(BackgroundMode::Live))
    ));
    settings.background = BackgroundMode::Live;
    controller.sync_from_external(&settings, 0);
    assert_eq!(slider.doubleValue(), 30.0);
    unsafe { reset.performClick(None) };
    assert!(matches!(
        events.borrow_mut().pop(),
        Some(SettingsEvent::BlurChanged(100))
    ));
    assert_eq!(slider.doubleValue(), 100.0);
    assert!(!reset.isEnabled());
    assert_eq!(size.doubleValue(), 112.0);
    unsafe { size_reset.performClick(None) };
    assert!(matches!(
        events.borrow_mut().pop(),
        Some(SettingsEvent::IconScaleChanged(100))
    ));
    assert_eq!(size.doubleValue(), 100.0);
    assert!(!size_reset.isEnabled());
    settings.icon_scale = 100;
    settings.background = BackgroundMode::Image;
    controller.sync_from_external(&settings, 0);
    assert_eq!(slider.doubleValue(), 100.0);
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
    check_background_picker(mtm);
    let view = PanoLaunchpadView::new(
        frame,
        settings.clone(),
        0,
        move |a| sink.borrow_mut().push(a),
        mtm,
    );
    window.setContentView(Some(&view));
    let cover = MenuBarCoverWindow::new(
        CGRect::new(CGPoint::ZERO, CGSize::new(960.0, 32.0)),
        || {},
        mtm,
    );
    assert!(!window.isOpaque() && !cover.isOpaque());
    assert_eq!((window.level(), cover.level()), (19, 26));
    let cover_sync = cover.clone();
    view.set_backdrop_sync_hook(move |progress, dim| cover_sync.set_visual_opacity(progress, dim));
    let visible = CGRect::new(CGPoint::new(0.0, 60.0), CGSize::new(1280.0, 702.0));
    view.set_display_metrics(1.0, cover.update_for_screen(frame, visible));
    let backdrop = backdrop_host(&view);
    let effect = live_backdrop(&backdrop);
    let strip = backdrop_host(&cover.contentView().unwrap());
    let menu_effect = live_backdrop(&strip);
    assert!(effect.maskImage().is_none());
    let notch_mask = menu_effect.maskImage().unwrap();
    assert_eq!(notch_mask.size().height, strip.frame().size.height);
    let top = image_layer(&strip);
    let body = image_layer(&backdrop);
    assert!(top.isHidden() && body.isHidden());
    assert_eq!(top.frame(), frame);
    assert_eq!(body.frame().origin.y, -strip.frame().size.height);
    assert_eq!(body.frame().size, frame.size);
    assert_eq!(strip.frame().size, CGSize::new(1280.0, 44.0));
    assert_eq!(backdrop.frame(), frame);
    assert_eq!(effect.frame(), frame);
    let scrim = backdrop.subviews().lastObject().unwrap();
    assert_eq!(scrim.frame().origin.y, strip.frame().size.height);
    assert_eq!(scrim.frame().size.height, 756.0);
    view.set_display_metrics(2.0, cover.update_for_screen(frame, frame));
    let mask = menu_effect.maskImage().unwrap();
    assert!(!std::ptr::eq(&*mask, &*notch_mask));
    view.set_display_metrics(2.0, cover.update_for_screen(frame, frame));
    assert!(std::ptr::eq(&*mask, &*menu_effect.maskImage().unwrap()));
    assert_eq!(backdrop.frame(), frame);

    let apps: Vec<_> = ["Aster", "Birch"]
        .map(|name| AppEntry {
            path: format!("/pano-test-fixtures/{name}.app"),
            resolved_icon_path: None,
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
    view.set_data(apps, layout, settings.clone());
    view.prepare_for_show();
    view.begin_open_animation(false);
    assert_eq!((backdrop.alphaValue(), strip.alphaValue()), (0.0, 0.0));

    window.setAlphaValue(0.);
    window.setIgnoresMouseEvents(true);
    window.orderBack(None);
    window.display();
    NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.7));
    assert_eq!((backdrop.alphaValue(), strip.alphaValue()), (1.0, 1.0));
    let page_host = view.subviews().objectAtIndex(1);
    let pages = page_host.subviews().objectAtIndex(0);
    let glass = pages.subviews().firstObject();
    let folder_host = view.subviews().objectAtIndex(4);
    let panel = folder_host.subviews().firstObject();
    let check_panel = |expected: GlassStyle| {
        if let Some(class) = objc2::runtime::AnyClass::get(c"NSGlassEffectView") {
            let current = folder_host.subviews().firstObject().unwrap();
            assert!(std::ptr::eq(&*current, panel.as_deref().unwrap()));
            assert!(current.isKindOfClass(class));
            let style: isize = unsafe { objc2::msg_send![&*current, style] };
            assert_eq!(style, expected as isize);
        }
    };
    let label = first_tile_label(&pages);
    let frame_before = label.frame();
    let live_text = check_white_bitmap(&label);
    check_canvas(&view, &strip, BackgroundMode::Live);
    check_panel(GlassStyle::Clear);
    let bitmap = mistkit::thumbnail::from_file(
        std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/AppIcon.png")),
        256,
    )
    .unwrap()
    .into();
    let levels = [bitmap, live_text.clone()];
    let mut previous = -1.0;
    for strength in [0, 30, 65, 100] {
        view.set_background(&[], strength);
        cover.set_background(&[], strength);
        assert_eq!(effect.alphaValue(), menu_effect.alphaValue());
        assert_eq!(effect.alphaValue(), f64::from(strength) / 100.0);
        assert!(effect.alphaValue() > previous);
        previous = effect.alphaValue();
        assert_eq!(backdrop.alphaValue(), 1.0);
        assert!(std::ptr::eq(&*live_text, &*check_white_bitmap(&label)));
        check_panel(GlassStyle::Clear);
    }
    assert_eq!(previous, 1.0);
    view.set_background(&levels, 65);
    cover.set_background(&levels, 65);
    check_canvas(&view, &strip, BackgroundMode::Image);
    check_panel(GlassStyle::Regular);
    let image_text = check_white_bitmap(&label);
    assert!(!std::ptr::eq(&*live_text, &*image_text));
    assert_eq!(frame_before, label.frame());
    let resize = |icon_scale| {
        view.update_settings_only(AppSettings {
            icon_scale,
            ..settings.clone()
        });
    };
    let folder_tile = first_tile(&pages);
    let before = view.snapshot_layout().pages;
    for (percent, expected) in [(75, 34.5), (125, 57.0), (100, 46.0)] {
        resize(percent);
        assert_eq!(tile_icon(&folder_tile).bounds().size.width, expected);
        assert!(std::ptr::eq(&*folder_tile, &*first_tile(&pages)));
        if let Some(glass) = &glass {
            assert_eq!(glass.frame().size.width, expected);
            assert!(std::ptr::eq(
                &**glass,
                &*pages.subviews().firstObject().unwrap()
            ));
        }
        assert_eq!(view.snapshot_layout().pages, before);
        check_panel(GlassStyle::Regular);
    }
    view.finish_icon_scale_preview();
    assert_eq!(frame_before, label.frame());
    assert!(effect.isHidden() && menu_effect.isHidden());
    assert!(!body.isHidden() && !top.isHidden());
    assert_eq!(body.frame().origin.y, -strip.frame().size.height);
    assert_eq!(body.frame().size, top.frame().size);
    let main_contents = unsafe { body.contents() }.unwrap();
    let menu_contents = unsafe { top.contents() }.unwrap();
    assert!(std::ptr::eq(&*main_contents, &*menu_contents));
    for base in [&top, &body] {
        let blend = unsafe { base.superlayer().unwrap().sublayers() }
            .unwrap()
            .objectAtIndex(1);
        assert_eq!(blend.opacity(), 0.65);
        assert_eq!(blend.frame(), base.frame());
        assert!(!blend.isHidden());
    }
    for strength in [0, 100] {
        view.set_background(&levels, strength);
        cover.set_background(&levels, strength);
        let expected = &levels[usize::from(strength == 100)];
        for base in [&top, &body] {
            let active = unsafe { Retained::cast_unchecked::<CGImage>(base.contents().unwrap()) };
            assert!(std::ptr::eq(&*active, &**expected));
        }
        assert!(std::ptr::eq(&*image_text, &*check_white_bitmap(&label)));
        check_panel(GlassStyle::Regular);
    }
    view.set_background(&[], 65);
    cover.set_background(&[], 65);
    check_canvas(&view, &strip, BackgroundMode::Live);
    check_panel(GlassStyle::Clear);
    let restored_text = check_white_bitmap(&label);
    assert!(std::ptr::eq(&*live_text, &*restored_text));
    assert!(std::ptr::eq(&*label, &*first_tile_label(&pages)));
    assert_eq!(frame_before, label.frame());
    if let Some(glass) = glass {
        let restored_glass = pages.subviews().firstObject().unwrap();
        assert!(std::ptr::eq(&*glass, &*restored_glass));
    }
    assert!(unsafe { body.contents().is_none() && top.contents().is_none() });
    assert!(top.isHidden() && body.isHidden() && !menu_effect.isHidden());
    assert!(std::ptr::eq(&*effect, &*live_backdrop(&backdrop)));
    assert!(std::ptr::eq(
        &*page_host,
        &*view.subviews().objectAtIndex(1)
    ));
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
    let jiggling = |layer: &CALayer| {
        layer
            .animationKeys()
            .is_some_and(|keys| keys.containsObject(&NSString::from_str("pano.jiggle")))
    };
    view.mouseDown(&mouse_event(NSEventType::LeftMouseDown, first_icon_x));
    NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.65));
    view.mouseUp(&mouse_event(NSEventType::LeftMouseUp, first_icon_x));
    assert!(jiggling(&folder_tile));
    for percent in [125, 75, 100] {
        resize(percent);
        assert!(jiggling(&folder_tile));
        if let Some(glass) = pages.subviews().firstObject() {
            assert!(jiggling(&glass.layer().unwrap()));
            assert_eq!(glass.frame().size, tile_icon(&folder_tile).bounds().size);
        }
    }
    view.finish_icon_scale_preview();
    view.keyDown(&key_event(&window, "\u{1b}", 53));
    assert!(!jiggling(&folder_tile));
    // Both folder members match. Click Birch while Aster is the default selection.
    view.keyDown(&key_event(&window, "r", 15));
    resize(125);
    let chrome = view.subviews().objectAtIndex(3).layer().unwrap();
    let results = unsafe { chrome.sublayers() }.unwrap().objectAtIndex(0);
    let result = unsafe { results.sublayers() }.unwrap().objectAtIndex(0);
    assert_eq!(tile_icon(&result).bounds().size.width, 65.0);
    view.finish_icon_scale_preview();
    CATransaction::flush();
    let editor = window
        .firstResponder()
        .unwrap()
        .downcast::<NSTextView>()
        .unwrap();
    check_white_text(&editor.textColor().unwrap());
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
    resize(75);
    if let Some(panel) = &panel {
        let content: Retained<NSView> = unsafe { objc2::msg_send![&**panel, contentView] };
        let scroll = unsafe { content.layer().unwrap().sublayers() }
            .unwrap()
            .objectAtIndex(0);
        let app = unsafe { scroll.sublayers() }.unwrap().objectAtIndex(1);
        assert_eq!(tile_icon(&app).bounds().size.width, 39.0);
    }
    check_panel(GlassStyle::Clear);
    resize(100);
    view.finish_icon_scale_preview();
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
        resolved_icon_path: None,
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
    let icon = tile_icon(&first_tile(&pages));
    let image_width = || {
        let image = unsafe { Retained::cast_unchecked::<CGImage>(icon.contents().unwrap()) };
        CGImage::width(Some(&image))
    };
    view.update_settings_only(AppSettings {
        icon_scale: 75,
        ..settings.clone()
    });
    view.finish_icon_scale_preview();
    view.update_settings_only(AppSettings {
        icon_scale: 120,
        ..settings.clone()
    });
    NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.05));
    assert_eq!(image_width(), 104);
    for (percent, side) in [(125, 65.0), (75, 39.0), (100, 52.0)] {
        let previous = image_width();
        view.update_settings_only(AppSettings {
            icon_scale: percent,
            ..settings.clone()
        });
        assert_eq!(icon.bounds().size.width, side);
        view.finish_icon_scale_preview();
        assert_eq!(image_width(), previous);
        let expected = (side * 2.0) as usize;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
        while image_width() != expected && std::time::Instant::now() < deadline {
            NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.02));
        }
        assert_eq!(image_width(), expected);
    }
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
    view.begin_close_animation(|| {});
    NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.7));
    assert_eq!((backdrop.alphaValue(), strip.alphaValue()), (0.0, 0.0));
    window.orderOut(None);
    println!("Full-screen blur, feathered menu, image crop and synchronized fades passed");
    println!("Animated grid and stale action checks passed");
}
