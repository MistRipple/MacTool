use super::*;

impl CapoOverlayView {
    pub(super) fn handle_mouse_down(&self, event: &NSEvent) {
        self.focus_for_input();
        let pt = self.local_point_from_event(event);

        // If a text editor is open and user clicked outside it, commit the text first.
        // If still in Text mode and clicking a new spot inside selection, immediately open a new text box there!
        if self.ivars().text_view.borrow().is_some() {
            let old_frame = self
                .ivars()
                .text_view
                .borrow()
                .as_ref()
                .map(|tv| tv.frame());
            self.commit_active_text_editor();
            let (sel_opt, tool) = {
                let st = self.ivars().state.borrow();
                (st.selection, st.active_tool)
            };
            if tool == AnnotationTool::Text
                && let Some(sel) = sel_opt
                && sel.contains(pt)
            {
                let clicked_near_old = old_frame.is_some_and(|f| {
                    pt.x >= f.origin.x - 8.0
                        && pt.x <= f.origin.x + f.size.width + 8.0
                        && pt.y >= f.origin.y - 8.0
                        && pt.y <= f.origin.y + f.size.height + 8.0
                });
                if !clicked_near_old {
                    let rel = Point::new(pt.x - sel.x, pt.y - sel.y);
                    self.begin_text_editor(rel, sel);
                }
            }
            self.redraw_chrome();
            return;
        }

        // Double-click inside selection -> OCR selects all text; otherwise execute configured quick action
        if event.clickCount() == 2 {
            let (sel_opt, tool, dc_copies, ocr_active) = {
                let st = self.ivars().state.borrow();
                (
                    st.selection,
                    st.active_tool,
                    st.double_click_copies,
                    st.ocr_active,
                )
            };
            if ocr_active
                && let Some(sel) = sel_opt
                && sel.contains(pt)
            {
                self.select_all_recognized_text();
                return;
            }
            if tool == AnnotationTool::Select
                && !ocr_active
                && let Some(sel) = sel_opt
                && sel.contains(pt)
            {
                if dc_copies {
                    self.trigger_export_action(ExportVerb::Copy);
                } else {
                    self.trigger_export_action(ExportVerb::Pin);
                }
                return;
            }
        }

        let mut open_text_at: Option<(Point, Rect)> = None;
        {
            let mut st = self.ivars().state.borrow_mut();
            st.cursor = pt;

            if let Some(sel) = st.selection {
                if st.ocr_active {
                    if sel.contains(pt) && st.ocr_result.is_some() {
                        st.drag = DragOperation::SelectingOcrText {
                            start: pt,
                            current: pt,
                            moved: false,
                        };
                    }
                    drop(st);
                    self.redraw_chrome();
                    return;
                }

                let rel = Point::new(pt.x - sel.x, pt.y - sel.y);

                // 1. Check resize handles first (when not mid-drawing)
                if st.review.is_none()
                    && st.active_tool == AnnotationTool::Select
                    && let Some(handle) = hit_test_resize_handle(sel, pt, 8.0)
                {
                    st.drag = DragOperation::ResizingSelection {
                        handle,
                        initial_rect: sel,
                    };
                    self.hide_toolbar();
                    self.redraw_chrome();
                    return;
                }

                // 2. If inside selection: handle annotation tools or moving existing annotations / selection
                if sel.contains(pt) {
                    match st.active_tool {
                        AnnotationTool::Select => {
                            if let Some(hit_id) = st.doc.hit_test_topmost(rel) {
                                st.doc.selected_id = Some(hit_id);
                                if let Some(before) = st.doc.get_by_id(hit_id).cloned() {
                                    st.drag = DragOperation::MovingAnnotation {
                                        id: hit_id,
                                        start_rel: rel,
                                        before,
                                    };
                                }
                            } else {
                                st.doc.selected_id = None;
                                if st.review.is_none() {
                                    st.drag = DragOperation::MovingSelection {
                                        start_cursor: pt,
                                        initial_rect: sel,
                                    };
                                    self.hide_toolbar();
                                }
                            }
                        }
                        AnnotationTool::StepCounter => {
                            let num = st.doc.next_step_number();
                            let color = st.active_color;
                            let sw = st.active_stroke_width;
                            st.doc.push(AnnotationItem {
                                id: 0,
                                color,
                                stroke_width: sw,
                                kind: AnnotationKind::StepCounter {
                                    center: rel,
                                    number: num,
                                    radius: (11.0 + sw * 0.8).clamp(11.0, 17.0),
                                },
                            });
                            st.doc.selected_id = None;
                            st.invalidate_preview();
                        }
                        AnnotationTool::Text => {
                            open_text_at = Some((rel, sel));
                        }
                        AnnotationTool::Rect
                        | AnnotationTool::Ellipse
                        | AnnotationTool::Arrow
                        | AnnotationTool::Pen
                        | AnnotationTool::Mosaic
                        | AnnotationTool::Blur
                        | AnnotationTool::Spotlight => {
                            let tool = st.active_tool;
                            let is_redact =
                                matches!(tool, AnnotationTool::Mosaic | AnnotationTool::Blur);
                            let shift_held =
                                event.modifierFlags().contains(NSEventModifierFlags::Shift);
                            let use_brush = if tool == AnnotationTool::Pen {
                                true
                            } else if is_redact {
                                match st.active_redact_mode {
                                    RedactMode::Brush => !shift_held,
                                    RedactMode::Rect => shift_held,
                                }
                            } else {
                                false
                            };

                            if is_redact {
                                let style = if tool == AnnotationTool::Blur {
                                    RedactStyle::Blur
                                } else {
                                    RedactStyle::Mosaic
                                };
                                let (_, intensity) = st.redact_params(tool);
                                let visible = st.preview_rect(sel);
                                st.draft_filtered_preview = render_live_redact_preview(
                                    &st.source_image,
                                    sel,
                                    visible,
                                    st.backing_scale,
                                    st.doc.items(),
                                    style,
                                    intensity,
                                )
                                .map(|img| (visible, img));
                            } else {
                                st.draft_filtered_preview = None;
                            }

                            st.drag = DragOperation::DrawingAnnotation {
                                start_rel: rel,
                                current_rel: rel,
                                constrain_shape: shift_held,
                                freehand_rel: if use_brush { vec![rel] } else { Vec::new() },
                            };
                        }
                    }
                } else if st.active_tool == AnnotationTool::Select {
                    if st.review.is_none() && st.doc.is_empty() {
                        // Clicking outside selection starts a brand-new window click or drag selection
                        st.selection = None;
                        st.snap_cycle_index = 0;
                        st.update_hover_snap();
                        st.invalidate_preview();
                        st.drag = DragOperation::Selecting {
                            origin: pt,
                            moved: false,
                        };
                        self.hide_toolbar();
                    } else {
                        // Preserve existing annotations instead of accidentally wiping them!
                        st.doc.selected_id = None;
                    }
                }
            } else {
                st.mouse_inside = true;
                st.update_hover_snap();
                st.drag = DragOperation::Selecting {
                    origin: pt,
                    moved: false,
                };
            }
        }

        if let Some((rel, sel)) = open_text_at {
            self.begin_text_editor(rel, sel);
        }
        self.sync_toolbar_undo_redo();
        self.redraw_chrome();
    }

