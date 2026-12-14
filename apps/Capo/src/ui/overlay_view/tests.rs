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
fn rendered_pixel_edit_invalidates_ocr_even_for_the_same_selection() {
    let mut state = overlay(1);
    state.selection = Some(state.display_local_bounds);
    state.ocr_result_rect = state.selection;
    state.ocr_result = Some(OcrResult {
        full_text: "fixture".into(),
        lines: vec![],
    });
    state.clear_ocr_state();
    assert_eq!(state.ocr_result_rect, state.selection);
    assert_eq!(state.ocr_result.as_ref().unwrap().full_text, "fixture");
    state.invalidate_preview();
    assert!(state.ocr_result.is_none() && state.ocr_result_rect.is_none());
}

#[test]
fn draft_uses_gesture_shape_and_selected_filter_strength() {
    let mut state = overlay(2);
    let start = Point::new(12.0, 10.0);
    let end = Point::new(44.0, 26.0);
    state.drag = DragOperation::DrawingAnnotation {
        start_rel: start,
        current_rel: end,
        constrain_shape: true,
        freehand_rel: Vec::new(),
    };
    for tool in [
        AnnotationTool::Rect,
        AnnotationTool::Ellipse,
        AnnotationTool::Spotlight,
    ] {
        state.active_tool = tool;
        assert_eq!(
            state.build_draft_annotation().unwrap().bounding_box(),
            Rect::new(12.0, 10.0, 32.0, 32.0)
        );
    }
    for (width, radius, mosaic, blur, opacity) in [
        (2.0, 12.0, 8, 6, 0.36),
        (3.5, 20.0, 14, 12, 0.54),
        (6.0, 32.0, 22, 20, 0.72),
    ] {
        state.active_stroke_width = width;
        for shape in [SpotlightShape::Rect, SpotlightShape::Ellipse] {
            state.active_tool = AnnotationTool::Spotlight;
            state.active_spotlight_shape = shape;
            let item = state.build_draft_annotation().unwrap();
            assert_eq!(
                item.kind,
                AnnotationKind::Spotlight {
                    shape,
                    rect: Rect::new(12.0, 10.0, 32.0, 32.0),
                    dim_opacity: opacity,
                }
            );
        }
        for (tool, style, intensity) in [
            (AnnotationTool::Mosaic, RedactStyle::Mosaic, mosaic),
            (AnnotationTool::Blur, RedactStyle::Blur, blur),
        ] {
            state.active_tool = tool;
            for points in [vec![], vec![start, end]] {
                let DragOperation::DrawingAnnotation { freehand_rel, .. } = &mut state.drag else {
                    unreachable!()
                };
                freehand_rel.clone_from(&points);
                assert_eq!(
                    state.build_draft_annotation().unwrap().kind,
                    AnnotationKind::Redact {
                        style,
                        points,
                        bounds: Rect::from_points(start, end),
                        brush_radius: radius,
                        intensity,
                    }
                );
            }
        }
    }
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

#[test]
fn extended_colorspace_and_all_tools_render_real_pixels() {
    use objc2_core_graphics::{CGColorSpace, kCGColorSpaceExtendedDisplayP3};

    let mut state = overlay(2);
    // Replace source_image with an ExtendedDisplayP3-tagged CGImage (where raw 8-bit
    // CGBitmapContextCreate returns NULL unless our Display P3 fallback runs).
    let ext_cs = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceExtendedDisplayP3 })).unwrap();
    let base_rgba = cgimage_to_rgba(&state.source_image).unwrap();
    state.source_image = rgba_to_cgimage(&base_rgba, Some(&ext_cs)).unwrap();
    let sel = Rect::new(0.0, 0.0, 64.0, 56.0);
    state.selection = Some(sel);
    let plain = copied(&state);

    // 1. Live redact preview must succeed on ExtendedDisplayP3 for both Mosaic and Blur
    for style in [RedactStyle::Mosaic, RedactStyle::Blur] {
        let live = render_live_redact_preview(&state.source_image, sel, sel, 2.0, &[], style, 10)
            .expect("live redact preview must succeed on ExtendedDisplayP3");
        let live_rgba = cgimage_to_rgba(&live).unwrap();
        assert_ne!(
            live_rgba.data, plain.data,
            "live {style:?} must alter pixels"
        );
    }

    // 2. Every annotation tool (Rect, Ellipse, Arrow, Freehand Pen, Mosaic, Blur, StepCounter, Text)
    // must produce visible pixel changes and revert cleanly on Undo.
    let samples = [
        AnnotationKind::Rect {
            rect: Rect::new(6.0, 6.0, 24.0, 18.0),
            corner_radius: 4.0,
        },
        AnnotationKind::Ellipse {
            rect: Rect::new(8.0, 8.0, 26.0, 20.0),
        },
        AnnotationKind::Arrow {
            start: Point::new(8.0, 8.0),
            end: Point::new(48.0, 42.0),
        },
        AnnotationKind::Freehand {
            points: vec![
                Point::new(8.0, 10.0),
                Point::new(26.0, 20.0),
                Point::new(48.0, 34.0),
            ],
        },
        AnnotationKind::Redact {
            style: RedactStyle::Mosaic,
            points: vec![],
            bounds: Rect::new(6.0, 6.0, 32.0, 24.0),
            brush_radius: 16.0,
            intensity: 12,
        },
        AnnotationKind::Redact {
            style: RedactStyle::Blur,
            points: vec![Point::new(10.0, 12.0), Point::new(44.0, 36.0)],
            bounds: Rect::new(10.0, 12.0, 34.0, 24.0),
            brush_radius: 14.0,
            intensity: 10,
        },
        AnnotationKind::StepCounter {
            center: Point::new(30.0, 28.0),
            number: 1,
            radius: 13.0,
        },
        AnnotationKind::Text {
            origin: Point::new(6.0, 8.0),
            text: "标注测试".to_string(),
            font_size: 18.0,
            measured_size: (96.0, 28.0),
        },
        AnnotationKind::Spotlight {
            shape: SpotlightShape::Rect,
            rect: Rect::new(10.0, 10.0, 24.0, 20.0),
            dim_opacity: 0.54,
        },
        AnnotationKind::Spotlight {
            shape: SpotlightShape::Ellipse,
            rect: Rect::new(14.0, 12.0, 24.0, 20.0),
            dim_opacity: 0.54,
        },
    ];

    for kind in samples {
        state.doc.clear();
        state.doc.push(AnnotationItem {
            id: 0,
            color: RgbaColor::RED,
            stroke_width: 3.5,
            kind: kind.clone(),
        });
        let rendered = copied(&state);
        assert_ne!(
            rendered.data, plain.data,
            "tool {kind:?} must render visible pixels"
        );
        assert!(state.doc.undo());
        let undone = copied(&state);
        assert_eq!(
            undone.data, plain.data,
            "undo for {kind:?} must restore original pixels"
        );
    }
}

