//! Native macOS menu-bar status item (`NSStatusItem`), custom template broom icon,
//! right-click context menu, and active-only outside-click dismissal monitors.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Sel};
use objc2::{
    AnyThread, DeclaredClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send,
    sel,
};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSApplication, NSBezierPath, NSBitmapImageRep,
    NSColor, NSCompositingOperation, NSDeviceRGBColorSpace, NSEvent, NSEventMask, NSFont,
    NSFontAttributeName, NSFontWeightMedium, NSFontWeightSemibold, NSForegroundColorAttributeName,
    NSGraphicsContext, NSImage, NSImageScaling, NSImageView, NSLineBreakMode, NSMenu, NSMenuItem,
    NSMutableParagraphStyle, NSParagraphStyleAttributeName, NSStatusBar, NSStatusItem,
    NSStringDrawing, NSTextAlignment, NSTextField, NSView,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGContext;
use objc2_foundation::{NSAttributedStringKey, NSDictionary, NSObject, NSObjectProtocol, NSString};

use crate::core::Mode;
use crate::core::i18n::Lang;
use crate::core::telemetry::{
    MENUBAR_ICON_GAP, MENUBAR_ICON_SLOT_W, MENUBAR_PAD_X, MENUBAR_SLOT_GAP, MenuBarMetrics,
    MenuBarSample, ProcessSort, ReclaimableSummary, SystemSnapshot, format_menu_bar_slot,
    menu_bar_shows_icon, menu_bar_slot_specs, menu_bar_strip_width,
};
use crate::ui::popover::{PopoverAction, PopoverController};

pub enum StatusEvent {
    TogglePopover,
    ShowContextMenu,
    ToggleShowIcon,
    ToggleMetric(u8),
    OpenMainWindow(Option<Mode>, bool),
    OpenOptimize,
    OpenSettings,
    Quit,
}

type StatusCallback = Rc<dyn Fn(StatusEvent)>;
type PopoverCallback = Rc<dyn Fn(PopoverAction)>;
type CloseCallback = Rc<dyn Fn()>;

pub struct StatusTargetIvars {
    on_event: RefCell<Option<StatusCallback>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = StatusTargetIvars]
    pub struct StatusTarget;

    unsafe impl NSObjectProtocol for StatusTarget {}

    impl StatusTarget {
        #[unsafe(method(tidoStatusClicked:))]
        fn clicked(&self, _sender: &AnyObject) {
            let right_click = NSApplication::sharedApplication(self.mtm())
                .currentEvent()
                .is_some_and(|ev| {
                let kind = ev.r#type();
                kind == objc2_app_kit::NSEventType::RightMouseUp
                    || kind == objc2_app_kit::NSEventType::RightMouseDown
                    || (ev.modifierFlags().contains(objc2_app_kit::NSEventModifierFlags::Control)
                        && kind == objc2_app_kit::NSEventType::LeftMouseUp)
            });
            if right_click {
                if let Some(cb) = self.ivars().on_event.borrow().as_ref() {
                    cb(StatusEvent::ShowContextMenu);
                }
                return;
            }
            if let Some(cb) = self.ivars().on_event.borrow().as_ref() {
                cb(StatusEvent::TogglePopover);
            }
        }

        #[unsafe(method(tidoMenuOpen:))]
        fn menu_open(&self, _sender: &AnyObject) {
            if let Some(cb) = self.ivars().on_event.borrow().as_ref() {
                cb(StatusEvent::OpenMainWindow(None, false));
            }
        }

        #[unsafe(method(tidoMenuSmart:))]
        fn menu_smart(&self, _sender: &AnyObject) {
            if let Some(cb) = self.ivars().on_event.borrow().as_ref() {
                cb(StatusEvent::OpenMainWindow(Some(Mode::Smart), true));
            }
        }

        #[unsafe(method(tidoMenuSpace:))]
        fn menu_space(&self, _sender: &AnyObject) {
            if let Some(cb) = self.ivars().on_event.borrow().as_ref() {
                cb(StatusEvent::OpenMainWindow(Some(Mode::Space), true));
            }
        }

        #[unsafe(method(tidoMenuOptimize:))]
        fn menu_optimize(&self, _sender: &AnyObject) {
            if let Some(cb) = self.ivars().on_event.borrow().as_ref() {
                cb(StatusEvent::OpenOptimize);
            }
        }

        #[unsafe(method(tidoMenuSettings:))]
        fn menu_settings(&self, _sender: &AnyObject) {
            if let Some(cb) = self.ivars().on_event.borrow().as_ref() {
                cb(StatusEvent::OpenSettings);
            }
        }

        #[unsafe(method(tidoMenuQuit:))]
        fn menu_quit(&self, _sender: &AnyObject) {
            if let Some(cb) = self.ivars().on_event.borrow().as_ref() {
                cb(StatusEvent::Quit);
            }
        }

        #[unsafe(method(tidoToggleShowIcon:))]
        fn menu_toggle_show_icon(&self, _sender: &AnyObject) {
            if let Some(cb) = self.ivars().on_event.borrow().as_ref() {
                cb(StatusEvent::ToggleShowIcon);
            }
        }

        #[unsafe(method(tidoToggleMetric:))]
        fn menu_toggle_metric(&self, sender: &AnyObject) {
            let tag: isize = unsafe { msg_send![sender, tag] };
            if tag > 0
                && tag <= isize::from(MenuBarMetrics::ALL_MASK)
                && let Some(cb) = self.ivars().on_event.borrow().as_ref()
            {
                cb(StatusEvent::ToggleMetric(tag as u8));
            }
        }
    }
);

impl StatusTarget {
    fn new(on_event: StatusCallback, mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(StatusTargetIvars {
            on_event: RefCell::new(Some(on_event)),
        });
        unsafe { msg_send![super(this), init] }
    }
}

// ---------------------------------------------------------------------------
// Fixed-width two-line stacked menu bar strip shared by NSStatusItem & Settings preview
// ---------------------------------------------------------------------------