    pub(super) fn handle_mouse_dragged(&self, event: &NSEvent) {
        let pt = self.local_point_from_event(event);
        {
            let mut st = self.ivars().state.borrow_mut();
            st.cursor = pt;
            let bounds = st.display_local_bounds;

            match st.drag.clone() {
                DragOperation::Selecting {
                    origin,
                    moved: prev_moved,
                } => {
                    let dist = (pt.x - origin.x).hypot(pt.y - origin.y);
                    let moved = prev_moved || dist >= CLICK_DRAG_THRESHOLD;
                    st.drag = DragOperation::Selecting { origin, moved };
                    if moved {
                        let r = Rect::from_points(origin, pt).clamp_within(bounds);
                        st.selection = Some(r);
                    }
                }
                DragOperation::MovingSelection {
                    start_cursor,
                    initial_rect,
                } => {
                    let dx = pt.x - start_cursor.x;
                    let dy = pt.y - start_cursor.y;
                    st.selection = Some(nudge_rect(initial_rect, dx, dy, bounds));
                    st.invalidate_preview();
                }
                DragOperation::ResizingSelection {
                    handle,
                    initial_rect,
                } => {
                    let resized = apply_resize_handle(initial_rect, handle, pt, bounds, 8.0);
                    st.resize_selection(resized);
                }
                DragOperation::DrawingAnnotation {
                    start_rel,
                    mut freehand_rel,
                    ..
                } => {
                    if let Some(sel) = st.selection {
                        let rel = Point::new(
                            (pt.x - sel.x).clamp(0.0, sel.width),
                            (pt.y - sel.y).clamp(0.0, sel.height),
                        );
                        if freehand_rel
                            .last()
                            .is_some_and(|last| (last.x - rel.x).hypot(last.y - rel.y) >= 2.0)
                        {
                            freehand_rel.push(rel);
                        }
                        st.drag = DragOperation::DrawingAnnotation {
                            start_rel,
                            current_rel: rel,
                            constrain_shape: event
                                .modifierFlags()
                                .contains(NSEventModifierFlags::Shift),
                            freehand_rel,
                        };
                    }
                }
                DragOperation::MovingAnnotation {
                    id,
                    start_rel,
                    before,
                } => {
                    if let Some(sel) = st.selection {
                        let rel = Point::new(pt.x - sel.x, pt.y - sel.y);
                        let dx = rel.x - start_rel.x;
                        let dy = rel.y - start_rel.y;
                        if let Some(item) = st.doc.get_by_id_mut(id) {
                            *item = before.clone();
                            item.translate(dx, dy);
                            st.invalidate_preview();
                        }
                    }
                }
                DragOperation::SelectingOcrText {
                    start,
                    moved: prev_moved,
                    ..
                } => {
                    let moved = prev_moved || (pt.x - start.x).hypot(pt.y - start.y) >= 3.0;
                    st.drag = DragOperation::SelectingOcrText {
                        start,
                        current: pt,
                        moved,
                    };
                    if moved
                        && let Some(sel) = st.selection
                        && let Some(ref ocr) = st.ocr_result
                    {
                        st.ocr_selection = select_ocr_by_drag(&ocr.lines, sel, start, pt);
                    }
                }
                DragOperation::None => {}
            }
        }
        if self.ivars().state.borrow().ocr_active {
            self.sync_ocr_controls();
        }
        self.redraw_chrome();
    }