#[test]
fn multiple_spotlights_keep_both_cutouts_bright_without_double_dimming() {
    let mut state = overlay(1);
    // Solid bright white canvas so dimming math is exact and verifiable.
    let mut white = RgbaBuffer::new(64, 56);
    for px in white.data.chunks_exact_mut(4) {
        px.copy_from_slice(&[240, 240, 240, 255]);
    }
    state.source_image = rgba_to_cgimage(&white, None).unwrap();
    state.selection = Some(Rect::new(0.0, 0.0, 64.0, 56.0));

    state.doc.push(AnnotationItem {
        id: 0,
        color: RgbaColor::WHITE,
        stroke_width: 3.5,
        kind: AnnotationKind::Spotlight {
            shape: SpotlightShape::Rect,
            rect: Rect::new(6.0, 6.0, 18.0, 18.0),
            dim_opacity: 0.50,
        },
    });
    let one = copied(&state);
    let outside_one = one.get_rgb(56, 48).r;
    let inside_first = one.get_rgb(15, 15).r;
    assert_eq!(
        inside_first, 240,
        "inside rect spotlight must stay full brightness"
    );
    assert!(
        outside_one < 140 && outside_one > 100,
        "outside must be dimmed ~50% (got {outside_one})"
    );

    // Adding a second Ellipse spotlight must keep BOTH spotlights at 240 and NOT double-dim outside!
    state.doc.push(AnnotationItem {
        id: 0,
        color: RgbaColor::WHITE,
        stroke_width: 3.5,
        kind: AnnotationKind::Spotlight {
            shape: SpotlightShape::Ellipse,
            rect: Rect::new(16.0, 8.0, 20.0, 20.0),
            dim_opacity: 0.50,
        },
    });
    let two = copied(&state);
    assert_eq!(
        two.get_rgb(12, 15).r,
        240,
        "first spotlight must remain full brightness"
    );
    assert_eq!(
        two.get_rgb(30, 18).r,
        240,
        "second spotlight must be full brightness"
    );
    assert_eq!(
        two.get_rgb(20, 15).r,
        240,
        "overlapping spotlights must stay bright"
    );
    assert_eq!(
        two.get_rgb(56, 48).r,
        outside_one,
        "multiple spotlights must NEVER double-dim the background"
    );
}

