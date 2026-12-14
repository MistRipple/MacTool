use super::*;
use crate::core::settings::ExportImageFormat;
use crate::platform::pasteboard::{
    cgimage_to_rgba, decode_cgimage_from_bytes, display_p3_colorspace, encode_cgimage,
    save_cgimage_to_new_path,
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGImageAlphaInfo,
    CGImageByteOrderInfo, CGImageComponentInfo, kCGColorSpaceExtendedLinearDisplayP3,
};

const W: usize = 96;
const H: usize = 48;

fn canvas() -> Rect {
    Rect::new(0.0, 0.0, W as f64, H as f64)
}

fn state_with_image(image: CFRetained<CGImage>) -> SharedOverlayState {
    let capture = DisplayCapture {
        display_id: 1,
        cg_bounds: canvas(),
        pixel_width: W,
        pixel_height: H,
        backing_scale: 1.0,
        image,
    };
    let mut state = SharedOverlayState::new(
        &capture,
        canvas(),
        vec![],
        OverlayInitialMode::Snapshot,
        true,
    );
    state.selection = Some(canvas());
    state
}

fn mark(kind: AnnotationKind, color: RgbaColor) -> AnnotationItem {
    AnnotationItem {
        id: 0,
        kind,
        color,
        stroke_width: 4.0,
    }
}

fn stroke(x: f64, color: RgbaColor) -> AnnotationItem {
    mark(
        AnnotationKind::Freehand {
            points: vec![Point::new(x, 8.0), Point::new(x, 40.0)],
        },
        color,
    )
}

fn filter(style: RedactStyle, brush: bool) -> AnnotationItem {
    mark(
        AnnotationKind::Redact {
            style,
            intensity: 10,
            bounds: Rect::new(3.0, 4.0, 80.0, 39.0),
            brush_radius: 21.0,
            points: if brush {
                vec![Point::new(15.0, 24.0), Point::new(68.0, 24.0)]
            } else {
                vec![]
            },
        },
        RgbaColor::WHITE,
    )
}

fn preview(state: &mut SharedOverlayState) -> RgbaBuffer {
    state.refresh_preview_if_needed();
    let cs = display_p3_colorspace();
    let ctx = unsafe {
        CGBitmapContextCreate(
            std::ptr::null_mut(),
            W,
            H,
            8,
            W * 4,
            Some(&cs),
            CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0,
        )
    }
    .unwrap();
    CGContext::translate_ctm(Some(&ctx), 0.0, H as f64);
    CGContext::scale_ctm(Some(&ctx), 1.0, -1.0);
    draw_selection_annotations(&ctx, state, canvas(), None);
    cgimage_to_rgba(&CGBitmapContextCreateImage(Some(&ctx)).unwrap()).unwrap()
}

