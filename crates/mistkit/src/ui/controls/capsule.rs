use super::*;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapsuleTone {
    /// Vivid Apple Blue fill + crisp white semibold text (Get / Install / Primary CTA).
    PrimaryAccent,
    /// Warm macOS burnt-amber fill + crisp white semibold text (Update / Upgrade CTA).
    UpdateAmber,
    /// Soft translucent Apple Blue tint + blue semibold text (Open / Secondary action).
    SoftAccent,
    /// Soft neutral tinted pill + label text (Compact actions like Refresh / Restart / Copy).
    SoftNeutral,
    /// Native macOS system-green confirmed pill (`✓ 已完成` / `✓ 已复制`) for inline 3-state feedback.
    ConfirmedGreen,
    /// Apple system red fill + white text for final Trash confirmation CTA.
    DestructiveRed,
}

pub struct CapsuleIvars {
    tone: Cell<CapsuleTone>,
    hovered: Cell<bool>,
    enabled: Cell<bool>,
    hit_button: Retained<NSButton>,
    label: Retained<NSTextField>,
    tracking_area: RefCell<Option<Retained<NSTrackingArea>>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = CapsuleIvars]
    pub struct MistCapsuleButton;

    unsafe impl NSObjectProtocol for MistCapsuleButton {}

    impl MistCapsuleButton {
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
            self.apply_capsule_style();
        }

        #[unsafe(method(viewDidMoveToWindow))]
        fn moved_to_window(&self) {
            self.apply_capsule_style();
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn appearance_changed(&self) {
            self.apply_capsule_style();
        }

        #[unsafe(method(updateTrackingAreas))]
        fn update_tracking_areas(&self) {
            if let Some(old) = self.ivars().tracking_area.borrow_mut().take() {
                self.removeTrackingArea(&old);
            }
            let opts = NSTrackingAreaOptions::MouseEnteredAndExited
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
        fn mouse_entered(&self, _event: &NSEvent) {
            if self.ivars().enabled.get() {
                self.ivars().hovered.set(true);
                self.apply_capsule_style();
            }
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.ivars().hovered.set(false);
            self.apply_capsule_style();
        }
    }
);

impl MistCapsuleButton {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        title: &str,
        frame: CGRect,
        tone: CapsuleTone,
        font_size: f64,
        tag: isize,
        target: &AnyObject,
        action: objc2::runtime::Sel,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let label = make_label(title, font_size, true, false, mtm);
        label.setAlignment(NSTextAlignment::Center);
        let text_h = (font_size + 4.0).ceil();
        let text_y = ((frame.size.height - text_h) * 0.5).round().max(0.0);
        label.setFrame(CGRect::new(
            CGPoint::new(8.0, text_y),
            CGSize::new((frame.size.width - 16.0).round().max(12.0), text_h),
        ));

        let hit_button =
            make_transparent_hit_button(CGRect::new(CGPoint::ZERO, frame.size), tag, mtm);
        unsafe {
            hit_button.setTitle(&NSString::from_str(title));
            hit_button.setTarget(Some(target));
            hit_button.setAction(Some(action));
        }

        let this = mtm.alloc::<Self>().set_ivars(CapsuleIvars {
            tone: Cell::new(tone),
            hovered: Cell::new(false),
            enabled: Cell::new(true),
            hit_button: hit_button.clone(),
            label: label.clone(),
            tracking_area: RefCell::new(None),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);
        view.addSubview(&label);
        view.addSubview(&hit_button);
        view.apply_capsule_style();
        view
    }

    pub fn set_title(&self, title: &str) {
        self.ivars()
            .label
            .setStringValue(&NSString::from_str(title));
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.ivars().enabled.set(enabled);
        self.ivars().hit_button.setEnabled(enabled);
        if !enabled {
            self.ivars().hovered.set(false);
        }
        self.apply_capsule_style();
    }