#[test]
fn stacked_multicolor_annotations_all_persist_together() {
    use crate::core::settings::ExportImageFormat;
    use crate::platform::pasteboard::encode_cgimage;

    let w = 480u32;
    let h = 320u32;
    let mut bg = RgbaBuffer::new(w * 2, h * 2);
    for y in 0..(h * 2) {
        for x in 0..(w * 2) {
            let i = ((y * (w * 2) + x) * 4) as usize;
            let checker = ((x / 16) + (y / 16)) % 2 == 0;
            let v = if checker { 235u8 } else { 205u8 };
            bg.data[i] = v;
            bg.data[i + 1] = v;
            bg.data[i + 2] = v.saturating_add(10);
            bg.data[i + 3] = 255;
        }
    }
    let capture = DisplayCapture {
        display_id: 99,
        cg_bounds: Rect::new(0.0, 0.0, w as f64, h as f64),
        pixel_width: (w * 2) as usize,
        pixel_height: (h * 2) as usize,
        backing_scale: 2.0,
        image: rgba_to_cgimage(&bg, None).unwrap(),
    };
    let mut state = SharedOverlayState::new(
        &capture,
        Rect::new(0.0, 0.0, w as f64, h as f64),
        Vec::new(),
        OverlayInitialMode::Snapshot,
        true,
    );
    state.selection = Some(Rect::new(0.0, 0.0, w as f64, h as f64));

    // Stack EVERY tool simultaneously in distinct colors
    state.doc.push(AnnotationItem {
        id: 0,
        color: RgbaColor::BLUE,
        stroke_width: 4.0,
        kind: AnnotationKind::Rect {
            rect: Rect::new(24.0, 24.0, 120.0, 76.0),
            corner_radius: 4.0,
        },
    });
    state.doc.push(AnnotationItem {
        id: 0,
        color: RgbaColor::GREEN,
        stroke_width: 4.0,
        kind: AnnotationKind::Ellipse {
            rect: Rect::new(170.0, 24.0, 120.0, 76.0),
        },
    });
    state.doc.push(AnnotationItem {
        id: 0,
        color: RgbaColor::ORANGE,
        stroke_width: 4.0,
        kind: AnnotationKind::Arrow {
            start: Point::new(320.0, 90.0),
            end: Point::new(445.0, 30.0),
        },
    });
    state.doc.push(AnnotationItem {
        id: 0,
        color: RgbaColor::PURPLE,
        stroke_width: 4.5,
        kind: AnnotationKind::Freehand {
            points: vec![
                Point::new(30.0, 140.0),
                Point::new(80.0, 120.0),
                Point::new(130.0, 165.0),
                Point::new(180.0, 130.0),
            ],
        },
    });
    state.doc.push(AnnotationItem {
        id: 0,
        color: RgbaColor::RED,
        stroke_width: 3.5,
        kind: AnnotationKind::StepCounter {
            center: Point::new(240.0, 150.0),
            number: 1,
            radius: 15.0,
        },
    });
    state.doc.push(AnnotationItem {
        id: 0,
        color: RgbaColor::BLUE,
        stroke_width: 3.5,
        kind: AnnotationKind::StepCounter {
            center: Point::new(290.0, 150.0),
            number: 2,
            radius: 15.0,
        },
    });
    state.doc.push(AnnotationItem {
        id: 0,
        color: RgbaColor::GREEN,
        stroke_width: 4.0,
        kind: AnnotationKind::Text {
            origin: Point::new(325.0, 132.0),
            text: "中文标注 OK".to_string(),
            font_size: 22.0,
            measured_size: (140.0, 36.0),
        },
    });
    state.doc.push(AnnotationItem {
        id: 0,
        color: RgbaColor::WHITE,
        stroke_width: 3.5,
        kind: AnnotationKind::Redact {
            style: RedactStyle::Mosaic,
            points: vec![],
            bounds: Rect::new(24.0, 200.0, 120.0, 88.0),
            brush_radius: 16.0,
            intensity: 14,
        },
    });
    state.doc.push(AnnotationItem {
        id: 0,
        color: RgbaColor::WHITE,
        stroke_width: 3.5,
        kind: AnnotationKind::Redact {
            style: RedactStyle::Blur,
            points: vec![Point::new(180.0, 240.0), Point::new(290.0, 240.0)],
            bounds: Rect::new(180.0, 240.0, 110.0, 1.0),
            brush_radius: 24.0,
            intensity: 12,
        },
    });
    state.doc.push(AnnotationItem {
        id: 0,
        color: RgbaColor::WHITE,
        stroke_width: 3.5,
        kind: AnnotationKind::Spotlight {
            shape: SpotlightShape::Rect,
            rect: Rect::new(320.0, 195.0, 135.0, 95.0),
            dim_opacity: 0.45,
        },
    });

    let OverlayAction::Copy(img) = state.export_action(ExportVerb::Copy) else {
        panic!("expected Copy image");
    };
    let rgba = cgimage_to_rgba(&img).unwrap();

    // Verify Blue Rect top edge has strong blue (b > r + 100)
    let blue_edge = rgba.get_rgb(160, 48);
    assert!(
        blue_edge.b > blue_edge.r.saturating_add(100),
        "blue rect edge: {blue_edge:?}"
    );

    // Verify Green Ellipse top edge has strong green (g > r + 80)
    let green_edge = rgba.get_rgb(460, 48);
    assert!(
        green_edge.g > green_edge.r.saturating_add(80),
        "green ellipse edge: {green_edge:?}"
    );

    // Verify StepCounter 1 (Red) & StepCounter 2 (Blue) both persist
    let step1_bg = rgba.get_rgb(464, 300);
    assert!(
        step1_bg.r > step1_bg.b.saturating_add(80),
        "red step 1: {step1_bg:?}"
    );
    let step2_bg = rgba.get_rgb(564, 300);
    assert!(
        step2_bg.b > step2_bg.r.saturating_add(80),
        "blue step 2: {step2_bg:?}"
    );

    if let Ok(out) = std::env::var("CAPO_TEST_RENDER_OUT") {
        let png = encode_cgimage(&img, ExportImageFormat::Png, 1.0).unwrap();
        std::fs::write(out, png).unwrap();
    }
}

