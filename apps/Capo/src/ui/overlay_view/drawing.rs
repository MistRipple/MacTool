use super::*;
pub(super) fn draw_overlay_chrome(ctx: &CGContext, st: &mut SharedOverlayState) {
    let bounds = st.display_local_bounds;
    let target = st
        .highlighted_rect()
        .map(|r| (r, r.rounded_to_pixel_grid(st.backing_scale)));

    // 1. EvenOdd dark dim mask leaving the active selection/snapped window at 100% original brightness
    CGContext::save_g_state(Some(ctx));
    let dim_color = objc2_core_graphics::CGColor::new_srgb(0.0, 0.0, 0.0, 0.42);
    CGContext::set_fill_color_with_color(Some(ctx), Some(&dim_color));
    CGContext::begin_path(Some(ctx));
    CGContext::add_rect(
        Some(ctx),
        CGRect::new(
            CGPoint::new(bounds.x, bounds.y),
            CGSize::new(bounds.width, bounds.height),
        ),
    );
    if let Some((_, r)) = target {
        CGContext::add_rect(
            Some(ctx),
            CGRect::new(CGPoint::new(r.x, r.y), CGSize::new(r.width, r.height)),
        );
    }
    CGContext::eo_fill_path(Some(ctx));
    CGContext::restore_g_state(Some(ctx));

    if let Some(sel) = st.selection {
        let draft = st.build_draft_annotation();
        draw_selection_annotations(ctx, st, sel, draft.as_ref());

        // (a2) Live 120fps Mosaic / Gaussian Blur stroke or rectangle preview while dragging
        if let Some(ref d) = draft
            && let AnnotationKind::Redact {
                ref points,
                bounds: r_bounds,
                brush_radius,
                ..
            } = d.kind
        {
            CGContext::save_g_state(Some(ctx));
            CGContext::clip_to_rect(
                Some(ctx),
                CGRect::new(
                    CGPoint::new(sel.x, sel.y),
                    CGSize::new(sel.width, sel.height),
                ),
            );
            if let Some((filt_rect, ref filt_img)) = st.draft_filtered_preview
                && filt_rect == st.preview_rect(sel)
            {
                CGContext::save_g_state(Some(ctx));
                if points.is_empty() {
                    CGContext::clip_to_rect(
                        Some(ctx),
                        CGRect::new(
                            CGPoint::new(sel.x + r_bounds.x, sel.y + r_bounds.y),
                            CGSize::new(r_bounds.width, r_bounds.height),
                        ),
                    );
                } else if points.len() == 1 {
                    let p = points[0];
                    CGContext::begin_path(Some(ctx));
                    CGContext::add_ellipse_in_rect(
                        Some(ctx),
                        CGRect::new(
                            CGPoint::new(sel.x + p.x - brush_radius, sel.y + p.y - brush_radius),
                            CGSize::new(brush_radius * 2.0, brush_radius * 2.0),
                        ),
                    );
                    CGContext::clip(Some(ctx));
                } else {
                    CGContext::set_line_width(Some(ctx), brush_radius * 2.0);
                    CGContext::set_line_cap(Some(ctx), CGLineCap::Round);
                    CGContext::set_line_join(Some(ctx), CGLineJoin::Round);
                    CGContext::begin_path(Some(ctx));
                    CGContext::move_to_point(Some(ctx), sel.x + points[0].x, sel.y + points[0].y);
                    for p in &points[1..] {
                        CGContext::add_line_to_point(Some(ctx), sel.x + p.x, sel.y + p.y);
                    }
                    CGContext::replace_path_with_stroked_path(Some(ctx));
                    CGContext::clip(Some(ctx));
                }
                CGContext::translate_ctm(Some(ctx), filt_rect.x, filt_rect.max_y());
                CGContext::scale_ctm(Some(ctx), 1.0, -1.0);
                CGContext::draw_image(
                    Some(ctx),
                    CGRect::new(
                        CGPoint::ZERO,
                        CGSize::new(filt_rect.width, filt_rect.height),
                    ),
                    Some(filt_img),
                );
                CGContext::restore_g_state(Some(ctx));
            }
            if points.is_empty() {
                let outline = objc2_core_graphics::CGColor::new_srgb(1.0, 1.0, 1.0, 0.88);
                CGContext::set_stroke_color_with_color(Some(ctx), Some(&outline));
                CGContext::set_line_width(Some(ctx), 1.4);
                CGContext::stroke_rect(
                    Some(ctx),
                    CGRect::new(
                        CGPoint::new(sel.x + r_bounds.x, sel.y + r_bounds.y),
                        CGSize::new(r_bounds.width, r_bounds.height),
                    ),
                );
            } else if let Some(&tip) = points.last() {
                draw_brush_cursor_ring(ctx, sel.x + tip.x, sel.y + tip.y, brush_radius);
            }
            CGContext::restore_g_state(Some(ctx));
        }

        // Hover brush-size cursor preview for Mosaic / Blur in Brush mode
        if draft.is_none()
            && st.mouse_inside
            && sel.contains(st.cursor)
            && matches!(
                st.active_tool,
                AnnotationTool::Mosaic | AnnotationTool::Blur
            )
        {
            let shift = NSEvent::modifierFlags_class().contains(NSEventModifierFlags::Shift);
            let is_brush = match st.active_redact_mode {
                RedactMode::Brush => !shift,
                RedactMode::Rect => shift,
            };
            if is_brush {
                let (brush_radius, _) = st.redact_params(st.active_tool);
                CGContext::save_g_state(Some(ctx));
                CGContext::clip_to_rect(
                    Some(ctx),
                    CGRect::new(
                        CGPoint::new(sel.x, sel.y),
                        CGSize::new(sel.width, sel.height),
                    ),
                );
                draw_brush_cursor_ring(ctx, st.cursor.x, st.cursor.y, brush_radius);
                CGContext::restore_g_state(Some(ctx));
            }
        }

        // In-Screenshot Live-Text OCR interactive highlights & drag selection overlay
        if st.ocr_active {
            let lang = current_lang();
            let hint_y = if sel.y >= 30.0 {
                sel.y - 26.0
            } else {
                sel.y + 6.0
            };
            let hint_origin = Point::new(sel.x + 8.0, hint_y);
            if st.ocr_loading {
                draw_pill_label_clamped(
                    lang.pick(
                        "正在本机识别文字…  Esc 返回截图",
                        "Recognizing text on this Mac…  Esc to return",
                    ),
                    hint_origin,
                    bounds,
                );
            } else if let Some(ref hint) = st.ocr_status_hint {
                draw_pill_label_clamped(hint, hint_origin, bounds);
            } else if let Some(ref ocr) = st.ocr_result {
                CGContext::save_g_state(Some(ctx));
                CGContext::clip_to_rect(
                    Some(ctx),
                    CGRect::new(
                        CGPoint::new(sel.x, sel.y),
                        CGSize::new(sel.width, sel.height),
                    ),
                );
                let line_fill = objc2_core_graphics::CGColor::new_srgb(0.18, 0.68, 1.0, 0.13);
                let line_stroke = objc2_core_graphics::CGColor::new_srgb(0.18, 0.68, 1.0, 0.42);
                for line in &ocr.lines {
                    let lr = line.local_rect(sel);
                    let cgr = CGRect::new(
                        CGPoint::new(lr.x - 1.5, lr.y - 1.0),
                        CGSize::new(lr.width + 3.0, lr.height + 2.0),
                    );
                    let path = unsafe {
                        objc2_core_graphics::CGPath::with_rounded_rect(
                            cgr,
                            3.0,
                            3.0,
                            std::ptr::null(),
                        )
                    };
                    CGContext::set_fill_color_with_color(Some(ctx), Some(&line_fill));
                    CGContext::add_path(Some(ctx), Some(&path));
                    CGContext::fill_path(Some(ctx));
                    CGContext::set_stroke_color_with_color(Some(ctx), Some(&line_stroke));
                    CGContext::set_line_width(Some(ctx), 1.0);
                    CGContext::add_path(Some(ctx), Some(&path));
                    CGContext::stroke_path(Some(ctx));
                }

                let sel_fill = objc2_core_graphics::CGColor::new_srgb(0.06, 0.52, 1.0, 0.42);
                let sel_stroke = objc2_core_graphics::CGColor::new_srgb(0.24, 0.76, 1.0, 0.92);
                for hr in &st.ocr_selection.highlight_rects {
                    let cgr = CGRect::new(
                        CGPoint::new(hr.x - 1.0, hr.y - 1.0),
                        CGSize::new(hr.width + 2.0, hr.height + 2.0),
                    );
                    let path = unsafe {
                        objc2_core_graphics::CGPath::with_rounded_rect(
                            cgr,
                            3.0,
                            3.0,
                            std::ptr::null(),
                        )
                    };
                    CGContext::set_fill_color_with_color(Some(ctx), Some(&sel_fill));
                    CGContext::add_path(Some(ctx), Some(&path));
                    CGContext::fill_path(Some(ctx));
                    CGContext::set_stroke_color_with_color(Some(ctx), Some(&sel_stroke));
                    CGContext::set_line_width(Some(ctx), 1.2);
                    CGContext::add_path(Some(ctx), Some(&path));
                    CGContext::stroke_path(Some(ctx));
                }

                if let DragOperation::SelectingOcrText {
                    start,
                    current,
                    moved: true,
                } = st.drag
                    && !point_hits_ocr_text(&ocr.lines, sel, start)
                {
                    let br = Rect::from_points(start, current);
                    let box_fill = objc2_core_graphics::CGColor::new_srgb(0.06, 0.52, 1.0, 0.12);
                    let box_stroke = objc2_core_graphics::CGColor::new_srgb(0.24, 0.76, 1.0, 0.85);
                    let cgr =
                        CGRect::new(CGPoint::new(br.x, br.y), CGSize::new(br.width, br.height));
                    CGContext::set_fill_color_with_color(Some(ctx), Some(&box_fill));
                    CGContext::fill_rect(Some(ctx), cgr);
                    CGContext::set_stroke_color_with_color(Some(ctx), Some(&box_stroke));
                    CGContext::set_line_width(Some(ctx), 1.1);
                    CGContext::stroke_rect(Some(ctx), cgr);
                }
                CGContext::restore_g_state(Some(ctx));

                let hint_text = if st.ocr_selection.is_empty() {
                    format!(
                        "{} {} {}",
                        lang.pick("已识别", "Recognized"),
                        ocr.lines.len(),
                        lang.pick(
                            "行 · 划选或点击文字 · ⌘C / Enter 复制",
                            "lines · Swipe or click text · ⌘C / Enter to copy"
                        )
                    )
                } else {
                    let count = st.ocr_selection.text.chars().count();
                    format!(
                        "{} {count} {}",
                        lang.pick("已选中", "Selected"),
                        lang.pick("字 · ⌘C / Enter 复制", "chars · ⌘C / Enter to copy")
                    )
                };
                // With a crop at the top of a display, leave recognized words visible under the pointer.
                if hint_y < sel.y
                    || !ocr.lines.iter().any(|line| {
                        let r = line.local_rect(sel);
                        r.y < hint_y + 22.0 && r.max_y() > hint_y
                    })
                {
                    draw_pill_label_clamped(&hint_text, hint_origin, bounds);
                }
            }
        }

        // Highlight selected existing annotation box ONLY when in Select mode (and not in OCR mode)
        if !st.ocr_active
            && st.active_tool == AnnotationTool::Select
            && let Some(sel_id) = st.doc.selected_id
            && let Some(item) = st.doc.get_by_id(sel_id)
        {
            let bb = item.bounding_box();
            CGContext::save_g_state(Some(ctx));
            let hi = objc2_core_graphics::CGColor::new_srgb(0.24, 0.72, 1.0, 0.9);
            CGContext::set_stroke_color_with_color(Some(ctx), Some(&hi));
            CGContext::set_line_width(Some(ctx), 1.2);
            CGContext::stroke_rect(
                Some(ctx),
                CGRect::new(
                    CGPoint::new(sel.x + bb.x - 3.0, sel.y + bb.y - 3.0),
                    CGSize::new(bb.width + 6.0, bb.height + 6.0),
                ),
            );
            CGContext::restore_g_state(Some(ctx));
        }
    }

    if st.review.is_some() {
        return;
    }
    // 3. Draw crisp border, 8 handles, and top dimension badge
    if let Some((r, border)) = target {
        let accent = match st.mode {
            OverlayInitialMode::Snapshot => {
                objc2_core_graphics::CGColor::new_srgb(0.18, 0.68, 1.0, 0.96)
            }
            OverlayInitialMode::OcrPick => {
                objc2_core_graphics::CGColor::new_srgb(1.0, 0.72, 0.16, 0.96)
            }
            OverlayInitialMode::ScrollPick => {
                objc2_core_graphics::CGColor::new_srgb(0.22, 0.86, 0.52, 0.96)
            }
            OverlayInitialMode::RecordPick => {
                objc2_core_graphics::CGColor::new_srgb(0.98, 0.32, 0.28, 0.96)
            }
        };
        CGContext::save_g_state(Some(ctx));
        let scale = st.backing_scale.max(1.0);
        let accent_width = if st.selection.is_some() {
            (1.5 * scale).round() / scale
        } else {
            2.0
        };
        let stroke_inside = |gap: f64, width: f64| {
            let width = width
                .min(border.width - 2.0 * gap)
                .min(border.height - 2.0 * gap);
            if width <= 0.0 {
                return;
            }
            let inset = gap + width * 0.5;
            let path = CGRect::new(
                CGPoint::new(border.x + inset, border.y + inset),
                CGSize::new(border.width - 2.0 * inset, border.height - 2.0 * inset),
            );
            CGContext::stroke_rect_with_width(Some(ctx), path, width);
        };
        CGContext::set_stroke_color_with_color(Some(ctx), Some(&accent));
        stroke_inside(0.0, accent_width);
        if st.selection.is_none() {
            // Keep the target discernible even over pixels matching its accent, including
            // a full display where there is no surrounding dim mask for contrast.
            let contrast = objc2_core_graphics::CGColor::new_srgb(0.0, 0.0, 0.0, 0.8);
            CGContext::set_stroke_color_with_color(Some(ctx), Some(&contrast));
            stroke_inside(accent_width, 1.0 / scale);
        }

        if st.selection.is_some() && !st.ocr_active {
            let white = objc2_core_graphics::CGColor::new_srgb(1.0, 1.0, 1.0, 1.0);
            for handle in ResizeHandle::ALL {
                let c = handle.center(r);
                let hr = CGRect::new(CGPoint::new(c.x - 4.0, c.y - 4.0), CGSize::new(8.0, 8.0));
                CGContext::set_fill_color_with_color(Some(ctx), Some(&white));
                CGContext::fill_ellipse_in_rect(Some(ctx), hr);
                CGContext::set_stroke_color_with_color(Some(ctx), Some(&accent));
                CGContext::set_line_width(Some(ctx), 1.4);
                CGContext::stroke_ellipse_in_rect(Some(ctx), hr);
            }
        }
        CGContext::restore_g_state(Some(ctx));

        if !st.ocr_active {
            // Top dimension pill (clamped inside display bounds so long window titles never clip off-screen)
            let px_w = (r.width * st.backing_scale).round() as u32;
            let px_h = (r.height * st.backing_scale).round() as u32;
            let label = if st.selection.is_none()
                && let Some((_, Some(ref win_label))) = st.hovered_snap
            {
                format!("{px_w} × {px_h}  ·  {win_label}")
            } else {
                format!("{px_w} × {px_h}")
            };
            let badge_y = if r.y >= 30.0 { r.y - 26.0 } else { r.y + 8.0 };
            draw_pill_label_clamped(&label, Point::new(r.x + 2.0, badge_y), bounds);
        }
    }

    // 4. Concise top-center instruction pill while hovering (vanishes as soon as selection/drag starts)
    if st.selection.is_none() && st.mouse_inside {
        let lang = current_lang();
        let banner = match st.mode {
            OverlayInitialMode::Snapshot => {
                if st.snap_match_count > 1 {
                    lang.pick(
                        "单击选中窗口 · 拖动自由框选 · Tab 切换重叠窗口 · Esc 取消",
                        "Click window · Drag custom area · Tab to cycle · Esc to cancel",
                    )
                } else {
                    lang.pick(
                        "单击选中窗口 · 拖动自由框选 · Esc 取消",
                        "Click window · Drag custom area · Esc to cancel",
                    )
                }
            }
            OverlayInitialMode::OcrPick => lang.pick(
                "截图识字：单击窗口或拖动框选文字区域 · 松手即复制 · Esc 取消",
                "Capture Text (OCR): Click a window or drag a text area · Release to copy · Esc to cancel",
            ),
            OverlayInitialMode::ScrollPick => lang.pick(
                "滚动长截图：单击窗口或拖动框选可滚动区域 · Esc 取消",
                "Scrolling Capture: Click a window or drag a scrollable area · Esc to cancel",
            ),
            OverlayInitialMode::RecordPick => lang.pick(
                "屏幕录制：单击窗口或拖动框选录制区域 · Esc 取消",
                "Screen Recording: Click a window or drag an area · Esc to cancel",
            ),
        };
        draw_centered_pill_banner(banner, 44.0, bounds);
    }

    // 5. Pixel-sharp 15x15 Color Loupe (shown while hovering or resizing selection, hidden during annotation drawing)
    let show_loupe = st.mouse_inside
        && (st.selection.is_none()
            || matches!(
                st.drag,
                DragOperation::Selecting { .. } | DragOperation::ResizingSelection { .. }
            ));
    if show_loupe && let Some((px_x, px_y, rgb, patch)) = st.sample_cursor_color() {
        draw_color_loupe(
            ctx,
            st.cursor,
            bounds,
            px_x,
            px_y,
            rgb,
            &patch,
            st.color_format,
        );
    }
}

