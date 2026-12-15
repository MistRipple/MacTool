//! Only the visible band and its annotations get a backing surface. Translate
//! viewport changes into document coordinates without resizing the document.
use super::*;
use objc2_app_kit::NSClipView;

// NSClipView normally aligns smaller documents to the top-left. Center them
// in document coordinates so zooming, hit testing and scrolling stay in sync.
define_class!(
    #[unsafe(super(NSClipView))]
    #[thread_kind = MainThreadOnly]
    pub(super) struct ReviewClip;
    unsafe impl NSObjectProtocol for ReviewClip {}
    impl ReviewClip {
        #[unsafe(method(constrainBoundsRect:))]
        fn constrain_bounds(&self, proposed: CGRect) -> CGRect {
            let mut bounds: CGRect = unsafe { msg_send![super(self), constrainBoundsRect: proposed] };
            if let Some(doc) = self.documentView() {
                let size = doc.frame().size;
                if size.width < bounds.size.width {
                    bounds.origin.x = (size.width - bounds.size.width) * 0.5;
                }
                if size.height < bounds.size.height {
                    bounds.origin.y = (size.height - bounds.size.height) * 0.5;
                }
            }
            bounds
        }
    }
);

impl ReviewContent {
    fn actual_zoom(&self) -> f64 {
        let source = self.ivars().editor.ivars().state.borrow().backing_scale;
        let display = self.window().map_or(source, |w| w.backingScaleFactor());
        source / display.max(1.)
    }

    pub(super) fn layout_document(&self, initial: bool) {
        let iv = self.ivars();
        if self.window().is_none() || iv.laying_out.replace(true) {
            return;
        }
        let size = self.bounds().size;
        let editor = &iv.editor;
        let scroll = &iv.scroll;
        let doc = editor.bounds().size;
        let previous = editor.visibleRect();
        // Keep the first/last row in view at the edges. Elsewhere preserve the
        // source location being edited, even when the visible height changes.
        let y = if initial || previous.origin.y <= 0.5 {
            0.
        } else if previous.max().y >= doc.height - 0.5 {
            doc.height
        } else {
            previous.origin.y + previous.size.height / 2.
        };
        let anchor = CGPoint::new(previous.origin.x + previous.size.width / 2., y);
        let width = (size.width - 2. * PADDING).max(1.);
        let center_y = size.height - HEADER / 2.;
        iv.info.setFrame(CGRect::new(
            CGPoint::new(PADDING, center_y - 9.),
            CGSize::new((width - CONTROLS - 8.).max(1.), 18.),
        ));
        iv.modes.setFrame(CGRect::new(
            CGPoint::new(size.width - PADDING - CONTROLS, center_y - 14.),
            CGSize::new(CONTROLS, 28.),
        ));
        editor.layout_toolbar();
        let bottom = self.footer();
        scroll.setFrame(CGRect::new(
            CGPoint::new(PADDING, bottom),
            CGSize::new(width, (size.height - HEADER - bottom).max(1.)),
        ));

        let fit = scroll.contentSize().width / doc.width;
        let actual = self.actual_zoom();
        let zoom = match iv.modes.selectedSegment() {
            FIT => fit,
            ACTUAL => actual,
            _ => scroll.magnification(),
        };
        scroll.setMinMagnification(fit.min(actual).min(zoom));
        scroll.setMaxMagnification(fit.max(4. * actual).max(zoom));
        scroll.setMagnification_centeredAtPoint(zoom, anchor);
        iv.applied_zoom.set(scroll.magnification());
        let visible = scroll.contentView().bounds().size;
        let scale = editor.ivars().state.borrow().backing_scale;
        let origin = |p: f64, viewport: f64, total: f64| {
            if viewport >= total {
                return (total - viewport) * 0.5;
            }
            ((p - viewport / 2.) * scale)
                .round()
                .clamp(0., (total - viewport) * scale)
                / scale
        };
        editor.scrollPoint(CGPoint::new(
            origin(anchor.x, visible.width, doc.width),
            origin(anchor.y, visible.height, doc.height),
        ));
        iv.laying_out.set(false);
        self.update_viewport();
    }

    pub(super) fn update_viewport(&self) {
        let iv = self.ivars();
        let zoom = iv.scroll.magnification();
        // Pinch gestures temporarily take over until a mode is explicitly selected.
        if (zoom - iv.applied_zoom.replace(zoom)).abs() > 1e-6 {
            iv.modes.setSelectedSegment(-1);
        }
        let percent = (100. * zoom / self.actual_zoom()).round() as usize;
        if iv.percent.replace(percent) != percent {
            iv.info.setStringValue(&NSString::from_str(&format!(
                "{}  ·  {percent}%",
                iv.description
            )));
        }
        iv.editor.sync_review_viewport();
    }
}

impl CapoOverlayView {
    /// Keep the hosted image and drawing surfaces bounded even for 32k-pixel
    /// captures. Round outwards in source pixels to avoid seams on Retina.
    fn sync_review_viewport(&self) {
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
