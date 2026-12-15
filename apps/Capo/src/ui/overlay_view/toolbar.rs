use super::*;

impl CapoOverlayView {
    pub(super) fn handle_toolbar_event(&self, ev: ToolbarEvent) {
        // Buttons can become first responder with Full Keyboard Access. Route the next
        // selection shortcut to the overlay, while leaving an active text editor in charge.
        if self.ivars().text_view.borrow().is_none()
            && let Some(window) = self.window()
        {
            window.makeFirstResponder(Some(self));
        }
        match ev {
            ToolbarEvent::SelectTool(t) => {
                self.commit_active_text_editor();
                self.cancel_ocr_timer();
                {
                    let mut st = self.ivars().state.borrow_mut();
                    st.clear_ocr_state();
                    st.active_tool = t;
                    if t != AnnotationTool::Select {
                        st.doc.selected_id = None;
                    }
                }
                self.layout_toolbar();
                self.redraw_chrome();
            }
            ToolbarEvent::SelectColor(c) => {
                let mut modified = false;
                {
                    let mut st = self.ivars().state.borrow_mut();
                    st.active_color = c;
                    if st.active_tool == AnnotationTool::Select
                        && let Some(id) = st.doc.selected_id
                        && let Some(before) = st.doc.get_by_id(id).cloned()
                    {
                        let mut after = before.clone();
                        after.color = c;
                        st.doc.commit_modify(id, before, after);
                        st.invalidate_preview();
                        modified = true;
                    }
                }
                if let Some(ref tv) = *self.ivars().text_view.borrow() {
                    let ns_col = NSColor::colorWithSRGBRed_green_blue_alpha(c.r, c.g, c.b, 1.0);
                    tv.setTextColor(Some(&ns_col));
                }
                if modified {
                    self.sync_toolbar_undo_redo();
                    self.redraw_chrome();
                }
            }
            ToolbarEvent::SelectStrokeWidth(w) => {
                let mut modified = false;
                {
                    let mut st = self.ivars().state.borrow_mut();
                    st.active_stroke_width = w;
                    if st.active_tool == AnnotationTool::Select
                        && let Some(id) = st.doc.selected_id
                        && let Some(before) = st.doc.get_by_id(id).cloned()
                    {
                        let mut after = before.clone();
                        after.stroke_width = w;
                        if let AnnotationKind::Spotlight {
                            ref mut dim_opacity,
                            ..
                        } = after.kind
                        {
                            *dim_opacity = st.spotlight_dim_opacity();
                        }
                        st.doc.commit_modify(id, before, after);
                        st.invalidate_preview();
                        modified = true;
                    }
                }
                if let Some(ref tv) = *self.ivars().text_view.borrow() {
                    let sz = (12.0 + w * 2.5).clamp(14.0, 32.0);
                    tv.setFont(Some(&NSFont::systemFontOfSize(sz)));
                }
                if modified {
                    self.sync_toolbar_undo_redo();
                }
                self.redraw_chrome();
            }
            ToolbarEvent::SelectRedactMode(mode) => {
                self.ivars().state.borrow_mut().active_redact_mode = mode;
                self.redraw_chrome();
            }
            ToolbarEvent::SelectSpotlightShape(shape) => {
                self.ivars().state.borrow_mut().active_spotlight_shape = shape;
                self.redraw_chrome();
            }
            ToolbarEvent::Undo => {
                self.commit_active_text_editor();
                let mut st = self.ivars().state.borrow_mut();
                if st.doc.undo() {
                    st.invalidate_preview();
                }
                drop(st);
                self.sync_toolbar_undo_redo();
                self.redraw_chrome();
            }
            ToolbarEvent::Redo => {
                self.commit_active_text_editor();
                let mut st = self.ivars().state.borrow_mut();
                if st.doc.redo() {
                    st.invalidate_preview();
                }
                drop(st);
                self.sync_toolbar_undo_redo();
                self.redraw_chrome();
            }
            ToolbarEvent::ToggleOcr => {
                self.commit_active_text_editor();
                self.toggle_ocr_mode();
            }
            ToolbarEvent::OcrCopy => {
                self.copy_ocr_selection_and_finish();
            }
            ToolbarEvent::OcrSelectAll => {
                self.select_all_recognized_text();
            }
            ToolbarEvent::OcrOpenPanel => {
                let ocr_opt = self.ivars().state.borrow().ocr_result.clone();
                if let Some(ocr) = ocr_opt {
                    self.cancel_ocr_timer();
                    self.emit_action(OverlayAction::OpenOcrPanel(ocr));
                }
            }
            ToolbarEvent::StartScrollCapture => self.trigger_mode_handoff(true),
            ToolbarEvent::StartRecording => self.trigger_mode_handoff(false),
            ToolbarEvent::Pin => {
                self.commit_active_text_editor();
                self.trigger_export_action(ExportVerb::Pin);
            }
            ToolbarEvent::Save => {
                self.commit_active_text_editor();
                self.trigger_export_action(ExportVerb::Save);
            }
            ToolbarEvent::Copy => {
                self.commit_active_text_editor();
                self.trigger_export_action(ExportVerb::Copy);
            }
            ToolbarEvent::Cancel => {
                self.cancel_active_text_editor();
                self.cancel_ocr_timer();
                self.emit_action(OverlayAction::Cancel);
            }
        }
    }

