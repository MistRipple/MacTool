//! One document at the capture's original scale. The floating window and its scroll
//! view control presentation only; annotation, OCR and export coordinates never change.
mod viewport;

use super::*;
use crate::ui::overlay_window::CapoOverlayWindow;
use objc2::sel;
use objc2_app_kit::{
    NSScrollView, NSScrollerStyle, NSSegmentStyle, NSSegmentedControl, NSTextField,
    NSViewBoundsDidChangeNotification, NSWindowDelegate,
};
use objc2_foundation::NSNotificationCenter;
use viewport::ReviewClip;

#[derive(Clone, Copy)]
pub(super) struct Review {
    pub pin_rect: Rect,
    pub slice: Rect,
}

const PADDING: f64 = 16.;
const HEADER: f64 = 46.;
const CONTROLS: f64 = 148.;
const FIT: isize = 0;
const ACTUAL: isize = 1;

pub(super) fn toolbar_y(maximum: f64, height: f64) -> f64 {
    // Keep the palette centered in a fixed footer when its second row opens.
    PADDING + ((maximum - height) * 0.5).floor()
}

fn centered(visible: CGRect, size: CGSize) -> CGRect {
    let origin = CGPoint::new(
        (visible.origin.x + (visible.size.width - size.width) / 2.).round(),
        (visible.origin.y + (visible.size.height - size.height) / 2.).round(),
    );
    CGRect::new(origin, size)
}

fn initial_frame(visible: CGRect, document_width: f64) -> CGRect {
    // Leave the desktop visible even on small displays. Narrow captures need
    // room for the annotation palette, but shouldn't fill an ultrawide display.
    let max_width = (visible.size.width - 2. * PADDING).max(1.);
    let width = (visible.size.width * 0.80)
        .min(document_width * 1.25 + 2. * PADDING)
        .max(640.)
        .min(max_width)
        .floor();
    let height = (visible.size.height * 0.88).floor();
    centered(visible, CGSize::new(width, height))
}

impl CapoOverlayWindow {
    pub fn scroll_editor(
        visible: CGRect,
        capture: &DisplayCapture,
        pin_rect: Rect,
        partial: bool,
        double_click_copies: bool,
        callback: OverlayActionCallback,
        mtm: MainThreadMarker,
    ) -> Option<Retained<Self>> {
        let scale = capture.backing_scale.max(1.);
        let width = capture.pixel_width as f64 / scale;
        let height = capture.pixel_height as f64 / scale;
        let mut state = SharedOverlayState::new(
            capture,
            Rect::new(0., 0., width, height),
            Vec::new(),
            OverlayInitialMode::Snapshot,
            double_click_copies,
        );
        state.review = Some(Review {
            pin_rect,
            slice: Rect::new(0., 0., 0., 0.),
        });
        let editor = CapoOverlayView::from_state(state, callback, mtm);
        let frame = initial_frame(visible, width);
        let win = Self::review_window(frame, mtm);
        let lang = current_lang();
        win.setTitle(&NSString::from_str(
            lang.pick("长截图预览", "Scrolling Screenshot"),
        ));
        let mut description = format!("{} × {} px", capture.pixel_width, capture.pixel_height);
        if partial {
            description.push_str(lang.pick("  ·  仅已拼接部分", "  ·  Stitched portion only"));
        }
        let size = win.contentRectForFrameRect(frame).size;
        let root = ReviewContent::new(size, &editor, description, mtm);
        win.install_editor(&root, &editor);
        editor.set_initial_full_selection();
        let bar = editor.ivars().toolbar_view.get()?;
        // Keep the toolbar on a single row when possible. Compact screens use
        // its existing multi-row layout and reserve space for the tallest palette.
        let minimum = CGSize::new(
            (bar.frame().size.width + 2. * PADDING).min(size.width),
            (HEADER + root.footer() + 144.).min(size.height),
        );
        win.setContentMinSize(minimum);
        let fitted_height = height * (size.width - 2. * PADDING) / width;
        let content_height =
            (HEADER + root.footer() + fitted_height.ceil()).clamp(minimum.height, size.height);
        let outer = CGSize::new(
            frame.size.width,
            frame.size.height - (size.height - content_height),
        );
        win.setFrame_display(centered(visible, outer), false);
        win.setDelegate(Some(ProtocolObject::from_ref(&*root)));
        root.layout_document(true);
        let ready = editor.ivars().state.borrow().review?.slice.height > 0.;
        ready.then_some(win)
    }
}

impl CapoOverlayView {
    pub(crate) fn is_review(&self) -> bool {
        self.ivars().state.borrow().review.is_some()
    }

    pub(super) fn show_actual_pixels(&self) {
        if let Some(root) = self
            .window()
            .and_then(|w| w.contentView())
            .and_then(|v| v.downcast::<ReviewContent>().ok())
        {
            root.ivars().modes.setSelectedSegment(ACTUAL);
            root.apply_zoom();
        }
    }
}

