//! Split destructive capsule button (`MistSplitActionButton`) shared by Tido and MistHub.
//! Combines a primary left action half with a right chevron dropdown half inside one unified pill.

use super::*;
use objc2_app_kit::{NSImageScaling, NSLineBreakMode};

pub struct SplitActionButtonIvars {
    enabled: Cell<bool>,
    hover_part: Cell<u8>, // 0 = none, 1 = left primary, 2 = right dropdown
    split_x: f64,
    left_bg: Retained<NSView>,
    right_bg: Retained<NSView>,
    divider: Retained<NSView>,
    label: Retained<NSTextField>,
    chevron: Retained<NSImageView>,
    left_hit: Retained<NSButton>,
    right_hit: Retained<NSButton>,
    tracking_area: RefCell<Option<Retained<NSTrackingArea>>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SplitActionButtonIvars]
    pub struct MistSplitActionButton;

    unsafe impl NSObjectProtocol for MistSplitActionButton {}

    impl MistSplitActionButton {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(wantsUpdateLayer))]
        fn wants_update_layer(&self) -> bool {
            true
        }

        #[unsafe(method(updateLayer))]
        fn update_layer(&self) {
            self.apply_style();
        }

        #[unsafe(method(viewDidMoveToWindow))]
        fn moved_to_window(&self) {
            self.apply_style();
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn appearance_changed(&self) {
            self.apply_style();
        }

        #[unsafe(method(updateTrackingAreas))]
        fn update_tracking_areas(&self) {
            if let Some(old) = self.ivars().tracking_area.borrow_mut().take() {
                self.removeTrackingArea(&old);
            }
            let opts = NSTrackingAreaOptions::MouseEnteredAndExited
                | NSTrackingAreaOptions::MouseMoved
                | NSTrackingAreaOptions::ActiveInKeyWindow
                | NSTrackingAreaOptions::InVisibleRect;
            let owner: &AnyObject = self;
            let area = unsafe {
                NSTrackingArea::initWithRect_options_owner_userInfo(
                    NSTrackingArea::alloc(),
                    self.bounds(),
                    opts,
                    Some(owner),
                    None,
                )
            };
            self.addTrackingArea(&area);
            *self.ivars().tracking_area.borrow_mut() = Some(area);
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, event: &NSEvent) {
            self.update_hover_from_event(event);
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            self.update_hover_from_event(event);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.ivars().hover_part.set(0);
            self.apply_style();
        }
    }
);

impl MistSplitActionButton {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        title: &str,
        main_tip: &str,
        menu_tip: &str,
        frame: CGRect,
        font_size: f64,
        main_tag: isize,
        target: &AnyObject,
        main_action: objc2::runtime::Sel,
        menu_action: objc2::runtime::Sel,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let drop_w = 28.0;
        let h = frame.size.height;
        let left_w = (frame.size.width - drop_w).max(60.0);

        let left_bg = NSView::initWithFrame(
            NSView::alloc(mtm),
            CGRect::new(CGPoint::ZERO, CGSize::new(left_w, h)),
        );
        left_bg.setWantsLayer(true);

        let right_bg = NSView::initWithFrame(
            NSView::alloc(mtm),
            CGRect::new(CGPoint::new(left_w, 0.0), CGSize::new(drop_w, h)),
        );
        right_bg.setWantsLayer(true);

        let divider = NSView::initWithFrame(
            NSView::alloc(mtm),
            CGRect::new(
                CGPoint::new(left_w, 7.0),
                CGSize::new(1.0, (h - 14.0).max(8.0)),
            ),
        );
        divider.setWantsLayer(true);

        let label = make_label(title, font_size, true, false, mtm);
        label.setAlignment(NSTextAlignment::Center);
        label.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        let text_h = (font_size + 4.0).ceil();
        let text_y = ((h - text_h) * 0.5).round().max(0.0);
        label.setFrame(CGRect::new(
            CGPoint::new(8.0, text_y),
            CGSize::new((left_w - 14.0).max(20.0), text_h),
        ));