    pub(super) fn sync_toolbar_undo_redo(&self) {
        let (can_undo, can_redo) = {
            let st = self.ivars().state.borrow();
            (st.doc.can_undo(), st.doc.can_redo())
        };
        if let Some(tb) = self.ivars().toolbar_view.get() {
            tb.set_undo_redo_enabled(can_undo, can_redo);
        }
    }

    pub(super) fn layout_toolbar(&self) {
        let (selection, bounds, mode) = {
            let st = self.ivars().state.borrow();
            (st.selection, st.display_local_bounds, st.mode)
        };
        let (Some(sel), OverlayInitialMode::Snapshot) = (selection, mode) else {
            if let Some(tb) = self.ivars().toolbar_view.get() {
                tb.setHidden(true);
            }
            return;
        };
        let review = self.is_review();
        let host = if review {
            self.window().and_then(|w| w.contentView())
        } else {
            None
        };
        let parent: &NSView = host.as_deref().unwrap_or(self);
        let width = parent.bounds().size.width;
        let tb = self.ivars().toolbar_view.get_or_init(|| {
            let owner = Weak::new(self);
            let tb = CapoToolbarView::new(
                move |event| {
                    if let Some(view) = owner.load() {
                        view.handle_toolbar_event(event);
                    }
                },
                width - 20.0,
                !review,
                self.ivars().mtm,
            );
            // Keyboard shortcuts can select a tool or enter OCR before the first mouse-up.
            let st = self.ivars().state.borrow();
            if st.active_tool != AnnotationTool::Select {
                tb.set_active_tool(st.active_tool);
            }
            tb.set_ocr_active(
                st.ocr_active,
                st.ocr_result.is_some(),
                !st.ocr_selection.is_empty(),
            );
            tb.set_undo_redo_enabled(st.doc.can_undo(), st.doc.can_redo());
            drop(st);
            parent.addSubview(&tb);
            tb
        });
        let size = tb.size_for_current_state();
        let placed = if review {
            Rect::new(
                ((width - size.width) * 0.5).round(),
                review::toolbar_y(tb.maximum_height(), size.height),
                size.width,
                size.height,
            )
        } else {
            place_toolbar_rect(sel, size, bounds, 10.)
        };
        tb.setFrame(CGRect::new(
            CGPoint::new(placed.x, placed.y),
            CGSize::new(placed.width, placed.height),
        ));
        tb.setHidden(false);
    }

    pub(super) fn hide_toolbar(&self) {
        crate::ui::icons::hide_tooltip();
        if let Some(tb) = self.ivars().toolbar_view.get() {
            tb.setHidden(true);
        }
    }

    pub(super) fn redraw_chrome(&self) {
        self.ivars().chrome_view.setNeedsDisplay(true);
    }

    pub(super) fn trigger_export_action(&self, verb: ExportVerb) {
        let action = self.ivars().state.borrow().export_action(verb);
        self.emit_action(action);
    }

    pub(super) fn trigger_mode_handoff(&self, is_scroll: bool) {
        if self.is_review() {
            return;
        }
        let action = self.ivars().state.borrow().mode_handoff(is_scroll);
        self.emit_action(action);
    }

    pub(super) fn trigger_ocr_pick_handoff(&self) {
        let action = {
            let st = self.ivars().state.borrow();
            let rect = st.capture_rect();
            match st.render_crop(rect) {
                Some(img) => OverlayAction::RecognizeText(img),
                None => OverlayAction::ExportFailed,
            }
        };
        self.emit_action(action);
    }

    pub(super) fn emit_action(&self, action: OverlayAction) {
        let callbacks = Rc::clone(&self.ivars().on_action);
        if let Some(ref cb) = *callbacks.borrow() {
            cb(action);
        }
    }
}