    fn apply_capsule_style(&self) {
        let Some(layer) = self.layer() else {
            return;
        };
        let dark = is_dark_appearance(self);
        let hovered = self.ivars().hovered.get();
        let enabled = self.ivars().enabled.get();
        let h = self.frame().size.height;
        layer.setCornerRadius(h * 0.5);
        layer.setBorderWidth(0.0);

        let apple_blue = NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.478, 1.0, 1.0);
        let apple_blue_hover = NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.420, 0.920, 1.0);

        let (bg, fg, border_opt) = match self.ivars().tone.get() {
            CapsuleTone::PrimaryAccent => (
                if !enabled {
                    apple_blue.colorWithAlphaComponent(0.45)
                } else if hovered {
                    apple_blue_hover
                } else {
                    apple_blue
                },
                NSColor::whiteColor().colorWithAlphaComponent(if enabled { 1.0 } else { 0.85 }),
                None,
            ),
            CapsuleTone::UpdateAmber => {
                let amber = if dark {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.90, 0.48, 0.08, 1.0)
                } else {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.88, 0.44, 0.04, 1.0)
                };
                let amber_hover = if dark {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.96, 0.55, 0.14, 1.0)
                } else {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.79, 0.39, 0.02, 1.0)
                };
                (
                    if !enabled {
                        amber.colorWithAlphaComponent(0.45)
                    } else if hovered {
                        amber_hover
                    } else {
                        amber
                    },
                    NSColor::whiteColor().colorWithAlphaComponent(if enabled { 1.0 } else { 0.85 }),
                    None,
                )
            }
            CapsuleTone::SoftAccent => (
                apple_blue.colorWithAlphaComponent(if !enabled {
                    if dark { 0.14 } else { 0.10 }
                } else if hovered {
                    if dark { 0.28 } else { 0.19 }
                } else if dark {
                    0.20
                } else {
                    0.12
                }),
                if dark {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.32, 0.67, 1.0, 1.0)
                } else {
                    apple_blue
                }
                .colorWithAlphaComponent(if enabled { 1.0 } else { 0.56 }),
                None,
            ),
            CapsuleTone::SoftNeutral => {
                let ink = if dark {
                    NSColor::whiteColor()
                } else {
                    NSColor::blackColor()
                };
                let bg_alpha = if !enabled {
                    if dark { 0.065 } else { 0.055 }
                } else if hovered {
                    if dark { 0.16 } else { 0.115 }
                } else if dark {
                    0.10
                } else {
                    0.075
                };
                let fg_alpha = if enabled {
                    if dark { 0.90 } else { 0.85 }
                } else if dark {
                    0.48
                } else {
                    0.46
                };
                let border_alpha = if dark {
                    if hovered { 0.14 } else { 0.09 }
                } else if hovered {
                    0.12
                } else {
                    0.08
                };
                (
                    ink.colorWithAlphaComponent(bg_alpha),
                    ink.colorWithAlphaComponent(fg_alpha),
                    Some(ink.colorWithAlphaComponent(border_alpha)),
                )
            }
            CapsuleTone::ConfirmedGreen => {
                if dark {
                    let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.14, 0.54, 0.30, 0.92);
                    let border = NSColor::colorWithSRGBRed_green_blue_alpha(0.32, 0.84, 0.48, 0.55);
                    (bg, NSColor::whiteColor(), Some(border))
                } else {
                    let bg = NSColor::whiteColor().colorWithAlphaComponent(0.92);
                    let fg = NSColor::colorWithSRGBRed_green_blue_alpha(0.08, 0.54, 0.24, 1.0);
                    let border = NSColor::colorWithSRGBRed_green_blue_alpha(0.16, 0.68, 0.34, 0.45);
                    (bg, fg, Some(border))
                }
            }
            CapsuleTone::DestructiveRed => {
                let red = NSColor::systemRedColor();
                let bg = if !enabled {
                    red.colorWithAlphaComponent(0.45)
                } else if hovered {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.86, 0.18, 0.15, 1.0)
                } else {
                    red
                };
                (
                    bg,
                    NSColor::whiteColor().colorWithAlphaComponent(if enabled { 1.0 } else { 0.85 }),
                    None,
                )
            }
        };

        layer.setBackgroundColor(Some(&bg.CGColor()));
        if let Some(border) = border_opt {
            layer.setBorderWidth(0.75);
            layer.setBorderColor(Some(&border.CGColor()));
        }
        self.ivars().label.setTextColor(Some(&fg));
    }
}