#[test]
fn filters_cover_prior_text_and_strokes_across_preview_ocr_and_reediting() {
    for style in [RedactStyle::Mosaic, RedactStyle::Blur] {
        for brush in [false, true] {
            let black = [0, 0, 0, 255].repeat(W * H);
            let input = RgbaBuffer::from_rgba(W as u32, H as u32, black).unwrap();
            let mut state = state_with_image(rgba_to_cgimage(&input, None).unwrap());
            state.doc.push(mark(
                AnnotationKind::Text {
                    origin: Point::new(4.0, 12.0),
                    text: "SECRET".into(),
                    font_size: 17.0,
                    measured_size: (75.0, 28.0),
                },
                RgbaColor::WHITE,
            ));
            state.doc.push(stroke(12.0, RgbaColor::RED));
            let before = state.render_crop(canvas()).unwrap();
            let live = render_live_redact_preview(
                &state.source_image,
                canvas(),
                canvas(),
                1.0,
                state.doc.items(),
                style,
                10,
            )
            .unwrap();
            let live_expected =
                render_live_redact_preview(&before, canvas(), canvas(), 1.0, &[], style, 10)
                    .unwrap();
            assert_eq!(
                cgimage_to_rgba(&live).unwrap().data,
                cgimage_to_rgba(&live_expected).unwrap().data
            );
            let filtered = filter(style, brush);
            let later = stroke(46.0, RgbaColor::GREEN);
            let expected =
                render_annotated_crop(&before, canvas(), 1.0, &[filtered.clone(), later.clone()])
                    .unwrap();
            let expected = cgimage_to_rgba(&expected).unwrap();
            let id = state.doc.push(filtered);
            state.doc.push(later);
            state.invalidate_preview();
            let pixels = preview(&mut state);
            assert_eq!(pixels.data, expected.data, "{style:?} brush={brush}");
            assert_ne!(
                pixels.get_rgb(12, 30),
                cgimage_to_rgba(&before).unwrap().get_rgb(12, 30)
            );
            assert!(pixels.get_rgb(46, 30).g > 150);
            // All export actions and overlay OCR take their image from render_crop.
            let ocr_image = state.render_crop(canvas()).unwrap();
            let worker_png = encode_cgimage(&ocr_image, ExportImageFormat::Png, 1.0).unwrap();
            let worker_image = decode_cgimage_from_bytes(&worker_png).unwrap();
            assert_eq!(pixels.data, cgimage_to_rgba(&worker_image).unwrap().data);
            let OverlayAction::Save(export) = state.export_action(ExportVerb::Save) else {
                panic!("expected image")
            };
            assert_eq!(pixels.data, cgimage_to_rgba(&export).unwrap().data);

            let previous = state.doc.get_by_id(id).unwrap().clone();
            let mut moved = previous.clone();
            moved.translate(70.0, 0.0);
            state.doc.commit_modify(id, previous, moved);
            state.invalidate_preview();
            let edited = preview(&mut state);
            assert_ne!(edited.data, pixels.data);
            assert_eq!(
                edited.data,
                cgimage_to_rgba(&state.render_crop(canvas()).unwrap())
                    .unwrap()
                    .data
            );
            assert!(state.doc.undo());
            state.invalidate_preview();
            assert_eq!(preview(&mut state).data, pixels.data);
            assert!(state.doc.redo());
            state.invalidate_preview();
            assert_eq!(preview(&mut state).data, edited.data);
        }
    }
}

#[test]
fn spotlight_outline_obeys_filter_order_while_the_veil_is_shared() {
    let black = RgbaBuffer::from_rgba(W as u32, H as u32, [0, 0, 0, 255].repeat(W * H)).unwrap();
    let source = rgba_to_cgimage(&black, None).unwrap();
    let spot = mark(
        AnnotationKind::Spotlight {
            shape: SpotlightShape::Rect,
            rect: Rect::new(10.0, 10.0, 50.0, 24.0),
            dim_opacity: 0.5,
        },
        RgbaColor::WHITE,
    );
    let blur = filter(RedactStyle::Blur, false);
    let rim = |items: &[AnnotationItem]| {
        let image = render_annotated_crop(&source, canvas(), 1.0, items).unwrap();
        cgimage_to_rgba(&image).unwrap().get_rgb(35, 10).r
    };
    assert!(rim(&[spot.clone(), blur.clone()]) < rim(&[blur, spot]));
}

fn float_context(data: *mut std::ffi::c_void) -> CFRetained<CGContext> {
    let cs =
        CGColorSpace::with_name(Some(unsafe { kCGColorSpaceExtendedLinearDisplayP3 })).unwrap();
    unsafe {
        CGBitmapContextCreate(
            data,
            W,
            H,
            32,
            W * 16,
            Some(&cs),
            CGImageAlphaInfo::PremultipliedLast.0
                | CGImageComponentInfo::Float.0
                | CGImageByteOrderInfo::Order32Little.0,
        )
    }
    .unwrap()
}

fn float_pixels(image: &CGImage) -> Vec<f32> {
    let mut out = vec![0.0f32; W * H * 4];
    let ctx = float_context(out.as_mut_ptr().cast());
    CGContext::draw_image(
        Some(&ctx),
        CGRect::new(CGPoint::ZERO, CGSize::new(W as f64, H as f64)),
        Some(image),
    );
    drop(ctx);
    out
}

