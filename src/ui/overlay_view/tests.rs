use super::*;
use crate::platform::pasteboard::cgimage_to_rgba;

fn overlay(scale: u32) -> SharedOverlayState {
    let screen = Rect::new(-64.0, 20.0, 64.0, 56.0);
    let mut pixels = RgbaBuffer::new(64 * scale, 56 * scale);
    for (i, pixel) in pixels.data.chunks_exact_mut(4).enumerate() {
        let x = i as u32 % pixels.width;
        let y = i as u32 / pixels.width;
        pixel.copy_from_slice(&[((x + y) % 2 * 255) as u8, x as u8, y as u8, 255]);
    }
    let capture = DisplayCapture {
        display_id: 17,
        cg_bounds: Rect::new(-64.0, 0.0, 64.0, 56.0),
        pixel_width: pixels.width as usize,
        pixel_height: pixels.height as usize,
        backing_scale: scale as f64,
        image: rgba_to_cgimage(&pixels, None).unwrap(),
    };
    SharedOverlayState::new(
        &capture,
        screen,
        Vec::new(),
        OverlayInitialMode::Snapshot,
        true,
    )
}

#[test]
fn stationary_pointer_initializes_only_its_display_and_snaps_before_first_key() {
    let mut state = overlay(2);
    let window = Rect::new(5.0, 9.0, 20.0, 12.0);
    state.snap_candidates.push(SnapCandidate {
        window_id: 1,
        label: "Fixture".into(),
        local_rect: window,
    });
    state.initialize_cursor(Point::new(0.0, 65.0));
    assert!(!state.mouse_inside);
    state.initialize_cursor(Point::new(-55.0, 65.0));
    assert!(state.mouse_inside);
    assert_eq!(state.cursor, Point::new(9.0, 11.0));
    assert_eq!(state.capture_rect(), window);
    let result = copied(&state);
    assert_eq!((result.width, result.height), (40, 24));
}

#[test]
fn sparse_freehand_events_redact_the_entire_stroke() {
    let mut state = overlay(2);
    state.selection = Some(state.display_local_bounds);
    let before = copied(&state);
    for style in [RedactStyle::Mosaic, RedactStyle::Blur] {
        state.doc.clear();
        let item = AnnotationItem {
            id: 0,
            color: RgbaColor::RED,
            stroke_width: 2.0,
            kind: AnnotationKind::Redact {
                style,
                points: vec![Point::new(4.0, 5.0), Point::new(55.0, 40.0)],
                bounds: Rect::new(4.0, 5.0, 51.0, 35.0),
                brush_radius: 4.0,
                intensity: 8,
            },
        };
        assert!(item.hit_test(Point::new(29.5, 22.5)));
        state.doc.push(item);
        let result = copied(&state);
        for x in 10..105 {
            let y = (10.0 + f64::from(x - 8) * 35.0 / 51.0).round() as i32;
            assert_ne!(
                result.get_rgb(x, y).r,
                before.get_rgb(x, y).r,
                "{style:?} at {x},{y}"
            );
            assert_eq!(result.get_rgb(x, y + 15), before.get_rgb(x, y + 15));
        }
    }
}