struct SlotViews {
    bit: u8,
    top_lbl: Retained<NSTextField>,
    bot_lbl: Retained<NSTextField>,
    bolt: Option<Retained<NSImageView>>,
    warn_dot: Option<Retained<NSView>>,
    x: f64,
    width: f64,
    top_y: f64,
}

pub struct MenuBarStripIvars {
    show_alert_dot: Cell<bool>,
    alert_dot_rect: Cell<Option<CGRect>>,
    leading_icon: RefCell<Option<Retained<NSImageView>>>,
    slots: RefCell<Vec<SlotViews>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = MenuBarStripIvars]
    pub struct MenuBarStripView;

    unsafe impl NSObjectProtocol for MenuBarStripView {}

    impl MenuBarStripView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: CGRect) {
            if self.ivars().show_alert_dot.get()
                && let Some(dot_rect) = self.ivars().alert_dot_rect.get()
            {
                NSColor::systemOrangeColor().setFill();
                NSBezierPath::bezierPathWithOvalInRect(dot_rect).fill();
            }
        }

        #[unsafe(method_id(hitTest:))]
        fn hit_test(&self, _point: CGPoint) -> Option<Retained<NSView>> {
            // Pass clicks straight through so NSStatusBarButton retains native highlight & actions.
            None
        }
    }
);

#[allow(clippy::too_many_arguments)]
fn make_strip_label(
    text: &str,
    frame: CGRect,
    font_size: f64,
    weight: f64,
    mono: bool,
    color: &NSColor,
    align: NSTextAlignment,
    mtm: MainThreadMarker,
) -> Retained<NSTextField> {
    let lbl = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    let font = if mono {
        NSFont::monospacedDigitSystemFontOfSize_weight(font_size, weight)
    } else {
        NSFont::systemFontOfSize_weight(font_size, weight)
    };
    lbl.setFont(Some(&font));
    lbl.setTextColor(Some(color));
    lbl.setAlignment(align);
    lbl.setLineBreakMode(NSLineBreakMode::ByClipping);
    lbl.setFrame(frame);
    lbl
}