#[test]
fn tab_cycling_resets_when_moving_to_a_different_window() {
    let mut state = overlay(2);
    let front = Rect::new(10.0, 10.0, 20.0, 20.0);
    let back = Rect::new(5.0, 5.0, 40.0, 40.0);
    let side = Rect::new(48.0, 8.0, 14.0, 30.0);
    state.snap_candidates = vec![
        SnapCandidate {
            window_id: 1,
            label: "Front".into(),
            local_rect: front,
        },
        SnapCandidate {
            window_id: 2,
            label: "Back".into(),
            local_rect: back,
        },
        SnapCandidate {
            window_id: 3,
            label: "Side".into(),
            local_rect: side,
        },
    ];

    state.cursor = Point::new(15.0, 15.0);
    state.update_hover_snap();
    assert_eq!(state.capture_rect(), front);
    assert_eq!(state.snap_match_count, 2);

    // Tab cycles to the occluded background window
    state.cycle_hover_snap();
    assert_eq!(state.capture_rect(), back);

    // Moving slightly within the same top window keeps the Tab-cycled background window
    state.cursor = Point::new(18.0, 18.0);
    state.update_hover_snap();
    assert_eq!(state.capture_rect(), back);

    // Moving onto a different window resets Tab cycle back to index 0 (the new window!)
    state.cursor = Point::new(52.0, 20.0);
    state.update_hover_snap();
    assert_eq!(state.capture_rect(), side);
    assert_eq!(state.snap_cycle_index, 0);
}

#[test]
fn scrolling_handoff_aligns_both_edges_before_converting_to_desktop_coordinates() {
    for scale in [1, 2] {
        let mut state = overlay(scale);
        state.selection = Some(Rect::new(3.29, 5.28, 22.38, 17.43));
        let OverlayAction::StartScrollCapture {
            local_rect,
            global_appkit_rect,
            backing_scale,
            ..
        } = state.mode_handoff(true)
        else {
            panic!()
        };
        let expected = if scale == 1 {
            Rect::new(3., 5., 23., 18.)
        } else {
            Rect::new(3.5, 5.5, 22., 17.)
        };
        assert_eq!(local_rect, expected);
        assert_eq!(
            global_appkit_rect,
            display_flipped_rect_to_global_appkit(expected, state.screen_appkit_frame)
        );
        for edge in [
            local_rect.x,
            local_rect.y,
            local_rect.max_x(),
            local_rect.max_y(),
        ] {
            assert_eq!((edge * backing_scale).fract(), 0.);
        }
    }
}
