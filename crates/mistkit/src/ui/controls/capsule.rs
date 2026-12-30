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
    /// Translucent Apple Blue capsule with internal clipped progress fill bar (fresh install).
    ProgressAccent,
    /// Translucent warm-amber capsule with internal clipped progress fill bar (app update).
    ProgressAmber,
}

pub struct CapsuleIvars {
    tone: Cell<CapsuleTone>,
    hovered: Cell<bool>,
    enabled: Cell<bool>,
    progress: Cell<Option<f64>>,
    base_title: RefCell<String>,
    hover_title: RefCell<Option<String>>,
    fill_view: Option<Retained<NSView>>,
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
        Self::create_inner(
            title, None, None, frame, tone, font_size, tag, target, action, mtm,
        )
    }

    /// Creates a capsule button that displays an internal left-to-right progress fill and
    /// tabular-digit percentage text, optionally switching to `hover_cancel_title` on hover.
    #[allow(clippy::too_many_arguments)]
    pub fn new_progress(
        title: &str,
        hover_cancel_title: Option<&str>,
        progress: f64,
        frame: CGRect,
        tone: CapsuleTone,
        font_size: f64,
        tag: isize,
        target: &AnyObject,
        action: objc2::runtime::Sel,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        Self::create_inner(
            title,
            hover_cancel_title,
            Some(progress.clamp(0.0, 1.0)),
            frame,
            tone,
            font_size,
            tag,
            target,
            action,
            mtm,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn create_inner(
        title: &str,
        hover_title: Option<&str>,
        progress: Option<f64>,
        frame: CGRect,
        tone: CapsuleTone,
        font_size: f64,
        tag: isize,
        target: &AnyObject,
        action: objc2::runtime::Sel,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let label = make_label(title, font_size, true, false, mtm);
        if progress.is_some() {
            label.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(
                font_size,
                unsafe { objc2_app_kit::NSFontWeightSemibold },
            )));
        }
        label.setAlignment(NSTextAlignment::Center);
        let text_h = (font_size + 4.0).ceil();
        let text_y = ((frame.size.height - text_h) * 0.5).round().max(0.0);
        label.setFrame(CGRect::new(
            CGPoint::new(6.0, text_y),
            CGSize::new((frame.size.width - 12.0).round().max(12.0), text_h),
        ));

        let fill_view = progress.map(|frac| {
            let fv = NSView::initWithFrame(
                NSView::alloc(mtm),
                CGRect::new(
                    CGPoint::ZERO,
                    CGSize::new((frame.size.width * frac).round(), frame.size.height),
                ),
            );
            fv.setWantsLayer(true);
            fv
        });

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
            progress: Cell::new(progress),
            base_title: RefCell::new(title.to_string()),
            hover_title: RefCell::new(hover_title.map(ToOwned::to_owned)),
            fill_view: fill_view.clone(),
            hit_button: hit_button.clone(),
            label: label.clone(),
            tracking_area: RefCell::new(None),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);
        if let Some(ref fv) = fill_view {
            view.addSubview(fv);
        }
        view.addSubview(&label);
        view.addSubview(&hit_button);
        view.apply_capsule_style();
        view
    }

    pub fn set_title(&self, title: &str) {
        *self.ivars().base_title.borrow_mut() = title.to_string();
        self.ivars()
            .label
            .setStringValue(&NSString::from_str(title));
    }

    /// Updates progress fraction (`0.0..=1.0`), displayed text (e.g. `"42%"`), hover-cancel title,
    /// and cancellable enabled state in place without recreating any views.
    pub fn set_progress(
        &self,
        progress: f64,
        title: &str,
        hover_cancel_title: Option<&str>,
        can_cancel: bool,
    ) {
        self.ivars().progress.set(Some(progress.clamp(0.0, 1.0)));
        *self.ivars().base_title.borrow_mut() = title.to_string();
        *self.ivars().hover_title.borrow_mut() = hover_cancel_title.map(ToOwned::to_owned);
        self.ivars().enabled.set(can_cancel);
        self.ivars().hit_button.setEnabled(can_cancel);
        if !can_cancel {
            self.ivars().hovered.set(false);
        }
        self.apply_capsule_style();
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
        let w = self.frame().size.width;
        layer.setCornerRadius(h * 0.5);
        layer.setMasksToBounds(self.ivars().fill_view.is_some());
        layer.setBorderWidth(0.0);

        let apple_blue = NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.478, 1.0, 1.0);
        let apple_blue_hover = NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.420, 0.920, 1.0);
        let show_hover_cancel = hovered
            && enabled
            && self.ivars().hover_title.borrow().is_some()
            && self.ivars().fill_view.is_some();

        let (bg, fg, border_opt, fill_color_opt) = match self.ivars().tone.get() {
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
                    None,
                )
            }
            CapsuleTone::ProgressAccent | CapsuleTone::ProgressAmber => {
                let is_amber = self.ivars().tone.get() == CapsuleTone::ProgressAmber;
                if show_hover_cancel {
                    let red = NSColor::systemRedColor();
                    let bg = red.colorWithAlphaComponent(if dark { 0.24 } else { 0.13 });
                    let fg = if dark {
                        NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.52, 0.48, 1.0)
                    } else {
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.82, 0.16, 0.14, 1.0)
                    };
                    let border = red.colorWithAlphaComponent(if dark { 0.45 } else { 0.32 });
                    let dim_fill = red.colorWithAlphaComponent(0.0);
                    (bg, fg, Some(border), Some(dim_fill))
                } else if is_amber {
                    let base = if dark {
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.92, 0.50, 0.08, 1.0)
                    } else {
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.88, 0.44, 0.04, 1.0)
                    };
                    let bg = base.colorWithAlphaComponent(if dark { 0.18 } else { 0.12 });
                    let fill = base.colorWithAlphaComponent(if dark { 0.48 } else { 0.28 });
                    let border = base.colorWithAlphaComponent(if dark { 0.38 } else { 0.30 });
                    let fg = if dark {
                        NSColor::whiteColor()
                    } else {
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.68, 0.31, 0.02, 1.0)
                    };
                    (bg, fg, Some(border), Some(fill))
                } else {
                    let bg = apple_blue.colorWithAlphaComponent(if dark { 0.18 } else { 0.11 });
                    let fill = apple_blue.colorWithAlphaComponent(if dark { 0.48 } else { 0.27 });
                    let border = apple_blue.colorWithAlphaComponent(if dark { 0.36 } else { 0.28 });
                    let fg = if dark {
                        NSColor::whiteColor()
                    } else {
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.36, 0.85, 1.0)
                    };
                    (bg, fg, Some(border), Some(fill))
                }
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
                    None,
                )
            }
            CapsuleTone::ConfirmedGreen => {
                if dark {
                    let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.14, 0.54, 0.30, 0.92);
                    let border = NSColor::colorWithSRGBRed_green_blue_alpha(0.32, 0.84, 0.48, 0.55);
                    (bg, NSColor::whiteColor(), Some(border), None)
                } else {
                    let bg = NSColor::whiteColor().colorWithAlphaComponent(0.92);
                    let fg = NSColor::colorWithSRGBRed_green_blue_alpha(0.08, 0.54, 0.24, 1.0);
                    let border = NSColor::colorWithSRGBRed_green_blue_alpha(0.16, 0.68, 0.34, 0.45);
                    (bg, fg, Some(border), None)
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
                    None,
                )
            }
        };

        layer.setBackgroundColor(Some(&bg.CGColor()));
        if let Some(border) = border_opt {
            layer.setBorderWidth(0.75);
            layer.setBorderColor(Some(&border.CGColor()));
        }
        if let Some(ref fv) = self.ivars().fill_view {
            let frac = self.ivars().progress.get().unwrap_or(0.0).clamp(0.0, 1.0);
            fv.setFrame(CGRect::new(
                CGPoint::ZERO,
                CGSize::new((w * frac).round(), h),
            ));
            if let Some(fl) = fv.layer() {
                if let Some(fc) = fill_color_opt {
                    fl.setBackgroundColor(Some(&fc.CGColor()));
                } else {
                    fl.setBackgroundColor(None);
                }
            }
        }
        if show_hover_cancel {
            if let Some(ref ht) = *self.ivars().hover_title.borrow() {
                self.ivars().label.setStringValue(&NSString::from_str(ht));
            }
        } else {
            let bt = self.ivars().base_title.borrow();
            self.ivars().label.setStringValue(&NSString::from_str(&bt));
        }
        self.ivars().label.setTextColor(Some(&fg));
    }
}