impl MenuBarStripView {
    pub fn new(
        metrics: MenuBarMetrics,
        has_battery: bool,
        show_icon: bool,
        height: f64,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let total_w = menu_bar_strip_width(metrics, has_battery, show_icon);
        let this = mtm.alloc::<Self>().set_ivars(MenuBarStripIvars {
            show_alert_dot: Cell::new(false),
            alert_dot_rect: Cell::new(None),
            leading_icon: RefCell::new(None),
            slots: RefCell::new(Vec::new()),
        });
        let view: Retained<Self> = unsafe {
            msg_send![
                super(this),
                initWithFrame: CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(total_w, height))
            ]
        };
        view.rebuild_layout(metrics, has_battery, show_icon, height);
        view
    }

    fn rebuild_layout(
        &self,
        metrics: MenuBarMetrics,
        has_battery: bool,
        show_icon: bool,
        height: f64,
    ) {
        let subs = self.subviews();
        for i in (0..subs.count()).rev() {
            subs.objectAtIndex(i).removeFromSuperview();
        }
        let mtm = self.mtm();
        let specs = menu_bar_slot_specs(metrics, has_battery);
        let show_leading = menu_bar_shows_icon(metrics, has_battery, show_icon);
        let total_w = menu_bar_strip_width(metrics, has_battery, show_icon);
        self.setFrameSize(CGSize::new(total_w, height));

        if show_leading {
            let icon_sz = 15.0;
            let icon_x = if specs.is_empty() {
                (total_w - icon_sz) * 0.5
            } else {
                MENUBAR_PAD_X + (MENUBAR_ICON_SLOT_W - icon_sz) * 0.5
            };
            let icon_y = ((height - icon_sz) * 0.5).floor();
            let icon_view = NSImageView::initWithFrame(
                NSImageView::alloc(mtm),
                CGRect::new(CGPoint::new(icon_x, icon_y), CGSize::new(icon_sz, icon_sz)),
            );
            icon_view.setImageScaling(NSImageScaling::ScaleNone);
            if let Some(img) = crate::ui::widgets::sf_symbol("sparkles", 13.5, false) {
                icon_view.setImage(Some(&img));
            }
            icon_view.setContentTintColor(Some(&NSColor::labelColor()));
            self.addSubview(&icon_view);
            self.ivars().leading_icon.replace(Some(icon_view));

            // Fixed-position alert indicator inside the icon slot — never shifts bar width.
            self.ivars().alert_dot_rect.set(Some(CGRect::new(
                CGPoint::new(icon_x + 12.0, (icon_y - 0.5).max(1.0)),
                CGSize::new(4.5, 4.5),
            )));
            self.setNeedsDisplay(true);
        } else {
            self.ivars().leading_icon.replace(None);
            self.ivars().alert_dot_rect.set(None);
            self.setNeedsDisplay(true);
        }

        let band_h = 22.0;
        let top_y = ((height - band_h) * 0.5).floor();
        let mut x = if show_leading {
            MENUBAR_PAD_X + MENUBAR_ICON_SLOT_W + MENUBAR_ICON_GAP
        } else {
            MENUBAR_PAD_X
        };
        let mut slots = Vec::with_capacity(specs.len());
        let lbl_col = NSColor::labelColor();
        let sec_col = lbl_col.colorWithAlphaComponent(0.70);
        let weight_semi = unsafe { NSFontWeightSemibold };
        let weight_med = unsafe { NSFontWeightMedium };

        for spec in specs {
            let align = if spec.align_right {
                NSTextAlignment::Right
            } else {
                NSTextAlignment::Center
            };
            let mut bolt = None;
            let mut warn_dot = None;
            let (top_lbl, bot_lbl) = if spec.bit == MenuBarMetrics::NET {
                (
                    make_strip_label(
                        "↑--",
                        CGRect::new(CGPoint::new(x, top_y + 0.5), CGSize::new(spec.width, 10.5)),
                        9.2,
                        weight_med,
                        true,
                        &sec_col,
                        NSTextAlignment::Right,
                        mtm,
                    ),
                    make_strip_label(
                        "↓--",
                        CGRect::new(CGPoint::new(x, top_y + 11.0), CGSize::new(spec.width, 10.5)),
                        9.2,
                        weight_med,
                        true,
                        &lbl_col,
                        NSTextAlignment::Right,
                        mtm,
                    ),
                )
            } else if spec.bit == MenuBarMetrics::BATTERY {
                let bolt_iv = NSImageView::initWithFrame(
                    NSImageView::alloc(mtm),
                    CGRect::new(CGPoint::new(x, top_y + 0.5), CGSize::new(7.5, 9.0)),
                );
                bolt_iv.setImageScaling(NSImageScaling::ScaleNone);
                if let Some(img) = crate::ui::widgets::sf_symbol("bolt.fill", 7.2, false) {
                    bolt_iv.setImage(Some(&img));
                }
                bolt_iv.setContentTintColor(Some(&sec_col));
                bolt_iv.setHidden(true);
                self.addSubview(&bolt_iv);
                bolt = Some(bolt_iv);

                let dot = NSView::initWithFrame(
                    NSView::alloc(mtm),
                    CGRect::new(CGPoint::new(x, top_y + 13.0), CGSize::new(4.5, 4.5)),
                );
                dot.setWantsLayer(true);
                if let Some(layer) = dot.layer() {
                    layer.setCornerRadius(2.25);
                }
                dot.setHidden(true);
                self.addSubview(&dot);
                warn_dot = Some(dot);

                (
                    make_strip_label(
                        "BAT",
                        CGRect::new(CGPoint::new(x, top_y), CGSize::new(spec.width, 9.5)),
                        7.5,
                        weight_semi,
                        true,
                        &sec_col,
                        align,
                        mtm,
                    ),
                    make_strip_label(
                        "--",
                        CGRect::new(CGPoint::new(x, top_y + 8.5), CGSize::new(spec.width, 13.5)),
                        10.8,
                        weight_med,
                        true,
                        &lbl_col,
                        align,
                        mtm,
                    ),
                )
            } else {
                let dot = NSView::initWithFrame(
                    NSView::alloc(mtm),
                    CGRect::new(CGPoint::new(x, top_y + 13.0), CGSize::new(4.5, 4.5)),
                );
                dot.setWantsLayer(true);
                if let Some(layer) = dot.layer() {
                    layer.setCornerRadius(2.25);
                }
                dot.setHidden(true);
                self.addSubview(&dot);
                warn_dot = Some(dot);

                (
                    make_strip_label(
                        "",
                        CGRect::new(CGPoint::new(x, top_y), CGSize::new(spec.width, 9.0)),
                        7.2,
                        weight_semi,
                        false,
                        &sec_col,
                        align,
                        mtm,
                    ),
                    make_strip_label(
                        "--",
                        CGRect::new(CGPoint::new(x, top_y + 8.5), CGSize::new(spec.width, 13.5)),
                        10.8,
                        weight_med,
                        true,
                        &lbl_col,
                        align,
                        mtm,
                    ),
                )
            };
            self.addSubview(&top_lbl);
            self.addSubview(&bot_lbl);
            slots.push(SlotViews {
                bit: spec.bit,
                top_lbl,
                bot_lbl,
                bolt,
                warn_dot,
                x,
                width: spec.width,
                top_y,
            });
            x += spec.width + MENUBAR_SLOT_GAP;
        }
        self.ivars().slots.replace(slots);
    }

    /// In-place value & warning-tint update only — zero layout churn, zero width jitter.
    pub fn update_values(&self, sample: &MenuBarSample) {
        self.update_values_with_mode(sample, None);
    }

    /// Updates slot text and colors. Pass `Some(is_dark)` for offscreen menu bar rendering so
    /// captions stay crisp without vibrancy blending; pass `None` for in-window previews.
    pub fn update_values_with_mode(&self, sample: &MenuBarSample, bar_dark: Option<bool>) {
        if self.ivars().show_alert_dot.get() != sample.alert {
            self.ivars().show_alert_dot.set(sample.alert);
            self.setNeedsDisplay(true);
        }
        let (lbl_col, sec_col, dot_col) = match bar_dark {
            Some(true) => (
                NSColor::whiteColor(),
                NSColor::whiteColor().colorWithAlphaComponent(0.86),
                NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.78, 0.18, 1.0),
            ),
            Some(false) => (
                NSColor::blackColor().colorWithAlphaComponent(0.92),
                NSColor::blackColor().colorWithAlphaComponent(0.68),
                NSColor::colorWithSRGBRed_green_blue_alpha(0.92, 0.48, 0.0, 1.0),
            ),
            None => {
                let primary = NSColor::labelColor();
                let caption = primary.colorWithAlphaComponent(0.70);
                (primary, caption, NSColor::systemOrangeColor())
            }
        };
        if let Some(icon_view) = self.ivars().leading_icon.borrow().as_ref() {
            icon_view.setContentTintColor(Some(&lbl_col));
        }
        let val_font =
            NSFont::monospacedDigitSystemFontOfSize_weight(10.8, unsafe { NSFontWeightMedium });
        let bat_top_font =
            NSFont::monospacedDigitSystemFontOfSize_weight(7.5, unsafe { NSFontWeightSemibold });
        for slot in self.ivars().slots.borrow().iter() {
            let formatted = format_menu_bar_slot(slot.bit, sample);
            if slot.bit == MenuBarMetrics::NET {
                let up = format!("↑{}", formatted.top);
                let down = format!("↓{}", formatted.bottom);
                slot.top_lbl.setStringValue(&NSString::from_str(&up));
                slot.bot_lbl.setStringValue(&NSString::from_str(&down));
                slot.top_lbl.setTextColor(Some(&sec_col));
                slot.bot_lbl.setTextColor(Some(&lbl_col));
                continue;
            }
            slot.top_lbl
                .setStringValue(&NSString::from_str(&formatted.top));
            slot.bot_lbl
                .setStringValue(&NSString::from_str(&formatted.bottom));
            slot.top_lbl.setTextColor(Some(&sec_col));
            slot.bot_lbl.setTextColor(Some(&lbl_col));

            if slot.bit == MenuBarMetrics::BATTERY
                && let Some(bolt_iv) = slot.bolt.as_ref()
            {
                if formatted.charging_bolt {
                    let bolt_w = 7.5;
                    let tw =
                        measure_text_width(&formatted.top, &bat_top_font).min(slot.width - bolt_w);
                    let group_w = bolt_w + tw;
                    let gx = slot.x + ((slot.width - group_w) * 0.5).max(0.0);
                    bolt_iv.setContentTintColor(Some(&sec_col));
                    bolt_iv.setFrame(CGRect::new(
                        CGPoint::new(gx, slot.top_y + 0.5),
                        CGSize::new(bolt_w, 9.0),
                    ));
                    bolt_iv.setHidden(false);
                    slot.top_lbl.setAlignment(NSTextAlignment::Left);
                    slot.top_lbl.setFrame(CGRect::new(
                        CGPoint::new(gx + bolt_w, slot.top_y),
                        CGSize::new(tw + 2.0, 9.5),
                    ));
                } else {
                    bolt_iv.setHidden(true);
                    slot.top_lbl.setAlignment(NSTextAlignment::Center);
                    slot.top_lbl.setFrame(CGRect::new(
                        CGPoint::new(slot.x, slot.top_y),
                        CGSize::new(slot.width, 9.5),
                    ));
                }
            }

            if let Some(dot) = slot.warn_dot.as_ref() {
                if formatted.accent_warn {
                    let dot_d = 4.5;
                    let dot_gap = 2.0;
                    let tw = measure_text_width(&formatted.bottom, &val_font)
                        .min(slot.width - dot_d - dot_gap);
                    let group_w = dot_d + dot_gap + tw;
                    let gx = slot.x + ((slot.width - group_w) * 0.5).max(0.0);
                    if let Some(layer) = dot.layer() {
                        layer.setBackgroundColor(Some(&dot_col.CGColor()));
                    }
                    dot.setFrame(CGRect::new(
                        CGPoint::new(gx, slot.top_y + 8.5 + (13.5 - dot_d) * 0.5),
                        CGSize::new(dot_d, dot_d),
                    ));
                    dot.setHidden(false);
                    slot.bot_lbl.setAlignment(NSTextAlignment::Left);
                    slot.bot_lbl.setFrame(CGRect::new(
                        CGPoint::new(gx + dot_d + dot_gap, slot.top_y + 8.5),
                        CGSize::new(tw + 2.0, 13.5),
                    ));
                } else {
                    dot.setHidden(true);
                    slot.bot_lbl.setAlignment(NSTextAlignment::Center);
                    slot.bot_lbl.setFrame(CGRect::new(
                        CGPoint::new(slot.x, slot.top_y + 8.5),
                        CGSize::new(slot.width, 13.5),
                    ));
                }
            }
        }
    }
}