/// Draw exactly one committed document, then the current draft. Pixel filters
/// may already contain vector text and strokes from earlier in the document.
pub(super) fn draw_selection_annotations(
    ctx: &CGContext,
    st: &SharedOverlayState,
    sel: Rect,
    draft: Option<&AnnotationItem>,
) {
    let canvas = CGRect::new(CGPoint::ZERO, CGSize::new(sel.width, sel.height));
    CGContext::save_g_state(Some(ctx));
    CGContext::translate_ctm(Some(ctx), sel.x, sel.y);
    CGContext::clip_to_rect(Some(ctx), canvas);
    let composited = st.needs_composited_preview();
    if composited {
        let visible = st.preview_rect(sel);
        // A draft spotlight changes the common veil underneath all other marks.
        let composing_spotlight =
            draft.is_some_and(|d| matches!(d.kind, AnnotationKind::Spotlight { .. }));
        let live_spotlight;
        let image = if composing_spotlight {
            live_spotlight = render_crop_with_draft(
                &st.source_image,
                sel,
                visible,
                st.backing_scale,
                st.doc.items(),
                draft,
            );
            live_spotlight.as_deref()
        } else {
            st.cached_annotated_preview
                .as_ref()
                .filter(|(r, _)| *r == visible)
                .map(|(_, img)| &**img)
        };
        if let Some(image) = image {
            CGContext::save_g_state(Some(ctx));
            CGContext::translate_ctm(Some(ctx), visible.x - sel.x, visible.max_y() - sel.y);
            CGContext::scale_ctm(Some(ctx), 1.0, -1.0);
            CGContext::draw_image(
                Some(ctx),
                CGRect::new(CGPoint::ZERO, CGSize::new(visible.width, visible.height)),
                Some(image),
            );
            CGContext::restore_g_state(Some(ctx));
        } else {
            // Keep the captured pixels covered if the redaction bitmap cannot be rendered.
            let black = objc2_core_graphics::CGColor::new_srgb(0.0, 0.0, 0.0, 1.0);
            CGContext::set_fill_color_with_color(Some(ctx), Some(&black));
            CGContext::fill_rect(Some(ctx), canvas);
        }
    } else {
        let spotlights: Vec<_> = st
            .doc
            .items()
            .iter()
            .chain(draft)
            .filter_map(|it| match it.kind {
                AnnotationKind::Spotlight {
                    shape,
                    rect,
                    dim_opacity,
                } => Some((shape, rect, dim_opacity)),
                _ => None,
            })
            .collect();
        draw_spotlight_veil(ctx, Rect::new(0.0, 0.0, sel.width, sel.height), &spotlights);
        for item in st.doc.items() {
            draw_vector_annotation(ctx, item);
        }
    }
    if let Some(item) = draft
        && !(composited && matches!(item.kind, AnnotationKind::Spotlight { .. }))
    {
        draw_vector_annotation(ctx, item);
    }
    CGContext::restore_g_state(Some(ctx));
}