#[test]
fn color_sampling_converts_to_the_requested_profile_and_uses_straight_rgb() {
    use crate::platform::pasteboard::sample_cgimage_pixel;
    let p3 = loupe_color_space(ColorFormat::DisplayP3).unwrap();
    let pixels = RgbaBuffer::from_rgba(
        4,
        1,
        vec![
            200, 90, 100, 255, 64, 32, 16, 128, 0, 0, 0, 0, 125, 57, 91, 255,
        ],
    )
    .unwrap();
    let image = rgba_to_cgimage(&pixels, Some(&p3)).unwrap();
    let mut state = overlay(1);
    state.source_image = image.clone();
    state.cursor = Point::new(0.0, 0.0);
    let (_, _, srgb, _) = state.sample_cursor_color().unwrap();
    assert!(srgb.r > 210 && srgb.g < 87, "{srgb:?}");
    assert_eq!(Some(srgb), sample_cgimage_pixel(&image, 0, 0));
    for format in [ColorFormat::Rgb, ColorFormat::Hsl] {
        state.color_format = format;
        assert_eq!(state.sample_cursor_color().unwrap().2, srgb);
    }
    state.color_format = ColorFormat::DisplayP3;
    assert_eq!(
        state.sample_cursor_color().unwrap().2,
        Rgb8::new(200, 90, 100)
    );
    state.cursor.x = 1.0;
    assert_eq!(
        state.sample_cursor_color().unwrap().2,
        Rgb8::new(128, 64, 32)
    );
    state.cursor.x = 2.0;
    assert!(state.sample_cursor_color().is_none());
    state.cursor.x = 4.0;
    assert_eq!(
        state.sample_cursor_color().unwrap().2,
        Rgb8::new(125, 57, 91)
    );
}