fn hdr_state() -> SharedOverlayState {
    let mut source = vec![1.0f32; W * H * 4];
    for (i, pixel) in source.chunks_exact_mut(4).enumerate() {
        let level = if i % W < 50 { 2.0 } else { 8.0 };
        pixel.copy_from_slice(&[level, level, level, 1.0]);
    }
    let ctx = float_context(source.as_mut_ptr().cast());
    let mut image = CGBitmapContextCreateImage(Some(&ctx)).unwrap();
    // Captured images can carry explicit headroom. Earlier systems have no
    // such metadata or automatic tone mapping, and exercise the untagged path.
    let tag = unsafe {
        libc::dlsym(
            libc::RTLD_DEFAULT,
            c"CGImageCreateCopyWithContentHeadroom".as_ptr(),
        )
    };
    if !tag.is_null() {
        let tag: unsafe extern "C" fn(f32, &CGImage) -> *mut CGImage =
            unsafe { std::mem::transmute(tag) };
        let tagged = std::ptr::NonNull::new(unsafe { tag(8.0, &image) }).unwrap();
        image = unsafe { CFRetained::from_raw(tagged) };
    }
    state_with_image(image)
}

#[test]
fn tagged_highlights_survive_annotations_and_filters() {
    check_extended_highlights(None);
}

#[test]
fn extended_highlights_survive_png_export() {
    check_extended_highlights(Some(ExportImageFormat::Png));
}

#[test]
fn extended_highlights_survive_jpeg_export() {
    check_extended_highlights(Some(ExportImageFormat::Jpeg));
}

fn check_extended_highlights(format: Option<ExportImageFormat>) {
    let mut state = hdr_state();
    let stage = mistkit::filesystem::Stage::new(&std::env::temp_dir()).unwrap();
    let path = stage.path();
    for edits in 0..=3 {
        match edits {
            1 => {
                state.doc.push(stroke(22.0, RgbaColor::GREEN));
            }
            2 => {
                state.doc.push(filter(RedactStyle::Mosaic, false));
            }
            3 => {
                state.doc.push(filter(RedactStyle::Blur, true));
            }
            _ => {}
        }
        state.invalidate_preview();
        let OverlayAction::Save(export) = state.export_action(ExportVerb::Save) else {
            panic!("expected image")
        };
        let sample = |pixels: &[f32], x, y| pixels[(y * W + x) * 4];
        let rendered = float_pixels(&export);
        let levels = [sample(&rendered, 3, 1), sample(&rendered, 94, 45)];
        assert!(
            (levels[0] - 2.0).abs() < 0.01 && (levels[1] - 8.0).abs() < 0.02,
            "{edits} edits before encoding: expected [2, 8], got {levels:?}"
        );
        if edits == 1 {
            assert!(sample(&rendered, 22, 22) < 1.0);
        }
        if edits >= 2 {
            assert!(sample(&rendered, 66, 25) > 4.0);
        }
        if edits > 0 {
            state.refresh_preview_if_needed();
            let mut displayed = vec![0.0f32; W * H * 4];
            let preview_ctx = float_context(displayed.as_mut_ptr().cast());
            CGContext::translate_ctm(Some(&preview_ctx), 0.0, H as f64);
            CGContext::scale_ctm(Some(&preview_ctx), 1.0, -1.0);
            draw_selection_annotations(&preview_ctx, &state, canvas(), None);
            drop(preview_ctx);
            assert_eq!(displayed, rendered);
        }
        if let Some(format) = format {
            let file = path.join(format!("{edits}.{}", format.extension()));
            save_cgimage_to_new_path(&export, &file, format, 1.0).unwrap();
            let decoded = decode_cgimage_from_bytes(&std::fs::read(&file).unwrap()).unwrap();
            let output = float_pixels(&decoded);
            let tolerance = match format {
                ExportImageFormat::Png => 0.02,
                ExportImageFormat::Jpeg => 0.10,
            };
            let levels = [sample(&output, 3, 1), sample(&output, 94, 45)];
            assert!(
                (levels[0] - 2.0).abs() < tolerance && (levels[1] - 8.0).abs() < tolerance * 3.5,
                "{edits} edits, {format:?}: expected [2, 8], got {levels:?}, depth={}, pq={}, source_hdr={}",
                CGImage::bits_per_component(Some(&decoded)),
                CGImage::color_space(Some(&decoded)).is_some_and(|cs| cs.is_pq_based()),
                crate::platform::pasteboard::is_hdr_image(&export)
            );
            if edits >= 2 {
                assert!(sample(&output, 66, 25) > 4.0);
            }
        }
    }
}

