//! A stitched image is one fixed document. AppKit scrolls the document in points,
//! while annotations and exports stay in the original image coordinate system.
use super::*;
use crate::ui::overlay_window::CapoOverlayWindow;
use objc2::sel;
use objc2_app_kit::{
    NSBezelStyle, NSButton, NSScrollView, NSScrollerStyle, NSTextAlignment, NSTextField,
    NSViewBoundsDidChangeNotification,
};
use objc2_foundation::NSNotificationCenter;

#[derive(Clone, Copy)]
pub(super) struct Review {
    pub pin_rect: Rect,
    pub native_scale: f64,
    pub slice: Rect,
}

impl CapoOverlayWindow {
    pub fn scroll_editor(
        screen: CGRect,
        capture: &DisplayCapture,
        pin_rect: Rect,
        partial: bool,
        double_click_copies: bool,
        callback: OverlayActionCallback,
        mtm: MainThreadMarker,
    ) -> Option<Retained<Self>> {
        let win = Self::new(screen, mtm);
        win.setBackgroundColor(Some(&NSColor::windowBackgroundColor()));
        let size = screen.size;
        let root = NSView::initWithFrame(mtm.alloc(), CGRect::new(CGPoint::ZERO, size));
        let native_scale = capture.backing_scale.max(1.);
        let display_scale = win.backingScaleFactor().max(1.);
        let scale = display_scale.max(capture.pixel_width as f64 / (size.width - 48.).max(1.));
        let width = capture.pixel_width as f64 / scale;
        let height = capture.pixel_height as f64 / scale;
        let bounds = Rect::new(0., 0., width, height);
        let mut state = SharedOverlayState::new(
            capture,
            bounds,
            Vec::new(),
            OverlayInitialMode::Snapshot,
            double_click_copies,
        );
        state.backing_scale = scale;
        state.review = Some(Review {
            pin_rect,
            native_scale,
            slice: Rect::new(0., 0., 0., 0.),
        });
        let editor = CapoOverlayView::from_state(state, callback, mtm);
        let scroll = NSScrollView::initWithFrame(mtm.alloc(), CGRect::ZERO);
        scroll.setDrawsBackground(false);
        scroll.setScrollerStyle(NSScrollerStyle::Overlay);
        scroll.setHasVerticalScroller(true);
        scroll.setHasHorizontalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setDocumentView(Some(&editor));
        scroll.setAllowsMagnification(true);
        scroll.setMinMagnification(1.);
        scroll.setMaxMagnification(4.0_f64.max(scale / display_scale));
        root.addSubview(&scroll);
        win.install_editor(&root, &editor);
        editor.set_initial_full_selection();
        // Reserve the tallest tool palette so switching tools never moves the image.
        let bar = editor.ivars().toolbar_view.get()?;
        let bottom = 2. * bar.frame().origin.y + bar.maximum_height();
        let safe_top = win.screen().map_or(0., |s| s.safeAreaInsets().top);
        let top = safe_top + 48.;
        let available = (size.height - top - bottom).max(1.);
        let shown = height.min(available);
        let frame = CGRect::new(
            CGPoint::new(
                ((size.width - width) * 0.5).floor(),
                bottom + ((available - shown) * 0.5).floor(),
            ),
            CGSize::new(width, shown),
        );
        scroll.setFrame(frame);
        editor.scrollPoint(CGPoint::ZERO);
        let lang = current_lang();
        let title = lang.pick("长截图预览", "Scrolling Screenshot");
        let hint = if partial {
            lang.pick("仅已拼接部分", "Stitched portion only")
        } else if height > shown {
            lang.pick("滚动查看", "Scroll to review")
        } else {
            lang.pick("可直接标注", "Ready to annotate")
        };
        let dimensions = format!("{} × {} px", capture.pixel_width, capture.pixel_height);
        let text = if size.width < 620. {
            format!("{dimensions}  ·  {hint}")
        } else {
            format!("{title}   ·   {dimensions}   ·   {hint}")
        };
        let label = NSTextField::labelWithString(&NSString::from_str(&text), mtm);
        label.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(
            13., 0.23,
        )));
        label.setTextColor(Some(&NSColor::labelColor()));
        let center_y = size.height - safe_top - 24.;
        let inset = if size.width >= 780. { 168. } else { 18. };
        label.setAlignment(NSTextAlignment::Center);
        label.setFrame(CGRect::new(
            CGPoint::new(inset, center_y - 10.),
            CGSize::new((size.width - inset - 168.).max(1.), 20.),
        ));
        root.addSubview(&label);
        for (name, tip, action, x, width) in [
            (
                lang.pick("适宽", "Fit"),
                lang.pick("适应宽度", "Fit Width"),
                sel!(fitReview:),
                160.,
                68.,
            ),
            (
                "100%",
                lang.pick("原始像素 (⌘0)", "Actual Pixels (⌘0)"),
                sel!(actualPixels:),
                88.,
                72.,
            ),
        ] {
            // SAFETY: both actions take a single sender and target the document in this window.
            let button = unsafe {
                NSButton::buttonWithTitle_target_action(
                    &NSString::from_str(name),
                    Some(&editor),
                    Some(action),
                    mtm,
                )
            };
            button.setBezelStyle(NSBezelStyle::Push);
            button.setToolTip(Some(&NSString::from_str(tip)));
            button.setFrame(CGRect::new(
                CGPoint::new(size.width - x, center_y - 14.),
                CGSize::new(width, 28.),
            ));
            root.addSubview(&button);
        }
        editor.sync_review_viewport();
        let ready = editor.ivars().state.borrow().review?.slice.height > 0.;
        ready.then_some(win)
    }
}

