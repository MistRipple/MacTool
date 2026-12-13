use super::*;

impl CapoOverlayView {
    pub(super) fn cancel_ocr_timer(&self) {
        if let Some(timer) = self.ivars().ocr_poll_timer.borrow_mut().take() {
            timer.invalidate();
        }
    }

    pub(super) fn exit_ocr_mode(&self) {
        self.cancel_ocr_timer();
        self.ivars().state.borrow_mut().clear_ocr_state();
        self.sync_ocr_controls();
        self.layout_toolbar();
        self.redraw_chrome();
    }

    pub(super) fn toggle_ocr_mode(&self) {
        if self.ivars().state.borrow().mode != OverlayInitialMode::Snapshot {
            return;
        }
        if self.ivars().state.borrow().ocr_active {
            self.exit_ocr_mode();
            return;
        }
        let rect = {
            let mut st = self.ivars().state.borrow_mut();
            let rect = st.capture_rect();
            st.selection = Some(rect);
            st.active_tool = AnnotationTool::Select;
            st.doc.selected_id = None;
            st.drag = DragOperation::None;
            st.draft_filtered_preview = None;
            st.ocr_active = true;
            st.ocr_selection = OcrSelection::default();
            st.ocr_status_hint = None;
            if st.ocr_result_rect != Some(rect) {
                st.ocr_result = None;
                st.ocr_result_rect = None;
            }
            st.ocr_loading = st.ocr_result.is_none();
            rect
        };
        self.sync_ocr_controls();
        self.layout_toolbar();
        self.redraw_chrome();
        if !self.ivars().state.borrow().ocr_loading {
            return;
        }
        let img = self.ivars().state.borrow().render_crop(rect);
        let Some(img) = img else {
            self.exit_ocr_mode();
            self.emit_action(OverlayAction::ExportFailed);
            return;
        };
        let task = start_ocr(img);
        let owner = Weak::new(self);
        let block = RcBlock::new(move |timer: std::ptr::NonNull<NSTimer>| {
            let Some(view) = owner.load() else {
                unsafe { timer.as_ref() }.invalidate();
                return;
            };
            let outcome = match task.try_recv() {
                Ok(res) => res,
                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => Err(current_lang()
                    .pick(
                        "文字识别任务异常中断",
                        "Text recognition stopped unexpectedly",
                    )
                    .to_owned()),
            };
            unsafe { timer.as_ref() }.invalidate();
            view.ivars().ocr_poll_timer.borrow_mut().take();
            let lang = current_lang();
            {
                let mut st = view.ivars().state.borrow_mut();
                if !st.ocr_active {
                    return;
                }
                st.ocr_loading = false;
                match outcome {
                    Ok(ocr) if !ocr.lines.is_empty() => {
                        st.ocr_result_rect = Some(rect);
                        st.ocr_result = Some(ocr);
                        st.ocr_status_hint = None;
                    }
                    Ok(_) => {
                        st.ocr_result = None;
                        st.ocr_status_hint = Some(
                            lang.pick("选区内未识别到文字", "No text recognized in selection")
                                .to_string(),
                        );
                    }
                    Err(e) => {
                        st.ocr_result = None;
                        st.ocr_status_hint = Some(e);
                    }
                }
            }
            view.sync_ocr_controls();
            view.redraw_chrome();
        });
        let timer =
            unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.04, true, &block) };
        *self.ivars().ocr_poll_timer.borrow_mut() = Some(timer);
    }

    pub(super) fn sync_ocr_controls(&self) {
        let st = self.ivars().state.borrow();
        if let Some(tb) = self.ivars().toolbar_view.get() {
            tb.set_ocr_active(
                st.ocr_active,
                st.ocr_result.is_some(),
                !st.ocr_selection.is_empty(),
            );
        }
    }

    pub(super) fn select_all_recognized_text(&self) {
        {
            let mut st = self.ivars().state.borrow_mut();
            if let (Some(rect), Some(result)) = (st.selection, &st.ocr_result) {
                st.ocr_selection = select_all_ocr(&result.lines, rect);
            }
        }
        self.sync_ocr_controls();
        self.redraw_chrome();
    }

    pub(super) fn copy_ocr_selection_and_finish(&self) {
        let text = {
            let st = self.ivars().state.borrow();
            if !st.ocr_selection.is_empty() {
                Some(st.ocr_selection.text.clone())
            } else {
                st.ocr_result
                    .as_ref()
                    .filter(|r| !r.full_text.trim().is_empty())
                    .map(|r| r.full_text.clone())
            }
        };
        if let Some(t) = text {
            self.cancel_ocr_timer();
            self.emit_action(OverlayAction::CopyText(t));
        }
    }
}
