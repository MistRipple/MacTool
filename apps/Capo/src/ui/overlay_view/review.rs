//! A stitched image is one fixed document. AppKit scrolls the document in points,
//! while annotations and exports stay in the original image coordinate system.
use super::*;
use crate::ui::overlay_window::CapoOverlayWindow;
use objc2::sel;
use objc2_app_kit::{
    NSScrollView, NSScrollerStyle, NSTextAlignment, NSTextField, NSViewBoundsDidChangeNotification,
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
        let scale = native_scale.max(capture.pixel_width as f64 / (size.width - 48.).max(1.));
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
        scroll.setMaxMagnification(4.);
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
        let text = format!(
            "{title}   ·   {} × {} px   ·   {hint}",
            capture.pixel_width, capture.pixel_height
        );
        let label = NSTextField::labelWithString(&NSString::from_str(&text), mtm);
        label.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(
            13., 0.23,
        )));
        label.setTextColor(Some(&NSColor::labelColor()));
        label.setAlignment(NSTextAlignment::Center);
        label.setFrame(CGRect::new(
            CGPoint::new(8., size.height - safe_top - 34.),
            CGSize::new(size.width - 16., 20.),
        ));
        root.addSubview(&label);
        editor.sync_review_viewport();
        let ready = editor.ivars().state.borrow().review?.slice.height > 0.;
        ready.then_some(win)
    }
}

impl CapoOverlayView {
    pub(crate) fn is_review(&self) -> bool {
        self.ivars().state.borrow().review.is_some()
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