fn draw_brush_cursor_ring(ctx: &CGContext, cx: f64, cy: f64, radius: f64) {
    let r = CGRect::new(
        CGPoint::new(cx - radius, cy - radius),
        CGSize::new(radius * 2.0, radius * 2.0),
    );
    let outer = objc2_core_graphics::CGColor::new_srgb(0.0, 0.0, 0.0, 0.45);
    CGContext::set_stroke_color_with_color(Some(ctx), Some(&outer));
    CGContext::set_line_width(Some(ctx), 2.4);
    CGContext::stroke_ellipse_in_rect(Some(ctx), r);

    let inner = objc2_core_graphics::CGColor::new_srgb(1.0, 1.0, 1.0, 0.92);
    CGContext::set_stroke_color_with_color(Some(ctx), Some(&inner));
    CGContext::set_line_width(Some(ctx), 1.2);
    CGContext::stroke_ellipse_in_rect(Some(ctx), r);
}

fn draw_centered_pill_banner(text: &str, y: f64, bounds: Rect) {
    let (_, _, pill_w) = measure_pill_label(text);
    let x = bounds.min_x() + (bounds.width - pill_w) * 0.5;
    draw_pill_label_clamped(text, Point::new(x, y), bounds);
}

fn measure_pill_label(
    text: &str,
) -> (
    Retained<NSString>,
    Retained<NSDictionary<NSString, AnyObject>>,
    f64,
) {
    let font = NSFont::monospacedDigitSystemFontOfSize_weight(11.5, 0.23);
    let fg = NSColor::whiteColor();
    let k_font = unsafe { objc2_app_kit::NSFontAttributeName };
    let k_color = unsafe { objc2_app_kit::NSForegroundColorAttributeName };
    let keys = [k_font, k_color];
    let vals: [&AnyObject; 2] = [font.as_ref(), fg.as_ref()];
    let attrs: Retained<NSDictionary<NSString, AnyObject>> =
        NSDictionary::from_slices(&keys, &vals);
    let ns_str = NSString::from_str(text);
    let sz = unsafe {
        ns_str.boundingRectWithSize_options_attributes_context(
            CGSize::new(560.0, 22.0),
            objc2_app_kit::NSStringDrawingOptions::UsesLineFragmentOrigin,
            Some(&attrs),
            None,
        )
    };
    let pill_w = sz.size.width.ceil() + 16.0;
    (ns_str, attrs, pill_w)
}