    pub(super) fn handle_mouse_up(&self, event: &NSEvent) {
        let pt = self.local_point_from_event(event);
        let mut auto_launch: Option<OverlayInitialMode> = None;

        {
            let mut st = self.ivars().state.borrow_mut();
            st.cursor = pt;
            let drag = std::mem::replace(&mut st.drag, DragOperation::None);

            match drag {
                DragOperation::Selecting { moved, .. } => {
                    if !moved {
                        // Single click: lock directly onto the snapped window under cursor.
                        if st.hovered_snap.is_none() {
                            st.update_hover_snap();
                        }
                        if let Some((snap_rect, _)) = st.hovered_snap.clone() {
                            st.selection = Some(snap_rect);
                        }
                    } else if let Some(sel) = st.selection
                        && (sel.width < CLICK_DRAG_THRESHOLD || sel.height < CLICK_DRAG_THRESHOLD)
                    {
                        st.selection = None;
                        st.update_hover_snap();
                    }
                    if st.selection.is_some()
                        && matches!(
                            st.mode,
                            OverlayInitialMode::OcrPick
                                | OverlayInitialMode::ScrollPick
                                | OverlayInitialMode::RecordPick
                        )
                    {
                        auto_launch = Some(st.mode);
                    }
                }
                DragOperation::DrawingAnnotation {
                    start_rel,
                    mut freehand_rel,
                    ..
                } => {
                    st.draft_filtered_preview = None;
                    let Some(sel) = st.selection else { return };
                    let end = Point::new(
                        (pt.x - sel.x).clamp(0.0, sel.width),
                        (pt.y - sel.y).clamp(0.0, sel.height),
                    );
                    if freehand_rel.last().is_some_and(|p| *p != end) {
                        freehand_rel.push(end);
                    }
                    st.drag = DragOperation::DrawingAnnotation {
                        start_rel,
                        current_rel: end,
                        constrain_shape: event
                            .modifierFlags()
                            .contains(NSEventModifierFlags::Shift),
                        freehand_rel,
                    };
                    if let Some(item) = st.build_draft_annotation() {
                        let bb = item.bounding_box();
                        let keep = matches!(item.kind, AnnotationKind::Freehand { .. })
                            || bb.width >= 4.0
                            || bb.height >= 4.0;
                        if keep {
                            st.doc.push(item);
                            st.doc.selected_id = None;
                            st.invalidate_preview();
                        }
                    }
                    st.drag = DragOperation::None;
                }
                DragOperation::MovingAnnotation { id, before, .. } => {
                    if let Some(after) = st.doc.get_by_id(id).cloned() {
                        st.doc.commit_modify(id, before, after);
                        st.invalidate_preview();
                    }
                }
                DragOperation::SelectingOcrText { start, moved, .. } => {
                    if let Some(sel) = st.selection
                        && let Some(ref ocr) = st.ocr_result
                    {
                        if moved || (pt.x - start.x).hypot(pt.y - start.y) >= 3.0 {
                            st.ocr_selection = select_ocr_by_drag(&ocr.lines, sel, start, pt);
                        } else {
                            st.ocr_selection =
                                select_ocr_line_at(&ocr.lines, sel, pt).unwrap_or_default();
                        }
                    }
                }
                _ => {}
            }
        }

        if self.ivars().state.borrow().selection.is_none() {
            self.emit_action(OverlayAction::HoverDisplay(self.display_id()));
        }
        if let Some(mode) = auto_launch {
            match mode {
                OverlayInitialMode::OcrPick => self.trigger_ocr_pick_handoff(),
                OverlayInitialMode::ScrollPick => self.trigger_mode_handoff(true),
                OverlayInitialMode::RecordPick => self.trigger_mode_handoff(false),
                OverlayInitialMode::Snapshot => {}
            }
            return;
        }

        if self.ivars().state.borrow().ocr_active {
            self.sync_ocr_controls();
        }
        self.sync_toolbar_undo_redo();
        self.layout_toolbar();
        self.redraw_chrome();
    }

