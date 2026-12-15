use super::*;

impl CapoOverlayView {
    pub(super) fn handle_key_down(&self, event: &NSEvent) {
        let mods = event.modifierFlags();
        let cmd = mods.contains(NSEventModifierFlags::Command);
        let shift = mods.contains(NSEventModifierFlags::Shift);
        let code = event.keyCode();
        // Text bounds belong to the frozen crop. Keep editing and nudging out of this mode.
        if self.ivars().state.borrow().ocr_active
            && (matches!(code, 51 | 117 | 123..=126) || (code == 6 && cmd) || (code == 8 && !cmd))
        {
            return;
        }

        match code {
            29 if cmd && self.is_review() => self.show_actual_pixels(),
            // Escape -> cancel text / exit OCR mode / exit capture
            53 => {
                if self.ivars().text_view.borrow().is_some() {
                    self.cancel_active_text_editor();
                } else if self.ivars().state.borrow().ocr_active {
                    self.exit_ocr_mode();
                } else {
                    self.emit_action(OverlayAction::Cancel);
                }
            }
            // Return / Enter -> copy OCR text if in OCR mode, else copy & exit (or launch scroll/record)
            36 | 76 => {
                if self.ivars().state.borrow().ocr_active {
                    self.copy_ocr_selection_and_finish();
                    return;
                }
                let mode = self.ivars().state.borrow().mode;
                match mode {
                    OverlayInitialMode::Snapshot => self.trigger_export_action(ExportVerb::Copy),
                    OverlayInitialMode::OcrPick => self.trigger_ocr_pick_handoff(),
                    OverlayInitialMode::ScrollPick => self.trigger_mode_handoff(true),
                    OverlayInitialMode::RecordPick => self.trigger_mode_handoff(false),
                }
            }
            // Cmd+A -> Select all recognized text in OCR mode
            0 if cmd => {
                if self.ivars().state.borrow().ocr_active {
                    self.select_all_recognized_text();
                }
            }
            // Tab -> cycle overlapping snapped windows / full display
            48 => {
                let mut st = self.ivars().state.borrow_mut();
                if st.mouse_inside
                    && st.selection.is_none()
                    && matches!(st.drag, DragOperation::None)
                {
                    st.cycle_hover_snap();
                }
                drop(st);
                self.redraw_chrome();
            }
            // C -> copy pixel color under cursor (when no Cmd) or Cmd+C copy OCR text / cropped image
            8 => {
                if cmd {
                    let (ocr_active, mode) = {
                        let st = self.ivars().state.borrow();
                        (st.ocr_active, st.mode)
                    };
                    if ocr_active {
                        self.copy_ocr_selection_and_finish();
                    } else if mode == OverlayInitialMode::OcrPick {
                        self.trigger_ocr_pick_handoff();
                    } else {
                        self.trigger_export_action(ExportVerb::Copy);
                    }
                } else {
                    let color_str = {
                        let st = self.ivars().state.borrow();
                        let fmt = st.color_format;
                        st.sample_cursor_color()
                            .map(|(_, _, rgb, _)| rgb.format(fmt))
                    };
                    if let Some(s) = color_str {
                        self.emit_action(OverlayAction::CopyColor(s));
                    }
                }
            }
            // Cmd+S -> save image
            1 if cmd => {
                self.trigger_export_action(ExportVerb::Save);
            }
            // Cmd+P -> pin image
            35 if cmd => {
                self.trigger_export_action(ExportVerb::Pin);
            }
            // Cmd+O -> Toggle in-screenshot Live-Text Vision OCR (or run immediate OCR in OcrPick mode)
            31 if cmd => {
                if self.ivars().state.borrow().mode == OverlayInitialMode::OcrPick {
                    self.trigger_ocr_pick_handoff();
                } else {
                    self.commit_active_text_editor();
                    self.toggle_ocr_mode();
                }
            }
            // Cmd+Z / Shift+Cmd+Z -> Undo / Redo
            6 if cmd => {
                let mut st = self.ivars().state.borrow_mut();
                let changed = if shift { st.doc.redo() } else { st.doc.undo() };
                if changed {
                    st.invalidate_preview();
                }
                drop(st);
                self.sync_toolbar_undo_redo();
                self.redraw_chrome();
            }
            // Backspace / Delete -> remove selected annotation
            51 | 117 => {
                let mut st = self.ivars().state.borrow_mut();
                if let Some(id) = st.doc.selected_id
                    && st.doc.remove_by_id(id)
                {
                    st.invalidate_preview();
                }
                drop(st);
                self.sync_toolbar_undo_redo();
                self.redraw_chrome();
            }
            // Arrow keys -> 1px / 10px selection nudge
            123..=126 if !self.is_review() => {
                let step = if shift { 10.0 } else { 1.0 };
                let (dx, dy) = match code {
                    123 => (-step, 0.0),
                    124 => (step, 0.0),
                    126 => (0.0, -step),
                    125 => (0.0, step),
                    _ => (0.0, 0.0),
                };
                let mut st = self.ivars().state.borrow_mut();
                if let Some(sel) = st.selection {
                    let bounds = st.display_local_bounds;
                    st.selection = Some(nudge_rect(sel, dx, dy, bounds));
                    st.invalidate_preview();
                }
                drop(st);
                self.layout_toolbar();
                self.redraw_chrome();
            }
            // Number keys 1..9 quick tool selection when selection exists
            18 | 19 | 20 | 21 | 23 | 22 | 26 | 28 | 25 if !cmd => {
                let tool = match code {
                    18 => AnnotationTool::Rect,
                    19 => AnnotationTool::Ellipse,
                    20 => AnnotationTool::Arrow,
                    21 => AnnotationTool::Pen,
                    23 => AnnotationTool::Mosaic,
                    22 => AnnotationTool::Blur,
                    26 => AnnotationTool::Spotlight,
                    28 => AnnotationTool::StepCounter,
                    25 => AnnotationTool::Text,
                    _ => AnnotationTool::Select,
                };
                let next = {
                    let st = self.ivars().state.borrow();
                    if st.selection.is_none() {
                        return;
                    }
                    if st.active_tool == tool {
                        AnnotationTool::Select
                    } else {
                        tool
                    }
                };
                if let Some(tb) = self.ivars().toolbar_view.get() {
                    tb.set_active_tool(next);
                }
                self.handle_toolbar_event(ToolbarEvent::SelectTool(next));
            }
            _ => {}
        }
    }
}
