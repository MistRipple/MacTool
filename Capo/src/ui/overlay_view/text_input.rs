use super::*;

impl CapoOverlayView {
    pub(super) fn begin_text_editor(&self, rel_origin: Point, sel: Rect) {
        self.commit_active_text_editor();
        let mtm = self.ivars().mtm;
        let (color, stroke_w) = {
            let mut st = self.ivars().state.borrow_mut();
            st.active_text_origin_rel = Some(rel_origin);
            (st.active_color, st.active_stroke_width)
        };
        let font_size = (12.0 + stroke_w * 2.5).clamp(14.0, 32.0);
        let init_w = (sel.width - rel_origin.x).clamp(1.0, 260.0);
        let init_h = (font_size * 1.6).max(28.0);
        let frame = CGRect::new(
            CGPoint::new(sel.x + rel_origin.x, sel.y + rel_origin.y),
            CGSize::new(init_w, init_h),
        );

        let tv = NSTextView::initUsingTextLayoutManager(mtm.alloc::<NSTextView>(), false);
        tv.setFrame(frame);
        tv.setTextContainerInset(CGSize::new(0.0, ANNOTATION_VERTICAL_INSET));
        if let Some(tc) = unsafe { tv.textContainer() } {
            tc.setWidthTracksTextView(false);
            tc.setHeightTracksTextView(false);
            tc.setLineFragmentPadding(ANNOTATION_LINE_PADDING);
            tc.setSize(CGSize::new(init_w, f64::MAX));
        }
        tv.setDrawsBackground(false);
        tv.setRichText(false);
        tv.setAllowsUndo(true);
        tv.setFont(Some(&NSFont::systemFontOfSize(font_size)));
        let ns_col = NSColor::colorWithSRGBRed_green_blue_alpha(color.r, color.g, color.b, 1.0);
        tv.setTextColor(Some(&ns_col));
        tv.setInsertionPointColor(Some(&ns_col));
        tv.setWantsLayer(true);
        if let Some(layer) = tv.layer() {
            layer.setBorderWidth(1.5);
            let border = objc2_core_graphics::CGColor::new_srgb(0.18, 0.68, 1.0, 0.92);
            layer.setBorderColor(Some(&border));
            let bg = objc2_core_graphics::CGColor::new_srgb(0.08, 0.10, 0.14, 0.24);
            layer.setBackgroundColor(Some(&bg));
            layer.setCornerRadius(5.0);
        }

        let owner = Weak::new(self);
        let commit_owner = owner.clone();
        let cancel_owner = owner.clone();
        let delegate = TextEditorDelegate::new(
            move || {
                if let Some(view) = owner.load() {
                    view.resize_active_text_editor();
                }
            },
            move || {
                if let Some(view) = commit_owner.load() {
                    view.commit_active_text_editor();
                }
            },
            move || {
                if let Some(view) = cancel_owner.load() {
                    view.cancel_active_text_editor();
                }
            },
            mtm,
        );
        let proto: &ProtocolObject<dyn NSTextViewDelegate> = ProtocolObject::from_ref(&*delegate);
        tv.setDelegate(Some(proto));

        self.addSubview(&tv);
        if let Some(win) = self.window() {
            let _ = win.makeFirstResponder(Some(&tv));
        }
        *self.ivars().text_view.borrow_mut() = Some(tv);
        *self.ivars().text_delegate.borrow_mut() = Some(delegate);
    }

    pub(super) fn resize_active_text_editor(&self) {
        let Some(ref tv) = *self.ivars().text_view.borrow() else {
            return;
        };
        let Some(lm) = (unsafe { tv.layoutManager() }) else {
            return;
        };
        let Some(tc) = (unsafe { tv.textContainer() }) else {
            return;
        };
        let mut frame = tv.frame();
        let available = self
            .ivars()
            .state
            .borrow()
            .selection
            .map(|s| (s.max_x() - frame.origin.x).max(1.0))
            .unwrap_or(frame.size.width);
        // Measure at the selection edge first so pasting a paragraph can grow the editor.
        tc.setSize(CGSize::new(available, f64::MAX));
        lm.ensureLayoutForTextContainer(&tc);
        let used = lm.usedRectForTextContainer(&tc);
        frame.size.width = (used.max().x + ANNOTATION_LINE_PADDING)
            .ceil()
            .max(80.0)
            .min(available);
        tc.setSize(CGSize::new(frame.size.width, f64::MAX));
        lm.ensureLayoutForTextContainer(&tc);
        let height = lm
            .usedRectForTextContainer(&tc)
            .max()
            .y
            .max(lm.extraLineFragmentUsedRect().max().y);
        frame.size.height = (height.ceil() + 2.0 * ANNOTATION_VERTICAL_INSET).max(28.0);
        tv.setFrame(frame);
    }

    pub(super) fn commit_active_text_editor(&self) {
        self.resize_active_text_editor();
        let tv_opt = self.ivars().text_view.borrow_mut().take();
        let _del = self.ivars().text_delegate.borrow_mut().take();
        let Some(tv) = tv_opt else {
            return;
        };

        let text = tv.string().to_string();
        let frame = tv.frame();
        tv.removeFromSuperview();

        if let Some(win) = self.window() {
            let _ = win.makeFirstResponder(Some(self));
        }

        if !text.trim().is_empty() {
            let mut st = self.ivars().state.borrow_mut();
            if let Some(origin_rel) = st.active_text_origin_rel.take() {
                let color = st.active_color;
                let sw = st.active_stroke_width;
                let font_size = (12.0 + sw * 2.5).clamp(14.0, 32.0);
                st.doc.push(AnnotationItem {
                    id: 0,
                    color,
                    stroke_width: sw,
                    kind: AnnotationKind::Text {
                        origin: origin_rel,
                        text,
                        font_size,
                        measured_size: (frame.size.width, frame.size.height),
                    },
                });
                st.doc.selected_id = None;
                st.invalidate_preview();
            }
        } else {
            self.ivars().state.borrow_mut().active_text_origin_rel = None;
        }
        self.sync_toolbar_undo_redo();
        self.redraw_chrome();
    }

    pub(super) fn cancel_active_text_editor(&self) {
        if let Some(tv) = self.ivars().text_view.borrow_mut().take() {
            tv.removeFromSuperview();
        }
        *self.ivars().text_delegate.borrow_mut() = None;
        self.ivars().state.borrow_mut().active_text_origin_rel = None;
        if let Some(win) = self.window() {
            let _ = win.makeFirstResponder(Some(self));
        }
        self.redraw_chrome();
    }
}