fn draw_pill_label_clamped(text: &str, origin: Point, bounds: Rect) {
    let (ns_str, attrs, pill_w) = measure_pill_label(text);
    let pill_h = 22.0;
    let min_x = bounds.min_x() + 6.0;
    let min_y = bounds.min_y() + 6.0;
    let x = origin
        .x
        .clamp(min_x, (bounds.max_x() - pill_w - 6.0).max(min_x));
    let y = origin
        .y
        .clamp(min_y, (bounds.max_y() - pill_h - 6.0).max(min_y));
    let pill = CGRect::new(CGPoint::new(x, y), CGSize::new(pill_w, pill_h));
    let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(pill, 6.0, 6.0);
    NSColor::colorWithSRGBRed_green_blue_alpha(0.08, 0.09, 0.12, 0.84).setFill();
    path.fill();

    let text_rect = CGRect::new(
        CGPoint::new(pill.origin.x + 8.0, pill.origin.y + 3.0),
        CGSize::new(pill.size.width - 14.0, 18.0),
    );
    unsafe {
        ns_str.drawInRect_withAttributes(text_rect, Some(&attrs));
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_color_loupe(
    ctx: &CGContext,
    cursor: Point,
    bounds: Rect,
    px_x: i32,
    px_y: i32,
    rgb: Rgb8,
    patch: &[u8],
    format: ColorFormat,
) {
    let loupe_w = if format == ColorFormat::DisplayP3 {
        250.0
    } else {
        136.0
    };
    let grid_h = 120.0;
    let footer_h = 44.0;
    let total_h = grid_h + footer_h;
    let rect = place_loupe_rect(cursor, Size::new(loupe_w, total_h), bounds);

    // Outer dark rounded container
    let outer_cgr = CGRect::new(
        CGPoint::new(rect.x, rect.y),
        CGSize::new(rect.width, rect.height),
    );
    let outer_path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(outer_cgr, 10.0, 10.0);
    NSColor::colorWithSRGBRed_green_blue_alpha(0.08, 0.09, 0.12, 0.92).setFill();
    outer_path.fill();

    // Draw 15x15 patch with nearest-neighbor crispness
    if let Some(patch_buf) = RgbaBuffer::from_rgba(15, 15, patch.to_vec())
        && let Some(cs) = loupe_color_space(format)
        && let Some(patch_img) = rgba_to_cgimage(&patch_buf, Some(&cs))
    {
        CGContext::save_g_state(Some(ctx));
        let img_rect = CGRect::new(
            CGPoint::new(rect.mid_x() - (grid_h - 6.0) * 0.5, rect.y + 3.0),
            CGSize::new(grid_h - 6.0, grid_h - 6.0),
        );
        CGContext::clip_to_rect(Some(ctx), img_rect);
        CGContext::set_interpolation_quality(Some(ctx), CGInterpolationQuality::None);
        CGContext::translate_ctm(
            Some(ctx),
            img_rect.origin.x,
            img_rect.origin.y + img_rect.size.height,
        );
        CGContext::scale_ctm(Some(ctx), 1.0, -1.0);
        CGContext::draw_image(
            Some(ctx),
            CGRect::new(CGPoint::new(0.0, 0.0), img_rect.size),
            Some(&patch_img),
        );
        CGContext::restore_g_state(Some(ctx));

        // Center pixel crosshair square
        let cell_w = img_rect.size.width / 15.0;
        let cell_h = img_rect.size.height / 15.0;
        let cx = img_rect.origin.x + 7.0 * cell_w;
        let cy = img_rect.origin.y + 7.0 * cell_h;
        CGContext::save_g_state(Some(ctx));
        let cross_col = if rgb.luminance() > 0.55 {
            objc2_core_graphics::CGColor::new_srgb(0.0, 0.0, 0.0, 0.9)
        } else {
            objc2_core_graphics::CGColor::new_srgb(1.0, 1.0, 1.0, 0.95)
        };
        CGContext::set_stroke_color_with_color(Some(ctx), Some(&cross_col));
        CGContext::set_line_width(Some(ctx), 1.4);
        CGContext::stroke_rect(
            Some(ctx),
            CGRect::new(CGPoint::new(cx, cy), CGSize::new(cell_w, cell_h)),
        );
        CGContext::restore_g_state(Some(ctx));
    }

    // Color swatch + coordinate + formatted value + shortcut hint
    let swatch = CGRect::new(
        CGPoint::new(rect.x + 8.0, rect.y + grid_h + 6.0),
        CGSize::new(12.0, 12.0),
    );
    let (r, g, b) = (
        f64::from(rgb.r) / 255.0,
        f64::from(rgb.g) / 255.0,
        f64::from(rgb.b) / 255.0,
    );
    let swatch_color = if format == ColorFormat::DisplayP3 {
        NSColor::colorWithDisplayP3Red_green_blue_alpha(r, g, b, 1.0)
    } else {
        NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, 1.0)
    };
    swatch_color.setFill();
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(swatch, 3.0, 3.0).fill();

    let font = NSFont::monospacedDigitSystemFontOfSize_weight(10.5, 0.23);
    let fg = NSColor::whiteColor();
    let k_font = unsafe { objc2_app_kit::NSFontAttributeName };
    let k_color = unsafe { objc2_app_kit::NSForegroundColorAttributeName };
    let keys = [k_font, k_color];
    let vals: [&AnyObject; 2] = [font.as_ref(), fg.as_ref()];
    let attrs: Retained<NSDictionary<NSString, AnyObject>> =
        NSDictionary::from_slices(&keys, &vals);

    let line1 = format!("{} ({px_x},{px_y})", format.label());
    let line2 = rgb.format(format);
    let s1 = NSString::from_str(&line1);
    let s2 = NSString::from_str(&line2);
    unsafe {
        s1.drawInRect_withAttributes(
            CGRect::new(
                CGPoint::new(rect.x + 25.0, rect.y + grid_h + 4.0),
                CGSize::new(loupe_w - 30.0, 16.0),
            ),
            Some(&attrs),
        );
        s2.drawInRect_withAttributes(
            CGRect::new(
                CGPoint::new(rect.x + 8.0, rect.y + grid_h + 21.0),
                CGSize::new(loupe_w - 14.0, 18.0),
            ),
            Some(&attrs),
        );
    }

    // Subtle crisp outer border
    NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.22).setStroke();
    outer_path.setLineWidth(1.0);
    outer_path.stroke();
}