fn tint_template_symbol(
    src: &NSImage,
    color: &NSColor,
    size: CGSize,
    scale: f64,
) -> Option<Retained<NSImage>> {
    let px_w = (size.width * scale).ceil().max(1.0) as isize;
    let px_h = (size.height * scale).ceil().max(1.0) as isize;
    let rep = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            px_w,
            px_h,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            0,
            0,
        )
    }?;
    rep.setSize(size);
    let ctx = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep)?;
    let prev = NSGraphicsContext::currentContext();
    NSGraphicsContext::setCurrentContext(Some(&ctx));
    let dst = CGRect::new(CGPoint::ZERO, size);
    src.drawInRect_fromRect_operation_fraction(
        dst,
        CGRect::ZERO,
        NSCompositingOperation::SourceOver,
        1.0,
    );
    color.setFill();
    let cg = ctx.CGContext();
    CGContext::set_blend_mode(Some(&cg), objc2_core_graphics::CGBlendMode::SourceIn);
    CGContext::fill_rect(Some(&cg), dst);
    ctx.flushGraphics();
    NSGraphicsContext::setCurrentContext(prev.as_deref());
    let img = NSImage::initWithSize(NSImage::alloc(), size);
    img.addRepresentation(&rep);
    img.setTemplate(false);
    Some(img)
}

fn make_para_style(align: NSTextAlignment) -> Retained<NSMutableParagraphStyle> {
    let style = NSMutableParagraphStyle::new();
    style.setAlignment(align);
    style.setLineBreakMode(NSLineBreakMode::ByClipping);
    style
}

fn measure_text_width(text: &str, font: &NSFont) -> f64 {
    if text.is_empty() {
        return 0.0;
    }
    let ns_text = NSString::from_str(text);
    let keys: &[&NSAttributedStringKey] = unsafe { &[NSFontAttributeName] };
    let vals: &[&AnyObject] = &[font];
    let attrs = NSDictionary::from_slices(keys, vals);
    unsafe { ns_text.sizeWithAttributes(Some(&attrs)).width }
}

/// Zero-view-tree direct bitmap renderer for the menu bar status item.
/// Caches fonts, paragraph styles, and tinted SF Symbols so ticks allocate no `NSView` hierarchy.
struct MenuBarDirectRenderer {
    font_caption: Retained<NSFont>,
    font_val: Retained<NSFont>,
    font_bat_top: Retained<NSFont>,
    font_net_val: Retained<NSFont>,
    para_left: Retained<NSMutableParagraphStyle>,
    para_center: Retained<NSMutableParagraphStyle>,
    para_right: Retained<NSMutableParagraphStyle>,
    sparkles_base: Option<Retained<NSImage>>,
    bolt_base: Option<Retained<NSImage>>,
    cached_sparkles: Option<((u32, bool), Retained<NSImage>)>,
    cached_bolt: Option<((u32, bool), Retained<NSImage>)>,
}