#[test]
fn sdr_headroom_extended_capture_exports_as_bright_8bit_p3_not_dimmed_pq() {
    let tag = unsafe {
        libc::dlsym(
            libc::RTLD_DEFAULT,
            c"CGImageCreateCopyWithContentHeadroom".as_ptr(),
        )
    };
    if tag.is_null() {
        return;
    }
    let tag: unsafe extern "C" fn(f32, &CGImage) -> *mut CGImage =
        unsafe { std::mem::transmute(tag) };

    // Simulate what ScreenCaptureKit returns on an SDR display (maxEDR == 1.0) under HDR config:
    // extended-range float/16-bit image with pure SDR white (1.0) and contentHeadroom == 1.0.
    let mut source = vec![1.0f32; W * H * 4];
    let ctx = float_context(source.as_mut_ptr().cast());
    let base = CGBitmapContextCreateImage(Some(&ctx)).unwrap();
    let tagged = std::ptr::NonNull::new(unsafe { tag(1.0, &base) }).unwrap();
    let sdr_tagged = unsafe { CFRetained::from_raw(tagged) };

    assert!(
        !crate::platform::pasteboard::is_hdr_image(&sdr_tagged),
        "headroom == 1.0 extended capture must be treated as SDR, not PQ HDR"
    );

    let png = encode_cgimage(&sdr_tagged, ExportImageFormat::Png, 1.0).unwrap();
    let decoded = decode_cgimage_from_bytes(&png).unwrap();
    assert_eq!(CGImage::bits_per_component(Some(&decoded)), 8);
    assert!(
        !CGImage::color_space(Some(&decoded)).is_some_and(|cs| cs.is_pq_based()),
        "SDR capture must never be encoded as ITUR_2100_PQ"
    );
    let rgba = cgimage_to_rgba(&decoded).unwrap();
    let px = rgba.get_rgb(10, 10);
    assert!(
        px.r >= 253 && px.g >= 253 && px.b >= 253,
        "SDR white must remain full brightness 255, got {px:?}"
    );
}

#[test]
fn scroll_preview_matches_full_export_across_redaction_boundaries() {
    let data = (0..W * H)
        .flat_map(|i| [(i * 11) as u8, (i * 37) as u8, (i / 7) as u8, 255])
        .collect();
    let input = RgbaBuffer::from_rgba(W as u32, H as u32, data).unwrap();
    for style in [RedactStyle::Mosaic, RedactStyle::Blur] {
        for brush in [true, false] {
            let mut state = state_with_image(rgba_to_cgimage(&input, None).unwrap());
            state.doc.push(stroke(20., RgbaColor::RED));
            state.doc.push(filter(style, brush));
            state.doc.push(stroke(42., RgbaColor::WHITE));
            let exported = cgimage_to_rgba(&state.render_crop(canvas()).unwrap()).unwrap();
            for y in [0, 16, 32] {
                let slice = Rect::new(0., y as f64, W as f64, 16.);
                state.review = Some(Review {
                    pin_rect: canvas(),
                    native_scale: 1.,
                    slice,
                });
                let shown = preview(&mut state);
                let (rect, image) = state.cached_annotated_preview.as_ref().unwrap();
                assert_eq!(rect, &slice);
                assert_eq!(CGImage::height(Some(image)), 16);
                let rows = 4 * W * y..4 * W * (y + 16);
                assert!(
                    shown.data[rows.clone()] == exported.data[rows],
                    "preview mismatch at y={y}, {style:?}, brush={brush}"
                );
            }
        }
    }
}
