use super::*;
use crate::platform::pasteboard::cgimage_to_rgba;

fn display(id: u32, x: f64, color: [u8; 4]) -> SharedOverlayState {
    let frame = Rect::new(x, 0.0, 32.0, 24.0);
    let pixels = RgbaBuffer::from_rgba(32, 24, color.repeat(32 * 24)).unwrap();
    let capture = DisplayCapture {
        display_id: id,
        cg_bounds: frame,
        pixel_width: 32,
        pixel_height: 24,
        backing_scale: 1.0,
        image: rgba_to_cgimage(&pixels, None).unwrap(),
    };
    SharedOverlayState::new(
        &capture,
        frame,
        Vec::new(),
        OverlayInitialMode::Snapshot,
        true,
    )
}

#[test]
fn passive_hover_preserves_the_explicit_display_for_all_image_shortcuts() {
    let mut a = display(1, -32.0, [255, 0, 0, 255]);
    let mut b = display(2, 0.0, [0, 0, 255, 255]);
    a.selection = Some(Rect::new(1.0, 1.0, 10.0, 8.0));
    b.snap_candidates.push(SnapCandidate {
        window_id: 44,
        label: "Window B".into(),
        local_rect: Rect::new(2.0, 1.0, 18.0, 14.0),
    });
    b.initialize_cursor(Point::new(6.0, 17.0));
    let export = |a: &SharedOverlayState, b: &SharedOverlayState, key, pointer, size, color| {
        let active = [a, b]
            .into_iter()
            .max_by_key(|s| s.keyboard_focus(s.display_id == key, pointer))
            .unwrap();
        for verb in [ExportVerb::Copy, ExportVerb::Save, ExportVerb::Pin] {
            let image = match active.export_action(verb) {
                OverlayAction::Copy(image)
                | OverlayAction::Save(image)
                | OverlayAction::Pin { image, .. } => image,
                _ => panic!("missing exported image"),
            };
            let rgba = cgimage_to_rgba(&image).unwrap();
            assert_eq!((rgba.width, rgba.height), size);
            assert_eq!(rgba.get_rgb(0, 0), color);
        }
    };
    let red = Rgb8::new(255, 0, 0);
    let blue = Rgb8::new(0, 0, 255);
    export(&a, &b, 1, 2, (10, 8), red);
    // Even if AppKit temporarily makes the empty screen key, the selection wins.
    export(&a, &b, 2, 2, (10, 8), red);
    b.selection = Some(Rect::new(2.0, 2.0, 7.0, 5.0));
    export(&a, &b, 2, 1, (7, 5), blue);
    export(&a, &b, 1, 2, (10, 8), red);
    a.selection = None;
    b.selection = None;
    export(&a, &b, 1, 2, (18, 14), blue);
}

#[test]
fn replacing_a_picker_and_starting_a_live_crop_protect_document_state() {
    let mut state = display(1, 0.0, [128, 128, 128, 255]);
    assert!(!state.needs_discard_confirmation(true));
    state.selection = Some(state.display_local_bounds);
    assert!(state.needs_discard_confirmation(true));
    assert!(!state.needs_discard_confirmation(false));
    state.active_text_origin_rel = Some(Point::new(2.0, 4.0));
    assert!(state.needs_discard_confirmation(false));
    state.active_text_origin_rel = None;
    state.doc.push(AnnotationItem {
        id: 0,
        color: RgbaColor::RED,
        stroke_width: 1.0,
        kind: AnnotationKind::Redact {
            style: RedactStyle::Mosaic,
            bounds: Rect::new(1.0, 2.0, 8.0, 6.0),
            points: Vec::new(),
            brush_radius: 4.0,
            intensity: 8,
        },
    });
    assert!(state.needs_discard_confirmation(false));
    assert!(state.doc.undo());
    assert!(state.needs_discard_confirmation(false));
    assert!(state.doc.redo());
}

#[test]
fn retaking_an_unedited_scroll_does_not_prompt_but_annotations_are_protected() {
    let mut state = display(1, 0., [0, 0, 0, 255]);
    state.selection = Some(state.display_local_bounds);
    state.review = Some(Review {
        pin_rect: state.display_local_bounds,
        native_scale: 1.,
        slice: state.display_local_bounds,
    });
    assert!(!state.needs_discard_confirmation(true));
    state.active_text_origin_rel = Some(Point::new(3., 4.));
    assert!(state.needs_discard_confirmation(true));
}