impl MenuBarDirectRenderer {
    fn new() -> Self {
        let semi = unsafe { NSFontWeightSemibold };
        let med = unsafe { NSFontWeightMedium };
        Self {
            font_caption: NSFont::systemFontOfSize_weight(7.2, semi),
            font_val: NSFont::monospacedDigitSystemFontOfSize_weight(10.8, med),
            font_bat_top: NSFont::monospacedDigitSystemFontOfSize_weight(7.5, semi),
            font_net_val: NSFont::monospacedDigitSystemFontOfSize_weight(9.2, med),
            para_left: make_para_style(NSTextAlignment::Left),
            para_center: make_para_style(NSTextAlignment::Center),
            para_right: make_para_style(NSTextAlignment::Right),
            sparkles_base: crate::ui::widgets::sf_symbol("sparkles", 13.5, false),
            bolt_base: crate::ui::widgets::sf_symbol("bolt.fill", 7.2, false),
            cached_sparkles: None,
            cached_bolt: None,
        }
    }

    fn sparkles_for(
        &mut self,
        scale_key: u32,
        is_dark: bool,
        color: &NSColor,
        scale: f64,
    ) -> Option<Retained<NSImage>> {
        let key = (scale_key, is_dark);
        if let Some((k, img)) = &self.cached_sparkles
            && *k == key
        {
            return Some(img.clone());
        }
        let img = tint_template_symbol(
            self.sparkles_base.as_ref()?,
            color,
            CGSize::new(15.0, 15.0),
            scale,
        )?;
        self.cached_sparkles = Some((key, img.clone()));
        Some(img)
    }

    fn bolt_for(
        &mut self,
        scale_key: u32,
        is_dark: bool,
        color: &NSColor,
        scale: f64,
    ) -> Option<Retained<NSImage>> {
        let key = (scale_key, is_dark);
        if let Some((k, img)) = &self.cached_bolt
            && *k == key
        {
            return Some(img.clone());
        }
        let img = tint_template_symbol(
            self.bolt_base.as_ref()?,
            color,
            CGSize::new(7.5, 9.0),
            scale,
        )?;
        self.cached_bolt = Some((key, img.clone()));
        Some(img)
    }

    fn draw_text(
        text: &str,
        rect: CGRect,
        font: &NSFont,
        color: &NSColor,
        para: &NSMutableParagraphStyle,
    ) {
        if text.is_empty() {
            return;
        }
        let ns_text = NSString::from_str(text);
        let keys: &[&NSAttributedStringKey] = unsafe {
            &[
                NSFontAttributeName,
                NSForegroundColorAttributeName,
                NSParagraphStyleAttributeName,
            ]
        };
        let vals: &[&AnyObject] = &[font, color, para];
        let attrs = NSDictionary::from_slices(keys, vals);
        unsafe {
            ns_text.drawInRect_withAttributes(rect, Some(&attrs));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render(
        &mut self,
        metrics: MenuBarMetrics,
        sample: &MenuBarSample,
        has_battery: bool,
        show_icon: bool,
        width: f64,
        height: f64,
        scale: f64,
        is_dark: bool,
    ) -> Option<Retained<NSImage>> {
        if width < 1.0 || height < 1.0 {
            return None;
        }
        let scale_key = (scale * 10.0).round() as u32;
        let (lbl_col, sec_col, dot_col) = if is_dark {
            (
                NSColor::whiteColor(),
                NSColor::whiteColor().colorWithAlphaComponent(0.86),
                NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.78, 0.18, 1.0),
            )
        } else {
            (
                NSColor::blackColor().colorWithAlphaComponent(0.92),
                NSColor::blackColor().colorWithAlphaComponent(0.68),
                NSColor::colorWithSRGBRed_green_blue_alpha(0.92, 0.48, 0.0, 1.0),
            )
        };
        let specs = menu_bar_slot_specs(metrics, has_battery);
        let show_leading = menu_bar_shows_icon(metrics, has_battery, show_icon);
        let sparkles_img = show_leading
            .then(|| self.sparkles_for(scale_key, is_dark, &lbl_col, scale))
            .flatten();
        let bolt_img = specs
            .iter()
            .any(|s| s.bit == MenuBarMetrics::BATTERY)
            .then(|| self.bolt_for(scale_key, is_dark, &sec_col, scale))
            .flatten();

        let px_w = (width * scale).ceil().max(1.0) as isize;
        let px_h = (height * scale).ceil().max(1.0) as isize;
        let rep = unsafe {
            NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(),
                std::ptr::null_mut(),
                px_w,
                px_h,
                8,
                4,
                true,
                false,
                NSDeviceRGBColorSpace,
                0,
                0,
            )
        }?;
        let pt_size = CGSize::new(width, height);
        rep.setSize(pt_size);
        let base_ctx = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep)?;
        let cg_ctx = base_ctx.CGContext();
        CGContext::save_g_state(Some(&cg_ctx));
        CGContext::set_allows_antialiasing(Some(&cg_ctx), true);
        CGContext::set_should_antialias(Some(&cg_ctx), true);
        CGContext::set_allows_font_smoothing(Some(&cg_ctx), false);
        CGContext::set_should_smooth_fonts(Some(&cg_ctx), false);
        CGContext::set_allows_font_subpixel_positioning(Some(&cg_ctx), true);
        CGContext::set_should_subpixel_position_fonts(Some(&cg_ctx), true);
        CGContext::translate_ctm(Some(&cg_ctx), 0.0, height);
        CGContext::scale_ctm(Some(&cg_ctx), 1.0, -1.0);
        let flipped_ctx = NSGraphicsContext::graphicsContextWithCGContext_flipped(&cg_ctx, true);

        let prev = NSGraphicsContext::currentContext();
        NSGraphicsContext::setCurrentContext(Some(&flipped_ctx));

