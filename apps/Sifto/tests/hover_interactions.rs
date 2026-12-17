//! Exercise native tracking without posting events to the user's desktop.
use objc2::MainThreadMarker;
use objc2::rc::{Retained, autoreleasepool};
use objc2_app_kit::{
    NSApplication, NSEvent, NSEventModifierFlags, NSEventType, NSTextField, NSTrackingAreaOptions,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGColor;
use objc2_foundation::NSString;
use sifto::core::{
    model::{FileCategory, FileTarget},
    query::{DisplayRowData, HitRef},
};
use sifto::ui::{SiftoNavRow, SiftoResultList, SiftoResultRow};

fn tracking_event(kind: NSEventType) -> Retained<NSEvent> {
    // No custom userData pointer or window is attached to these local events.
    unsafe {
        NSEvent::enterExitEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_trackingNumber_userData(
            kind, CGPoint::ZERO, NSEventModifierFlags::empty(), 0.0, 0, None, 0, 0, std::ptr::null_mut(),
        )
    }.expect("AppKit tracking event")
}

fn check_highlights(list: &SiftoResultList, mtm: MainThreadMarker) {
    let make_row = |index: usize| {
        let name = format!("item-{index}.txt");
        let data = DisplayRowData {
            target: FileTarget {
                volume: "test".into(),
                path: name.clone().into(),
                id: Default::default(),
                dataless: false,
                symlink: false,
            },
            hit: HitRef {
                revision: 1,
                volume_idx: 0,
                score: 0,
                node_id: index as u32,
            },
            full_path: name.clone().into(),
            name,
            parent_display: String::new(),
            volume_name: "test".into(),
            online: true,
            is_dir: false,
            is_dataless: false,
            category: FileCategory::Document,
            ext: Some("txt".into()),
            size: 0,
            mtime: 0,
            highlight_ranges: vec![],
        };
        let frame = CGRect::new(
            CGPoint::new(6., 4. + 48. * index as f64),
            CGSize::new(548., 47.),
        );
        let row = SiftoResultRow::new(frame, index, data, true, index == 0, mtm);
        list.addSubview(&row);
        row
    };
    let rows: Vec<_> = (0..6).map(make_row).collect();
    let has_background = |row: &SiftoResultRow| {
        CGColor::alpha(row.layer().unwrap().backgroundColor().as_deref()) > 0.
    };
    // Simulate a stationary cursor passing over rows as the viewport moves.
    // Only the selected item and the current hover may have a background.
    for hovered in [Some(1), Some(2), Some(4), Some(3), Some(0), None] {
        list.set_hovered_row(hovered.map(|i: usize| rows[i].clone()));
        for (i, row) in rows.iter().enumerate() {
            assert_eq!(row.layer().unwrap().borderWidth() > 0., i == 0);
            assert_eq!(has_background(row), i == 0 || hovered == Some(i));
        }
    }
    // Virtualization can replace a view at the same index.
    list.set_hovered_row(Some(rows[1].clone()));
    rows[1].removeFromSuperview();
    let replacement = make_row(1);
    list.set_hovered_row(Some(replacement.clone()));
    assert!(!has_background(&rows[1]));
    assert!(has_background(&replacement));
    list.set_hovered_row(None);
    assert!(!has_background(&replacement));
}

fn main() {
    let mtm = MainThreadMarker::new().expect("AppKit main thread");
    autoreleasepool(|_| {
        let _app = NSApplication::sharedApplication(mtm);
        let enter = tracking_event(NSEventType::MouseEntered);
        let exit = tracking_event(NSEventType::MouseExited);
        let frame = CGRect::new(CGPoint::ZERO, CGSize::new(196.0, 30.0));
        for selected in [false, true] {
            let count = NSTextField::labelWithString(&NSString::from_str("…"), mtm);
            let row = SiftoNavRow::new(frame, selected, Some(count.clone()), mtm);
            assert_eq!(count.isHidden(), !selected);
            row.mouseEntered(&enter);
            assert!(!count.isHidden());
            row.set_count(Some(0));
            assert_eq!(count.stringValue().to_string(), "0");
            row.mouseExited(&exit);
            assert_eq!(count.isHidden(), !selected);
            // A late reply must not reveal a row after the pointer has left.
            row.set_count(Some(17));
            assert_eq!(count.isHidden(), !selected);
            row.mouseEntered(&enter);
            assert!(!count.isHidden());
            assert_eq!(count.stringValue().to_string(), "17");
            row.sync_hover(None);
            assert_eq!(count.isHidden(), !selected);
        }
        let list = SiftoResultList::new(frame, mtm);
        check_highlights(&list, mtm);
        for height in [48., 2400., 48000., 96.] {
            list.setFrameSize(CGSize::new(560., height));
            list.updateTrackingAreas();
            let areas = list.trackingAreas();
            assert_eq!(areas.len(), 1);
            assert!(areas.objectAtIndex(0).options().contains(
                NSTrackingAreaOptions::InVisibleRect | NSTrackingAreaOptions::MouseMoved
            ));
        }
    });
}