struct ReviewControls {
    editor: Retained<CapoOverlayView>,
    scroll: Retained<NSScrollView>,
    modes: Retained<NSSegmentedControl>,
    info: Retained<NSTextField>,
    description: String,
    percent: Cell<usize>,
    applied_zoom: Cell<f64>,
    laying_out: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ReviewControls]
    struct ReviewContent;
    unsafe impl NSObjectProtocol for ReviewContent {}
    unsafe impl NSWindowDelegate for ReviewContent {
        #[unsafe(method(windowWillClose:))]
        fn window_will_close(&self, _: &NSNotification) {
            // A system close must release the same capture session as Cancel.
            if self.window().is_some() {
                self.ivars().editor.emit_action(OverlayAction::Cancel);
            }
        }

        #[unsafe(method(windowDidResize:))]
        fn window_did_resize(&self, _: &NSNotification) {
            self.layout_document(false);
        }

        #[unsafe(method(windowDidChangeBackingProperties:))]
        fn window_did_change_backing(&self, _: &NSNotification) {
            self.layout_document(false);
        }
    }

    impl ReviewContent {
        #[unsafe(method(viewDidMoveToWindow))]
        fn view_did_move_to_window(&self) {
            let _: () = unsafe { msg_send![super(self), viewDidMoveToWindow] };
            let center = NSNotificationCenter::defaultCenter();
            let name = Some(unsafe { NSViewBoundsDidChangeNotification });
            // SAFETY: attach once to our own clip view and remove when dismissed.
            unsafe { center.removeObserver_name_object(self, name, None) };
            if self.window().is_some() {
                let clip = self.ivars().scroll.contentView();
                clip.setPostsBoundsChangedNotifications(true);
                unsafe {
                    center.addObserver_selector_name_object(
                        self, sel!(viewportChanged:), name, Some(&clip),
                    );
                }
            }
        }

        #[unsafe(method(viewportChanged:))]
        fn viewport_changed(&self, _: &NSNotification) {
            if !self.ivars().laying_out.get() {
                self.update_viewport();
            }
        }

        #[unsafe(method(zoomChanged:))]
        fn zoom_changed(&self, _: &AnyObject) {
            self.apply_zoom();
        }
    }
);

impl ReviewContent {
    fn new(
        size: CGSize,
        editor: &CapoOverlayView,
        description: String,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let clip: Retained<ReviewClip> =
            unsafe { msg_send![mtm.alloc::<ReviewClip>(), initWithFrame: CGRect::ZERO] };
        let scroll = NSScrollView::initWithFrame(mtm.alloc(), CGRect::ZERO);
        scroll.setContentView(&clip);
        scroll.setDrawsBackground(false);
        scroll.setScrollerStyle(NSScrollerStyle::Overlay);
        scroll.setHasVerticalScroller(true);
        scroll.setHasHorizontalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setDocumentView(Some(editor));
        scroll.setAllowsMagnification(true);

        let info = NSTextField::labelWithString(&NSString::from_str(&description), mtm);
        info.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(
            12., 0.,
        )));
        info.setTextColor(Some(&NSColor::secondaryLabelColor()));
        info.setToolTip(Some(&info.stringValue()));
        let modes = NSSegmentedControl::initWithFrame(mtm.alloc(), CGRect::ZERO);
        modes.setSegmentCount(2);
        modes.setSegmentStyle(NSSegmentStyle::Rounded);
        let lang = current_lang();
        modes.setLabel_forSegment(&NSString::from_str(lang.pick("适宽", "Fit Width")), FIT);
        modes.setLabel_forSegment(&NSString::from_str("100%"), ACTUAL);
        modes.setToolTip_forSegment(
            Some(&NSString::from_str(
                lang.pick("适应窗口宽度", "Fit to window width"),
            )),
            FIT,
        );
        modes.setToolTip_forSegment(
            Some(&NSString::from_str(
                lang.pick("原始像素 (⌘0)", "Actual Pixels (⌘0)"),
            )),
            ACTUAL,
        );
        modes.setSelectedSegment(FIT);

        let this = mtm.alloc::<Self>().set_ivars(ReviewControls {
            editor: editor.retain(),
            scroll,
            modes,
            info,
            description,
            percent: Cell::new(usize::MAX),
            applied_zoom: Cell::new(1.),
            laying_out: Cell::new(false),
        });
        let root: Retained<Self> =
            unsafe { msg_send![super(this), initWithFrame: CGRect::new(CGPoint::ZERO, size)] };
        let iv = root.ivars();
        // SAFETY: the control's non-owning target is the view that owns it.
        unsafe {
            iv.modes.setTarget(Some(&root));
            iv.modes.setAction(Some(sel!(zoomChanged:)));
        }
        root.addSubview(&iv.scroll);
        root.addSubview(&iv.info);
        root.addSubview(&iv.modes);
        root
    }

    fn footer(&self) -> f64 {
        let bar = self.ivars().editor.ivars().toolbar_view.get().unwrap();
        2. * PADDING + bar.maximum_height()
    }

    fn apply_zoom(&self) {
        self.layout_document(false);
        self.ivars().editor.focus_for_input();
    }
}