        if show_leading {
            let icon_sz = 15.0;
            let icon_x = if specs.is_empty() {
                (width - icon_sz) * 0.5
            } else {
                MENUBAR_PAD_X + (MENUBAR_ICON_SLOT_W - icon_sz) * 0.5
            };
            let icon_y = ((height - icon_sz) * 0.5).floor();
            if let Some(img) = sparkles_img.as_ref() {
                unsafe {
                    img.drawInRect_fromRect_operation_fraction_respectFlipped_hints(
                        CGRect::new(CGPoint::new(icon_x, icon_y), CGSize::new(icon_sz, icon_sz)),
                        CGRect::ZERO,
                        NSCompositingOperation::SourceOver,
                        1.0,
                        true,
                        None,
                    );
                }
            }
            if sample.alert {
                NSColor::systemOrangeColor().setFill();
                NSBezierPath::bezierPathWithOvalInRect(CGRect::new(
                    CGPoint::new(icon_x + 12.0, (icon_y - 0.5).max(1.0)),
                    CGSize::new(4.5, 4.5),
                ))
                .fill();
            }
        }

        let band_h = 22.0;
        let top_y = ((height - band_h) * 0.5).floor();
        let mut x = if show_leading {
            MENUBAR_PAD_X + MENUBAR_ICON_SLOT_W + MENUBAR_ICON_GAP
        } else {
            MENUBAR_PAD_X
        };
        for spec in specs {
            let formatted = format_menu_bar_slot(spec.bit, sample);
            if spec.bit == MenuBarMetrics::NET {
                let up = format!("↑{}", formatted.top);
                let down = format!("↓{}", formatted.bottom);
                Self::draw_text(
                    &up,
                    CGRect::new(CGPoint::new(x, top_y + 0.5), CGSize::new(spec.width, 10.5)),
                    &self.font_net_val,
                    &sec_col,
                    &self.para_right,
                );
                Self::draw_text(
                    &down,
                    CGRect::new(CGPoint::new(x, top_y + 11.0), CGSize::new(spec.width, 10.5)),
                    &self.font_net_val,
                    &lbl_col,
                    &self.para_right,
                );
            } else {
                if spec.bit == MenuBarMetrics::BATTERY {
                    if formatted.charging_bolt {
                        let bolt_w = 7.5;
                        let tw = measure_text_width(&formatted.top, &self.font_bat_top)
                            .min(spec.width - bolt_w);
                        let group_w = bolt_w + tw;
                        let gx = x + ((spec.width - group_w) * 0.5).max(0.0);
                        if let Some(img) = bolt_img.as_ref() {
                            unsafe {
                                img.drawInRect_fromRect_operation_fraction_respectFlipped_hints(
                                    CGRect::new(
                                        CGPoint::new(gx, top_y + 0.5),
                                        CGSize::new(bolt_w, 9.0),
                                    ),
                                    CGRect::ZERO,
                                    NSCompositingOperation::SourceOver,
                                    1.0,
                                    true,
                                    None,
                                );
                            }
                        }
                        Self::draw_text(
                            &formatted.top,
                            CGRect::new(
                                CGPoint::new(gx + bolt_w, top_y),
                                CGSize::new(tw + 2.0, 9.5),
                            ),
                            &self.font_bat_top,
                            &sec_col,
                            &self.para_left,
                        );
                    } else {
                        Self::draw_text(
                            &formatted.top,
                            CGRect::new(CGPoint::new(x, top_y), CGSize::new(spec.width, 9.5)),
                            &self.font_bat_top,
                            &sec_col,
                            &self.para_center,
                        );
                    }
                } else {
                    Self::draw_text(
                        &formatted.top,
                        CGRect::new(CGPoint::new(x, top_y), CGSize::new(spec.width, 9.0)),
                        &self.font_caption,
                        &sec_col,
                        &self.para_center,
                    );
                }

                if formatted.accent_warn {
                    let dot_d = 4.5;
                    let dot_gap = 2.0;
                    let tw = measure_text_width(&formatted.bottom, &self.font_val)
                        .min(spec.width - dot_d - dot_gap);
                    let group_w = dot_d + dot_gap + tw;
                    let gx = x + ((spec.width - group_w) * 0.5).max(0.0);
                    dot_col.setFill();
                    NSBezierPath::bezierPathWithOvalInRect(CGRect::new(
                        CGPoint::new(gx, top_y + 8.5 + (13.5 - dot_d) * 0.5),
                        CGSize::new(dot_d, dot_d),
                    ))
                    .fill();
                    Self::draw_text(
                        &formatted.bottom,
                        CGRect::new(
                            CGPoint::new(gx + dot_d + dot_gap, top_y + 8.5),
                            CGSize::new(tw + 2.0, 13.5),
                        ),
                        &self.font_val,
                        &lbl_col,
                        &self.para_left,
                    );
                } else {
                    Self::draw_text(
                        &formatted.bottom,
                        CGRect::new(CGPoint::new(x, top_y + 8.5), CGSize::new(spec.width, 13.5)),
                        &self.font_val,
                        &lbl_col,
                        &self.para_center,
                    );
                }
            }
            x += spec.width + MENUBAR_SLOT_GAP;
        }

        flipped_ctx.flushGraphics();
        NSGraphicsContext::setCurrentContext(prev.as_deref());
        CGContext::restore_g_state(Some(&cg_ctx));

        let img = NSImage::initWithSize(NSImage::alloc(), pt_size);
        img.addRepresentation(&rep);
        img.setTemplate(false);
        Some(img)
    }
}

pub struct MenuBarManager {
    item: Option<Retained<NSStatusItem>>,
    renderer: MenuBarDirectRenderer,
    last_length: f64,
    last_render_key: String,
    target: Retained<StatusTarget>,
    on_popover: PopoverCallback,
    popover: Option<PopoverController>,
    popover_appearance: RefCell<Option<Retained<NSAppearance>>>,
    popover_process_sort: Cell<ProcessSort>,
    global_monitor: Option<Retained<AnyObject>>,
    local_monitor: Option<Retained<AnyObject>>,
    mtm: MainThreadMarker,
}