    pub(super) fn handle_right_mouse_down(&self, event: &NSEvent) {
        if self.ivars().text_view.borrow().is_some() {
            self.cancel_active_text_editor();
            return;
        }
        if self.ivars().state.borrow().ocr_active {
            self.exit_ocr_mode();
            return;
        }
        let pt = self.local_point_from_event(event);
        if self.is_review() {
            self.handle_toolbar_event(ToolbarEvent::SelectTool(AnnotationTool::Select));
            if let Some(tb) = self.ivars().toolbar_view.get() {
                tb.set_active_tool(AnnotationTool::Select)
            }
            return;
        }
        let had_selection = {
            let mut st = self.ivars().state.borrow_mut();
            if st.selection.is_some() {
                st.selection = None;
                st.doc.clear();
                st.active_tool = AnnotationTool::Select;
                st.cursor = pt;
                st.mouse_inside = true;
                st.snap_cycle_index = 0;
                st.update_hover_snap();
                st.invalidate_preview();
                true
            } else {
                false
            }
        };
        if had_selection {
            if let Some(tb) = self.ivars().toolbar_view.get() {
                tb.set_active_tool(AnnotationTool::Select);
            }
            self.sync_toolbar_undo_redo();
            self.hide_toolbar();
            self.redraw_chrome();
            self.emit_action(OverlayAction::HoverDisplay(self.display_id()));
        } else {
            self.emit_action(OverlayAction::CancelFromEmptyDisplay(self.display_id()));
        }
    }
}