#[test]
fn save_policies_preserve_existing_files_and_encode_openable_images() {
    use crate::core::settings::ExportImageFormat::{Jpeg, Png};
    use crate::platform::pasteboard::{
        decode_cgimage_from_bytes, save_cgimage_to_new_path, save_cgimage_to_path,
        save_timestamped_cgimage,
    };
    use std::fs;
    let dir = std::env::temp_dir().join(format!(
        "capo-save-fixture-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&dir).unwrap();
    let original = overlay(1).source_image;
    let exact = dir.join("existing.jpg");
    fs::write(&exact, b"prior content").unwrap();
    assert!(save_cgimage_to_new_path(&original, &exact, Jpeg, 0.9).is_err());
    assert_eq!(fs::read(&exact).unwrap(), b"prior content");
    save_cgimage_to_path(&original, &exact, Jpeg, 0.9).unwrap();
    let jpeg = decode_cgimage_from_bytes(&fs::read(&exact).unwrap()).unwrap();
    assert_eq!(CGImage::width(Some(&jpeg)), 64);
    let mut paths = std::thread::scope(|s| {
        let workers: Vec<_> = (0..4)
            .map(|_| {
                s.spawn(|| {
                    save_timestamped_cgimage(&overlay(1).source_image, &dir, "Fixture", Png, 1.0)
                        .unwrap()
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|w| w.join().unwrap())
            .collect::<Vec<_>>()
    });
    paths.sort();
    paths.dedup();
    assert_eq!(paths.len(), 4);
    for path in &paths {
        let png = decode_cgimage_from_bytes(&fs::read(path).unwrap()).unwrap();
        assert_eq!(
            cgimage_to_rgba(&png).unwrap().data,
            cgimage_to_rgba(&original).unwrap().data
        );
        fs::remove_file(path).unwrap();
    }
    fs::remove_file(exact).unwrap();
    fs::remove_dir(dir).unwrap();
}

fn copied(state: &SharedOverlayState) -> RgbaBuffer {
    let OverlayAction::Copy(image) = state.export_action(ExportVerb::Copy) else {
        panic!("copy did not produce an image")
    };
    cgimage_to_rgba(&image).unwrap()
}

#[test]
fn highlight_drives_copy_save_pin_and_region_handoffs() {
    let mut state = overlay(2);
    let window = Rect::new(9.0, 12.0, 30.0, 14.0);
    let locked = Rect::new(2.0, 4.0, 9.0, 6.0);
    let source = cgimage_to_rgba(&state.source_image).unwrap();
    let bounds = state.display_local_bounds;
    for (hover, selection, expected) in [
        (None, None, bounds),
        (Some(window), None, window),
        (Some(bounds), None, bounds),
        (Some(window), Some(locked), locked),
    ] {
        state.hovered_snap = hover.map(|r| (r, None));
        state.selection = selection;
        assert_eq!(state.highlighted_rect(), selection.or(hover));
        let (x, y, w, h) = expected.to_pixel_rect(state.backing_scale);
        let region = source.crop(x, y, w, h);
        let global = display_flipped_rect_to_global_appkit(expected, state.screen_appkit_frame);
        for verb in [ExportVerb::Copy, ExportVerb::Save, ExportVerb::Pin] {
            let image = match state.export_action(verb) {
                OverlayAction::Copy(image) | OverlayAction::Save(image) => image,
                OverlayAction::Pin {
                    image,
                    global_appkit_rect,
                    backing_scale,
                } => {
                    assert_eq!(global_appkit_rect, global);
                    assert_eq!(backing_scale, 2.0);
                    image
                }
                _ => panic!("missing image"),
            };
            let pixels = cgimage_to_rgba(&image).unwrap();
            assert_eq!((pixels.width, pixels.height), (w, h));
            assert_eq!(pixels.data, region.data);
        }
        for scroll in [false, true] {
            match (scroll, state.mode_handoff(scroll)) {
                (
                    true,
                    OverlayAction::StartScrollCapture {
                        display_id,
                        local_rect,
                        global_appkit_rect,
                        backing_scale,
                    },
                )
                | (
                    false,
                    OverlayAction::StartRecording {
                        display_id,
                        local_rect,
                        global_appkit_rect,
                        backing_scale,
                    },
                ) => {
                    assert_eq!(
                        (display_id, local_rect, global_appkit_rect, backing_scale),
                        (17, expected, global, 2.0)
                    );
                }
                _ => panic!("wrong handoff"),
            }
        }
    }
}

#[test]
fn resizing_preserves_visible_redacted_pixels_and_restores_cropped_content() {
    for scale in [1, 2] {
        for style in [RedactStyle::Mosaic, RedactStyle::Blur] {
            for brush in [false, true] {
                let mut state = overlay(scale);
                let initial = Rect::new(12.0, 10.0, 40.0, 38.0);
                state.selection = Some(initial);
                let plain = copied(&state);
                state.doc.push(AnnotationItem {
                    id: 0,
                    color: RgbaColor::RED,
                    stroke_width: 2.0,
                    kind: AnnotationKind::Redact {
                        style,
                        points: if brush {
                            vec![Point::new(12.0, 14.0), Point::new(16.0, 17.0)]
                        } else {
                            vec![]
                        },
                        bounds: Rect::new(8.0, 9.0, 12.0, 12.0),
                        brush_radius: 5.0,
                        intensity: 5,
                    },
                });
                state.doc.push(AnnotationItem {
                    id: 0,
                    color: RgbaColor::BLUE,
                    stroke_width: 2.0,
                    kind: AnnotationKind::Rect {
                        rect: Rect::new(5.5, 4.0, 18.5, 22.0),
                        corner_radius: 0.0,
                    },
                });
                let marked = copied(&state);
                assert_ne!(
                    marked.get_rgb(12 * scale as i32, 14 * scale as i32),
                    plain.get_rgb(12 * scale as i32, 14 * scale as i32)
                );
                // Expand to include more context, clip both axes through the filter, then
                // exclude the mark altogether and bring it back. Compare source pixels.
                for crop in [
                    Rect::new(2.0, 3.0, 54.0, 48.0),
                    Rect::new(30.5, 27.5, 17.0, 16.0),
                    Rect::new(39.0, 10.0, 10.0, 38.0),
                    initial,
                ] {
                    state.resize_selection(crop);
                    let result = copied(&state);
                    let (cx, cy, cw, ch) = crop.to_pixel_rect(scale as f64);
                    let (ix, iy, iw, ih) = initial.to_pixel_rect(scale as f64);
                    let x = cx.max(ix);
                    let y = cy.max(iy);
                    let w = (cx + cw).min(ix + iw) - x;
                    let h = (cy + ch).min(iy + ih) - y;
                    assert_eq!(
                        result.crop(x - cx, y - cy, w, h).data,
                        marked.crop(x - ix, y - iy, w, h).data,
                        "scale={scale}, style={style:?}, brush={brush}, crop={crop:?}"
                    );
                }
            }
        }
    }
}