impl MenuBarManager {
    pub fn new(
        on_status: StatusCallback,
        on_popover: PopoverCallback,
        _on_close: CloseCallback,
        mtm: MainThreadMarker,
    ) -> Self {
        let target = StatusTarget::new(on_status, mtm);
        Self {
            item: None,
            renderer: MenuBarDirectRenderer::new(),
            last_length: 0.0,
            last_render_key: String::new(),
            target,
            on_popover,
            popover: None,
            popover_appearance: RefCell::new(None),
            popover_process_sort: Cell::new(ProcessSort::Cpu),
            global_monitor: None,
            local_monitor: None,
            mtm,
        }
    }

    pub fn set_process_sort(&self, sort: ProcessSort) {
        self.popover_process_sort.set(sort);
        if let Some(pop) = self.popover.as_ref() {
            pop.set_process_sort(sort);
        }
    }

    pub fn is_popover_open(&self) -> bool {
        self.popover
            .as_ref()
            .is_some_and(PopoverController::is_visible)
    }

    pub fn set_popover_appearance(&self, appearance: Option<&NSAppearance>) {
        self.popover_appearance
            .replace(appearance.map(objc2::Message::retain));
        if let Some(pop) = self.popover.as_ref() {
            pop.panel().setAppearance(appearance);
        }
    }

    pub fn install(
        &mut self,
        lang: Lang,
        metrics: MenuBarMetrics,
        has_battery: bool,
        show_icon: bool,
    ) {
        if self.item.is_some() {
            return;
        }
        let bar = NSStatusBar::systemStatusBar();
        let w = menu_bar_strip_width(metrics, has_battery, show_icon);
        let item = bar.statusItemWithLength(w);
        if let Some(btn) = item.button(self.mtm) {
            btn.setImage(None);
            btn.setTitle(&NSString::from_str(""));
            btn.setToolTip(Some(&NSString::from_str(
                lang.t("Tido 状态看护", "Tido Menu Bar Monitor"),
            )));
            unsafe {
                btn.setTarget(Some(&*self.target));
                btn.setAction(Some(sel!(tidoStatusClicked:)));
                let _ = btn.sendActionOn(NSEventMask::LeftMouseUp | NSEventMask::RightMouseUp);
            }
        }
        self.last_length = w;
        self.last_render_key.clear();
        self.item = Some(item);
        self.update_title(metrics, &MenuBarSample::default(), has_battery, show_icon);
    }

    pub fn remove(&mut self) {
        self.close_popover();
        self.last_length = 0.0;
        self.last_render_key.clear();
        if let Some(item) = self.item.take() {
            NSStatusBar::systemStatusBar().removeStatusItem(&item);
        }
    }

    pub fn update_title(
        &mut self,
        metrics: MenuBarMetrics,
        sample: &MenuBarSample,
        has_battery: bool,
        show_icon: bool,
    ) {
        let Some(item) = self.item.as_ref() else {
            return;
        };
        let Some(btn) = item.button(self.mtm) else {
            return;
        };
        let target_w = menu_bar_strip_width(metrics, has_battery, show_icon);
        if (target_w - self.last_length).abs() > 0.5 {
            item.setLength(target_w);
            self.last_length = target_w;
        }
        let specs = menu_bar_slot_specs(metrics, has_battery);
        let appearance = btn
            .window()
            .map(|w| w.effectiveAppearance())
            .unwrap_or_else(|| btn.effectiveAppearance());
        let app_name = appearance.name().to_string();

        // Native template icon fast-path when no metrics and no alert dot are displayed.
        if specs.is_empty() && !sample.alert {
            let key = format!("icon|{app_name}");
            if self.last_render_key != key {
                btn.setImage(self.renderer.sparkles_base.as_deref());
                self.last_render_key = key;
            }
            return;
        }

        let scale = btn
            .window()
            .map_or(2.0, |w| w.backingScaleFactor())
            .max(1.0);
        let scale_key = (scale * 10.0).round() as u32;
        let mut key = format!(
            "{}|{}|{}|{app_name}|{scale_key}|{}",
            metrics.raw(),
            u8::from(has_battery),
            u8::from(show_icon),
            u8::from(sample.alert)
        );
        for spec in &specs {
            let f = format_menu_bar_slot(spec.bit, sample);
            key.push('|');
            key.push_str(&f.top);
            key.push(':');
            key.push_str(&f.bottom);
            key.push(':');
            key.push(if f.accent_warn { 'w' } else { 'n' });
            key.push(if f.charging_bolt { 'b' } else { '-' });
        }
        if self.last_render_key == key {
            return;
        }

        let h = btn
            .bounds()
            .size
            .height
            .max(NSStatusBar::systemStatusBar().thickness())
            .max(22.0)
            .floor();
        let is_dark = app_name.to_ascii_lowercase().contains("dark");
        if let Some(img) = self.renderer.render(
            metrics,
            sample,
            has_battery,
            show_icon,
            target_w,
            h,
            scale,
            is_dark,
        ) {
            btn.setImage(Some(&img));
            self.last_render_key = key;
        }
    }