impl CapoOverlayView {
    pub(crate) fn is_review(&self) -> bool {
        self.ivars().state.borrow().review.is_some()
    }

    /// Magnification 1 is the initial fitted document. Actual size instead maps
    /// each source pixel to one physical pixel of the current display.
    pub(super) fn zoom_review(&self, actual: bool) {
        let (Some(scroll), Some(window)) = (self.enclosingScrollView(), self.window()) else {
            return;
        };
        let scale = self.ivars().state.borrow().backing_scale;
        let zoom = if actual {
            scale / window.backingScaleFactor().max(1.)
        } else {
            1.
        };
        let rect = self.visibleRect();
        let center = CGPoint::new(
            rect.origin.x + rect.size.width / 2.,
            rect.origin.y + rect.size.height / 2.,
        );
        scroll.setMagnification_centeredAtPoint(zoom, center);
        if actual {
            let p = self.visibleRect().origin;
            self.scrollPoint(CGPoint::new(
                (p.x * scale).round() / scale,
                (p.y * scale).round() / scale,
            ));
        }
        self.sync_review_viewport();
        self.focus_for_input();
    }

    pub(super) fn observe_review_viewport(&self) {
        let center = NSNotificationCenter::defaultCenter();
        let name = Some(unsafe { NSViewBoundsDidChangeNotification });
        // SAFETY: the editor implements reviewViewportChanged: on the main thread.
        // Replace the old observation on reattachment, or just remove it on close.
        unsafe { center.removeObserver_name_object(self, name, None) };
        if self.window().is_some()
            && let Some(scroll) = self.enclosingScrollView()
        {
            let clip = scroll.contentView();
            clip.setPostsBoundsChangedNotifications(true);
            unsafe {
                center.addObserver_selector_name_object(
                    self,
                    sel!(reviewViewportChanged:),
                    name,
                    Some(&clip),
                );
            }
        }
    }

    /// Keep the hosted image and drawing surfaces bounded even for 32k-pixel
    /// captures. Round outwards in source pixels to avoid seams on Retina.
    pub(super) fn sync_review_viewport(&self) {
        let visible = self.visibleRect();
        let (rect, crop) = {
            let mut st = self.ivars().state.borrow_mut();
            let Some(review) = st.review else { return };
            let scale = st.backing_scale;
            let h = CGImage::height(Some(&st.source_image)) as f64;
            let w = CGImage::width(Some(&st.source_image)) as f64;
            let page = (visible.size.height * scale).ceil();
            if page <= 0. {
                return;
            }
            let top = (visible.origin.y * scale).floor().clamp(0., h);
            let end = (visible.max().y * scale).ceil().clamp(0., h);
            if end <= top {
                return;
            }
            let step = (page / 4.).ceil().max(1.);
            let start = ((top / step).floor() * step - step).max(0.);
            let bottom = ((end / step).ceil() * step + step).min(h);
            let slice = Rect::new(0., start / scale, w / scale, (bottom - start) / scale);
            if slice == review.slice {
                return;
            }
            let Some(crop) = CGImage::with_image_in_rect(
                Some(&st.source_image),
                CGRect::new(CGPoint::new(0., start), CGSize::new(w, bottom - start)),
            ) else {
                return;
            };
            st.review = Some(Review { slice, ..review });
            st.preview_dirty = true;
            (
                CGRect::new(
                    CGPoint::new(0., slice.y),
                    CGSize::new(slice.width, slice.height),
                ),
                crop,
            )
        };
        let backdrop = &self.ivars().backdrop_host_view;
        let chrome = &self.ivars().chrome_view;
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        // AppKit positions the hosted layer in document coordinates along with its view.
        backdrop.setFrame(rect);
        if let Some(layer) = backdrop.layer() {
            Self::set_backdrop(&layer, &crop);
        }
        chrome.setFrame(rect);
        chrome.setBounds(rect);
        chrome.setNeedsDisplay(true);
        CATransaction::commit();
    }
}