        let chevron = NSImageView::initWithFrame(
            NSImageView::alloc(mtm),
            CGRect::new(
                CGPoint::new(left_w + 1.0, 0.0),
                CGSize::new(drop_w - 2.0, h),
            ),
        );
        chevron.setImageScaling(NSImageScaling::ScaleNone);
        if let Some(img) = sf_symbol("chevron.down", 9.5, true) {
            chevron.setImage(Some(&img));
        }

        let left_hit = make_transparent_hit_button(
            CGRect::new(CGPoint::ZERO, CGSize::new(left_w, h)),
            main_tag,
            mtm,
        );
        unsafe {
            left_hit.setTitle(&NSString::from_str(title));
            left_hit.setToolTip(Some(&NSString::from_str(main_tip)));
            left_hit.setTarget(Some(target));
            left_hit.setAction(Some(main_action));
        }

        let right_hit = make_transparent_hit_button(
            CGRect::new(CGPoint::new(left_w, 0.0), CGSize::new(drop_w, h)),
            0,
            mtm,
        );
        unsafe {
            right_hit.setTitle(&NSString::from_str(menu_tip));
            right_hit.setToolTip(Some(&NSString::from_str(menu_tip)));
            right_hit.setTarget(Some(target));
            right_hit.setAction(Some(menu_action));
        }

        let this = mtm.alloc::<Self>().set_ivars(SplitActionButtonIvars {
            enabled: Cell::new(true),
            hover_part: Cell::new(0),
            split_x: left_w,
            left_bg: left_bg.clone(),
            right_bg: right_bg.clone(),
            divider: divider.clone(),
            label: label.clone(),
            chevron: chevron.clone(),
            left_hit: left_hit.clone(),
            right_hit: right_hit.clone(),
            tracking_area: RefCell::new(None),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);
        if let Some(layer) = view.layer() {
            layer.setCornerRadius(h * 0.5);
            layer.setMasksToBounds(true);
        }
        view.addSubview(&left_bg);
        view.addSubview(&right_bg);
        view.addSubview(&divider);
        view.addSubview(&label);
        view.addSubview(&chevron);
        view.addSubview(&left_hit);
        view.addSubview(&right_hit);
        view.apply_style();
        view
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.ivars().enabled.set(enabled);
        self.ivars().left_hit.setEnabled(enabled);
        self.ivars().right_hit.setEnabled(enabled);
        if !enabled {
            self.ivars().hover_part.set(0);
        }
        self.apply_style();
    }

    fn update_hover_from_event(&self, event: &NSEvent) {
        if !self.ivars().enabled.get() {
            return;
        }
        let pt = self.convertPoint_fromView(event.locationInWindow(), None);
        let part = if pt.x >= self.ivars().split_x { 2 } else { 1 };
        if self.ivars().hover_part.get() != part {
            self.ivars().hover_part.set(part);
            self.apply_style();
        }
    }

    fn apply_style(&self) {
        let enabled = self.ivars().enabled.get();
        let part = self.ivars().hover_part.get();
        let red = NSColor::systemRedColor();
        let base_col = if enabled {
            red.clone()
        } else {
            red.colorWithAlphaComponent(0.45)
        };
        let left_col = if enabled && part == 1 {
            NSColor::colorWithSRGBRed_green_blue_alpha(0.84, 0.16, 0.14, 1.0)
        } else {
            base_col.clone()
        };
        let right_col = if enabled && part == 2 {
            NSColor::colorWithSRGBRed_green_blue_alpha(0.78, 0.14, 0.12, 1.0)
        } else {
            base_col
        };
        let fg = NSColor::whiteColor().colorWithAlphaComponent(if enabled { 1.0 } else { 0.85 });
        let div_col =
            NSColor::whiteColor().colorWithAlphaComponent(if enabled { 0.32 } else { 0.20 });

        if let Some(l) = self.ivars().left_bg.layer() {
            l.setBackgroundColor(Some(&left_col.CGColor()));
        }
        if let Some(l) = self.ivars().right_bg.layer() {
            l.setBackgroundColor(Some(&right_col.CGColor()));
        }
        if let Some(l) = self.ivars().divider.layer() {
            l.setBackgroundColor(Some(&div_col.CGColor()));
        }
        self.ivars().label.setTextColor(Some(&fg));
        self.ivars().chevron.setContentTintColor(Some(&fg));
    }
}