    pub fn show_context_menu(
        &self,
        lang: Lang,
        active_metrics: MenuBarMetrics,
        has_battery: bool,
        show_icon: bool,
    ) {
        let Some(item) = self.item.as_ref() else {
            return;
        };
        let Some(btn) = item.button(self.mtm) else {
            return;
        };
        let menu = NSMenu::initWithTitle(NSMenu::alloc(self.mtm), &NSString::from_str("Tido"));
        let add = |title: &str, action: Sel| {
            let mi = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(self.mtm),
                    &NSString::from_str(title),
                    Some(action),
                    &NSString::from_str(""),
                )
            };
            unsafe { mi.setTarget(Some(&*self.target)) };
            menu.addItem(&mi);
        };
        add(lang.t("打开 Tido", "Open Tido"), sel!(tidoMenuOpen:));
        add(lang.t("垃圾清理", "Clean Junk"), sel!(tidoMenuSmart:));
        add(lang.t("空间分析", "Disk Usage"), sel!(tidoMenuSpace:));
        add(
            lang.t("系统优化…", "System Optimize…"),
            sel!(tidoMenuOptimize:),
        );
        menu.addItem(&NSMenuItem::separatorItem(self.mtm));

        let header = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(self.mtm),
                &NSString::from_str(lang.t("状态栏展示属性", "Menu Bar Metrics")),
                None,
                &NSString::from_str(""),
            )
        };
        header.setEnabled(false);
        menu.addItem(&header);

        let specs_empty = menu_bar_slot_specs(active_metrics, has_battery).is_empty();
        let icon_mi = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(self.mtm),
                &NSString::from_str(lang.t("显示首位图标", "Show Leading Icon")),
                Some(sel!(tidoToggleShowIcon:)),
                &NSString::from_str(""),
            )
        };
        icon_mi.setState(
            if menu_bar_shows_icon(active_metrics, has_battery, show_icon) {
                1
            } else {
                0
            },
        );
        icon_mi.setEnabled(!specs_empty);
        unsafe { icon_mi.setTarget(Some(&*self.target)) };
        menu.addItem(&icon_mi);

        for (bit, zh, en) in MenuBarMetrics::ITEMS {
            if bit == MenuBarMetrics::BATTERY && !has_battery {
                continue;
            }
            let mi = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(self.mtm),
                    &NSString::from_str(lang.t(zh, en)),
                    Some(sel!(tidoToggleMetric:)),
                    &NSString::from_str(""),
                )
            };
            mi.setTag(isize::from(bit));
            mi.setState(if active_metrics.has(bit) { 1 } else { 0 });
            unsafe { mi.setTarget(Some(&*self.target)) };
            menu.addItem(&mi);
        }

        menu.addItem(&NSMenuItem::separatorItem(self.mtm));
        add(lang.t("偏好设置…", "Settings…"), sel!(tidoMenuSettings:));
        add(lang.t("退出 Tido", "Quit Tido"), sel!(tidoMenuQuit:));
        let _ = menu.popUpMenuPositioningItem_atLocation_inView(
            None,
            CGPoint::new(0.0, btn.bounds().size.height + 4.0),
            Some(&btn),
        );
    }

    pub fn open_popover(
        &mut self,
        snapshot: Option<&SystemSnapshot>,
        reclaimable: &ReclaimableSummary,
        keep_awake: bool,
        lang: Lang,
        on_outside_click: CloseCallback,
    ) {
        let Some(item) = self.item.as_ref() else {
            return;
        };
        let Some(btn) = item.button(self.mtm) else {
            return;
        };
        let Some(btn_win) = btn.window() else {
            return;
        };
        let anchor_screen = btn_win.convertRectToScreen(btn.frame());
        let visible = btn_win
            .screen()
            .or_else(|| objc2_app_kit::NSScreen::mainScreen(self.mtm))
            .map_or(
                CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(1440.0, 900.0)),
                |s| s.visibleFrame(),
            );
        let pop = self.popover.get_or_insert_with(|| {
            let p = PopoverController::new(
                Rc::clone(&self.on_popover),
                Rc::clone(&on_outside_click),
                self.mtm,
            );
            p.set_process_sort(self.popover_process_sort.get());
            p.panel()
                .setAppearance(self.popover_appearance.borrow().as_deref());
            p
        });
        pop.show(
            anchor_screen,
            visible,
            snapshot,
            reclaimable,
            keep_awake,
            lang,
        );
        self.install_monitors(on_outside_click);
    }

    pub fn update_popover(
        &self,
        snapshot: Option<&SystemSnapshot>,
        reclaimable: &ReclaimableSummary,
        keep_awake: bool,
        lang: Lang,
    ) {
        if let Some(pop) = self.popover.as_ref()
            && pop.is_visible()
        {
            pop.render(snapshot, reclaimable, keep_awake, lang, None);
        }
    }

    pub fn close_popover(&mut self) {
        self.remove_monitors();
        if let Some(pop) = self.popover.take() {
            pop.close();
        }
    }

    fn install_monitors(&mut self, on_outside_click: CloseCallback) {
        self.remove_monitors();
        let Some(panel_ref) = self.popover.as_ref().map(|p| p.panel().retain()) else {
            return;
        };
        let mask = NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown;
        let cb_g = Rc::clone(&on_outside_click);
        let g_block = RcBlock::new(move |_ev: std::ptr::NonNull<NSEvent>| {
            cb_g();
        });
        let gm = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(mask, &g_block);
        self.global_monitor = gm;
        let status_win = self
            .item
            .as_ref()
            .and_then(|it| it.button(self.mtm))
            .and_then(|b| b.window());
        let cb_l = on_outside_click;
        let l_block = RcBlock::new(move |ev: std::ptr::NonNull<NSEvent>| -> *mut NSEvent {
            let ev_ref = unsafe { ev.as_ref() };
            let win = MainThreadMarker::new().and_then(|mtm| ev_ref.window(mtm));
            let inside_popover = win.as_ref().is_some_and(|w| {
                std::ptr::eq(
                    Retained::as_ptr(w) as *const (),
                    Retained::as_ptr(&panel_ref) as *const (),
                )
            });
            let inside_status = match (&win, &status_win) {
                (Some(w), Some(sw)) => std::ptr::eq(
                    Retained::as_ptr(w) as *const (),
                    Retained::as_ptr(sw) as *const (),
                ),
                _ => false,
            };
            if !inside_popover && !inside_status {
                cb_l();
            }
            ev.as_ptr()
        });
        let lm = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &l_block) };
        self.local_monitor = lm;
        let _ = NSApplication::sharedApplication(self.mtm);
    }

    fn remove_monitors(&mut self) {
        if let Some(m) = self.global_monitor.take() {
            unsafe { NSEvent::removeMonitor(&m) };
        }
        if let Some(m) = self.local_monitor.take() {
            unsafe { NSEvent::removeMonitor(&m) };
        }
    }
}

impl Drop for MenuBarManager {
    fn drop(&mut self) {
        self.remove_monitors();
        if let Some(item) = self.item.take() {
            NSStatusBar::systemStatusBar().removeStatusItem(&item);
        }
    }
}
