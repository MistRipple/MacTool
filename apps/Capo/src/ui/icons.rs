//! Bespoke uniform 18x18pt (36x36px @2x Retina) macOS template vector icons &
//! instant `level = 1005` floating hover tooltip (renders cleanly above `level = 1000` capture overlays).

use std::cell::{Cell, RefCell};

use objc2::rc::Retained;
use objc2::{AnyThread, DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSBackingStoreType, NSBezelStyle, NSBitmapImageRep, NSButton, NSCalibratedRGBColorSpace,
    NSCellImagePosition, NSColor, NSEvent, NSFont, NSGraphicsContext, NSImage, NSPanel, NSScreen,
    NSStringDrawing, NSTextAlignment, NSTextField, NSTrackingArea, NSTrackingAreaOptions, NSView,
    NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGColor, CGContext, CGLineCap, CGLineJoin, CGPath};
use objc2_foundation::{NSDictionary, NSObjectProtocol, NSString};

use crate::ui::glass::{is_dark_effective, is_dark_view};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub enum CapoIcon {
    Rect = 0,
    Ellipse = 1,
    Arrow = 2,
    Mosaic = 3,
    Blur = 4,
    StepCounter = 5,
    Text = 6,
    Undo = 7,
    Redo = 8,
    ScrollCapture = 9,
    Record = 10,
    Pin = 11,
    Save = 12,
    Cancel = 13,
    Done = 14,
    Pause = 15,
    Play = 16,
    Stop = 17,
    DotSmall = 18,
    DotMedium = 19,
    DotLarge = 20,
    Pen = 21,
    Brush = 22,
    Ocr = 23,
    Spotlight = 24,
}

const ICON_COUNT: usize = 25;

thread_local! {
    /// Zero-hash O(1) process-lifetime cache for all 21 Retina template icons (~100 KB total RAM).
    static ICON_CACHE: RefCell<[Option<Retained<NSImage>>; ICON_COUNT]> =
        const { RefCell::new([const { None }; ICON_COUNT]) };
}

/// Returns a cached 18x18pt @2x Retina template `NSImage` with identical optical weight (`1.6pt`
/// stroke, `Round` caps & joins, balanced `13.5x13.5pt` core) in O(1) with zero repeat allocations.
pub fn render_icon(icon: CapoIcon) -> Option<Retained<NSImage>> {
    let idx = icon as usize;
    ICON_CACHE.with(|cache| {
        if let Some(ref existing) = cache.borrow()[idx] {
            return Some(existing.clone());
        }
        let img = rasterize_icon(icon)?;
        cache.borrow_mut()[idx] = Some(img.clone());
        Some(img)
    })
}

fn rasterize_icon(icon: CapoIcon) -> Option<Retained<NSImage>> {
    const PT: f64 = 18.0;
    const SCALE: f64 = 2.0;
    let px = (PT * SCALE) as isize;

    let rep = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            px,
            px,
            8,
            4,
            true,
            false,
            NSCalibratedRGBColorSpace,
            0,
            0,
        )
    }?;
    rep.setSize(CGSize::new(PT, PT));

    let ns_ctx = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep)?;
    let prev = NSGraphicsContext::currentContext();
    NSGraphicsContext::setCurrentContext(Some(&ns_ctx));
    ns_ctx.setShouldAntialias(true);

    let cg = ns_ctx.CGContext();
    // Flip to top-left origin `(0..18, 0..18)` for crisp, intuitive geometry.
    CGContext::save_g_state(Some(&cg));
    CGContext::translate_ctm(Some(&cg), 0.0, PT);
    CGContext::scale_ctm(Some(&cg), 1.0, -1.0);

    let ink = CGColor::new_srgb(1.0, 1.0, 1.0, 1.0);
    CGContext::set_stroke_color_with_color(Some(&cg), Some(&ink));
    CGContext::set_fill_color_with_color(Some(&cg), Some(&ink));
    CGContext::set_line_width(Some(&cg), 1.6);
    CGContext::set_line_cap(Some(&cg), CGLineCap::Round);
    CGContext::set_line_join(Some(&cg), CGLineJoin::Round);

    draw_icon_geometry(&cg, icon);

    CGContext::restore_g_state(Some(&cg));
    ns_ctx.flushGraphics();
    NSGraphicsContext::setCurrentContext(prev.as_deref());

    let img = NSImage::initWithSize(NSImage::alloc(), CGSize::new(PT, PT));
    img.addRepresentation(&rep);
    img.setTemplate(true);
    Some(img)
}

fn stroke_rounded_rect(cg: &CGContext, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let rect = CGRect::new(CGPoint::new(x, y), CGSize::new(w, h));
    let path = unsafe { CGPath::with_rounded_rect(rect, r, r, std::ptr::null()) };
    CGContext::add_path(Some(cg), Some(&path));
    CGContext::stroke_path(Some(cg));
}

fn fill_rounded_rect(cg: &CGContext, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let rect = CGRect::new(CGPoint::new(x, y), CGSize::new(w, h));
    let path = unsafe { CGPath::with_rounded_rect(rect, r, r, std::ptr::null()) };
    CGContext::add_path(Some(cg), Some(&path));
    CGContext::fill_path(Some(cg));
}

fn fill_circle(cg: &CGContext, cx: f64, cy: f64, r: f64) {
    let rect = CGRect::new(CGPoint::new(cx - r, cy - r), CGSize::new(r * 2.0, r * 2.0));
    CGContext::fill_ellipse_in_rect(Some(cg), rect);
}

fn draw_icon_geometry(cg: &CGContext, icon: CapoIcon) {
    match icon {
        CapoIcon::Rect => {
            stroke_rounded_rect(cg, 2.5, 3.5, 13.0, 11.0, 2.2);
        }
        CapoIcon::Ellipse => {
            CGContext::stroke_ellipse_in_rect(
                Some(cg),
                CGRect::new(CGPoint::new(2.75, 2.75), CGSize::new(12.5, 12.5)),
            );
        }
        CapoIcon::Arrow => {
            CGContext::begin_path(Some(cg));
            CGContext::move_to_point(Some(cg), 3.6, 14.4);
            CGContext::add_line_to_point(Some(cg), 14.2, 3.8);
            CGContext::move_to_point(Some(cg), 8.2, 3.6);
            CGContext::add_line_to_point(Some(cg), 14.4, 3.6);
            CGContext::add_line_to_point(Some(cg), 14.4, 9.8);
            CGContext::stroke_path(Some(cg));
        }
        CapoIcon::Mosaic => {
            // 13x13 rounded frame containing a crisp 3x3 checkerboard of equal tiles
            stroke_rounded_rect(cg, 2.5, 2.5, 13.0, 13.0, 2.2);
            let origin = 3.75;
            let cell = 3.5;
            for row in 0..3 {
                for col in 0..3 {
                    if (row + col) % 2 == 0 {
                        CGContext::fill_rect(
                            Some(cg),
                            CGRect::new(
                                CGPoint::new(
                                    origin + col as f64 * cell,
                                    origin + row as f64 * cell,
                                ),
                                CGSize::new(cell, cell),
                            ),
                        );
                    }
                }
            }
        }
        CapoIcon::Blur => {
            // Crisp radial Gaussian bokeh matrix (13x13 optical core, varying dot radii)
            let soft = CGColor::new_srgb(1.0, 1.0, 1.0, 0.55);
            let mid = CGColor::new_srgb(1.0, 1.0, 1.0, 0.80);
            let solid = CGColor::new_srgb(1.0, 1.0, 1.0, 1.0);

            // Outer ring (8 smaller soft dots)
            CGContext::set_fill_color_with_color(Some(cg), Some(&soft));
            for i in 0..8 {
                let ang = (i as f64) * std::f64::consts::FRAC_PI_4;
                fill_circle(cg, 9.0 + ang.cos() * 5.6, 9.0 + ang.sin() * 5.6, 1.05);
            }
            // Middle ring (4 medium dots)
            CGContext::set_fill_color_with_color(Some(cg), Some(&mid));
            for i in 0..4 {
                let ang = (i as f64) * std::f64::consts::FRAC_PI_2 + std::f64::consts::FRAC_PI_4;
                fill_circle(cg, 9.0 + ang.cos() * 3.1, 9.0 + ang.sin() * 3.1, 1.35);
            }
            // Center focal dot
            CGContext::set_fill_color_with_color(Some(cg), Some(&solid));
            fill_circle(cg, 9.0, 9.0, 1.85);
        }
        CapoIcon::StepCounter => {
            CGContext::stroke_ellipse_in_rect(
                Some(cg),
                CGRect::new(CGPoint::new(2.75, 2.75), CGSize::new(12.5, 12.5)),
            );
            // Crisp geometric "1" inside the circle (identical stroke aesthetic, zero font drift)
            CGContext::begin_path(Some(cg));
            CGContext::move_to_point(Some(cg), 7.6, 6.8);
            CGContext::add_line_to_point(Some(cg), 9.2, 5.5);
            CGContext::add_line_to_point(Some(cg), 9.2, 12.3);
            CGContext::move_to_point(Some(cg), 7.5, 12.3);
            CGContext::add_line_to_point(Some(cg), 10.9, 12.3);
            CGContext::stroke_path(Some(cg));
        }
        CapoIcon::Text => {
            // Balanced geometric serif "T" occupying the exact 12x12.5pt optical core
            CGContext::set_line_width(Some(cg), 1.75);
            CGContext::begin_path(Some(cg));
            CGContext::move_to_point(Some(cg), 3.6, 4.8);
            CGContext::add_line_to_point(Some(cg), 3.6, 3.4);
            CGContext::add_line_to_point(Some(cg), 14.4, 3.4);
            CGContext::add_line_to_point(Some(cg), 14.4, 4.8);
            CGContext::move_to_point(Some(cg), 9.0, 3.6);
            CGContext::add_line_to_point(Some(cg), 9.0, 14.6);
            CGContext::move_to_point(Some(cg), 6.5, 14.6);
            CGContext::add_line_to_point(Some(cg), 11.5, 14.6);
            CGContext::stroke_path(Some(cg));
        }
        CapoIcon::Undo => {
            // Smooth curved undo arrow
            CGContext::begin_path(Some(cg));
            CGContext::move_to_point(Some(cg), 6.2, 4.0);
            CGContext::add_line_to_point(Some(cg), 3.2, 6.8);
            CGContext::add_line_to_point(Some(cg), 6.2, 9.6);
            CGContext::move_to_point(Some(cg), 3.6, 6.8);
            CGContext::add_line_to_point(Some(cg), 10.8, 6.8);
            CGContext::add_arc(
                Some(cg),
                10.8,
                10.4,
                3.6,
                -std::f64::consts::FRAC_PI_2,
                std::f64::consts::FRAC_PI_2,
                0,
            );
            CGContext::add_line_to_point(Some(cg), 6.8, 14.0);
            CGContext::stroke_path(Some(cg));
        }
        CapoIcon::Redo => {
            // Exact mirror of Undo
            CGContext::save_g_state(Some(cg));
            CGContext::translate_ctm(Some(cg), 18.0, 0.0);
            CGContext::scale_ctm(Some(cg), -1.0, 1.0);
            draw_icon_geometry(cg, CapoIcon::Undo);
            CGContext::restore_g_state(Some(cg));
        }
        CapoIcon::ScrollCapture => {
            // Vertical tall document outline + crisp double vertical scroll arrows
            stroke_rounded_rect(cg, 3.2, 2.4, 11.6, 13.2, 2.2);
            CGContext::set_line_width(Some(cg), 1.45);
            CGContext::begin_path(Some(cg));
            CGContext::move_to_point(Some(cg), 9.0, 5.2);
            CGContext::add_line_to_point(Some(cg), 9.0, 12.8);
            // Up chevron
            CGContext::move_to_point(Some(cg), 6.8, 7.2);
            CGContext::add_line_to_point(Some(cg), 9.0, 5.0);
            CGContext::add_line_to_point(Some(cg), 11.2, 7.2);
            // Down chevron
            CGContext::move_to_point(Some(cg), 6.8, 10.8);
            CGContext::add_line_to_point(Some(cg), 9.0, 13.0);
            CGContext::add_line_to_point(Some(cg), 11.2, 10.8);
            CGContext::stroke_path(Some(cg));
        }
        CapoIcon::Record => {
            // Outer ring matching Ellipse diameter + centered solid record dot
            CGContext::stroke_ellipse_in_rect(
                Some(cg),
                CGRect::new(CGPoint::new(2.75, 2.75), CGSize::new(12.5, 12.5)),
            );
            fill_circle(cg, 9.0, 9.0, 3.4);
        }
        CapoIcon::Pin => {
            // Crisp 45-degree thumbtack matching Snipaste / Apple HIG visual weight
            CGContext::save_g_state(Some(cg));
            CGContext::translate_ctm(Some(cg), 9.0, 9.0);
            CGContext::rotate_ctm(Some(cg), std::f64::consts::FRAC_PI_4);
            CGContext::begin_path(Some(cg));
            // Top cap
            CGContext::move_to_point(Some(cg), -3.2, -5.8);
            CGContext::add_line_to_point(Some(cg), 3.2, -5.8);
            // Tapered body down to flange
            CGContext::move_to_point(Some(cg), -2.2, -5.8);
            CGContext::add_line_to_point(Some(cg), -3.2, -0.4);
            CGContext::move_to_point(Some(cg), 2.2, -5.8);
            CGContext::add_line_to_point(Some(cg), 3.2, -0.4);
            // Flange bar
            CGContext::move_to_point(Some(cg), -4.8, 0.2);
            CGContext::add_line_to_point(Some(cg), 4.8, 0.2);
            // Needle
            CGContext::move_to_point(Some(cg), 0.0, 0.4);
            CGContext::add_line_to_point(Some(cg), 0.0, 6.4);
            CGContext::stroke_path(Some(cg));
            CGContext::restore_g_state(Some(cg));
        }
        CapoIcon::Save => {
            // Clean macOS tray + downward arrow inside 13x13 optical box
            CGContext::begin_path(Some(cg));
            // Arrow shaft & head
            CGContext::move_to_point(Some(cg), 9.0, 2.6);
            CGContext::add_line_to_point(Some(cg), 9.0, 11.2);
            CGContext::move_to_point(Some(cg), 5.8, 8.2);
            CGContext::add_line_to_point(Some(cg), 9.0, 11.4);
            CGContext::add_line_to_point(Some(cg), 12.2, 8.2);
            // Bottom tray
            CGContext::move_to_point(Some(cg), 3.0, 11.2);
            CGContext::add_line_to_point(Some(cg), 3.0, 13.8);
            CGContext::add_arc_to_point(Some(cg), 3.0, 15.2, 4.4, 15.2, 1.4);
            CGContext::add_line_to_point(Some(cg), 13.6, 15.2);
            CGContext::add_arc_to_point(Some(cg), 15.0, 15.2, 15.0, 13.8, 1.4);
            CGContext::add_line_to_point(Some(cg), 15.0, 11.2);
            CGContext::stroke_path(Some(cg));
        }
        CapoIcon::Cancel => {
            CGContext::set_line_width(Some(cg), 1.85);
            CGContext::begin_path(Some(cg));
            CGContext::move_to_point(Some(cg), 4.4, 4.4);
            CGContext::add_line_to_point(Some(cg), 13.6, 13.6);
            CGContext::move_to_point(Some(cg), 13.6, 4.4);
            CGContext::add_line_to_point(Some(cg), 4.4, 13.6);
            CGContext::stroke_path(Some(cg));
        }
        CapoIcon::Done => {
            CGContext::set_line_width(Some(cg), 2.1);
            CGContext::begin_path(Some(cg));
            CGContext::move_to_point(Some(cg), 3.6, 9.4);
            CGContext::add_line_to_point(Some(cg), 7.4, 13.2);
            CGContext::add_line_to_point(Some(cg), 14.6, 5.2);
            CGContext::stroke_path(Some(cg));
        }
        CapoIcon::Pause => {
            fill_rounded_rect(cg, 4.4, 3.6, 3.2, 10.8, 1.1);
            fill_rounded_rect(cg, 10.4, 3.6, 3.2, 10.8, 1.1);
        }
        CapoIcon::Play => {
            CGContext::begin_path(Some(cg));
            CGContext::move_to_point(Some(cg), 5.2, 3.8);
            CGContext::add_line_to_point(Some(cg), 14.4, 9.0);
            CGContext::add_line_to_point(Some(cg), 5.2, 14.2);
            CGContext::close_path(Some(cg));
            CGContext::fill_path(Some(cg));
        }
        CapoIcon::Stop => {
            fill_rounded_rect(cg, 4.2, 4.2, 9.6, 9.6, 2.0);
        }
        CapoIcon::DotSmall => {
            fill_circle(cg, 9.0, 9.0, 2.4);
        }
        CapoIcon::DotMedium => {
            fill_circle(cg, 9.0, 9.0, 4.0);
        }
        CapoIcon::DotLarge => {
            fill_circle(cg, 9.0, 9.0, 5.8);
        }
        CapoIcon::Pen => {
            // Crisp diagonal drafting pen inside the 13x13 optical core
            CGContext::begin_path(Some(cg));
            CGContext::move_to_point(Some(cg), 3.4, 14.6);
            CGContext::add_line_to_point(Some(cg), 4.4, 10.6);
            CGContext::add_line_to_point(Some(cg), 11.8, 3.2);
            CGContext::add_line_to_point(Some(cg), 14.8, 6.2);
            CGContext::add_line_to_point(Some(cg), 7.4, 13.6);
            CGContext::close_path(Some(cg));
            CGContext::move_to_point(Some(cg), 10.0, 5.0);
            CGContext::add_line_to_point(Some(cg), 13.0, 8.0);
            CGContext::stroke_path(Some(cg));
        }
        CapoIcon::Brush => {
            // Smooth S-curve brush stroke for freehand mosaic/blur mode
            CGContext::set_line_width(Some(cg), 2.2);
            CGContext::begin_path(Some(cg));
            CGContext::move_to_point(Some(cg), 3.6, 13.4);
            CGContext::add_curve_to_point(Some(cg), 6.2, 4.6, 11.8, 13.4, 14.4, 4.6);
            CGContext::stroke_path(Some(cg));
        }
        CapoIcon::Ocr => {
            // Viewfinder brackets + 3 crisp text lines (Apple Live Text optical aesthetic)
            CGContext::set_line_width(Some(cg), 1.55);
            CGContext::begin_path(Some(cg));
            // Top-left corner
            CGContext::move_to_point(Some(cg), 2.8, 6.0);
            CGContext::add_line_to_point(Some(cg), 2.8, 4.0);
            CGContext::add_arc_to_point(Some(cg), 2.8, 2.8, 4.0, 2.8, 1.2);
            CGContext::add_line_to_point(Some(cg), 6.0, 2.8);
            // Top-right corner
            CGContext::move_to_point(Some(cg), 12.0, 2.8);
            CGContext::add_line_to_point(Some(cg), 14.0, 2.8);
            CGContext::add_arc_to_point(Some(cg), 15.2, 2.8, 15.2, 4.0, 1.2);
            CGContext::add_line_to_point(Some(cg), 15.2, 6.0);
            // Bottom-left corner
            CGContext::move_to_point(Some(cg), 2.8, 12.0);
            CGContext::add_line_to_point(Some(cg), 2.8, 14.0);
            CGContext::add_arc_to_point(Some(cg), 2.8, 15.2, 4.0, 15.2, 1.2);
            CGContext::add_line_to_point(Some(cg), 6.0, 15.2);
            // Bottom-right corner
            CGContext::move_to_point(Some(cg), 12.0, 15.2);
            CGContext::add_line_to_point(Some(cg), 14.0, 15.2);
            CGContext::add_arc_to_point(Some(cg), 15.2, 15.2, 15.2, 14.0, 1.2);
            CGContext::add_line_to_point(Some(cg), 15.2, 12.0);
            // 3 centered text lines
            CGContext::move_to_point(Some(cg), 5.6, 6.4);
            CGContext::add_line_to_point(Some(cg), 12.4, 6.4);
            CGContext::move_to_point(Some(cg), 5.6, 9.0);
            CGContext::add_line_to_point(Some(cg), 12.4, 9.0);
            CGContext::move_to_point(Some(cg), 5.6, 11.6);
            CGContext::add_line_to_point(Some(cg), 10.2, 11.6);
            CGContext::stroke_path(Some(cg));
        }
        CapoIcon::Spotlight => {
            // Soft outer dimmed frame + bright crisp centered focus cutout (classic spotlight icon)
            let soft = CGColor::new_srgb(1.0, 1.0, 1.0, 0.42);
            CGContext::set_stroke_color_with_color(Some(cg), Some(&soft));
            CGContext::set_line_width(Some(cg), 1.4);
            stroke_rounded_rect(cg, 2.3, 2.8, 13.4, 12.4, 2.4);

            let solid = CGColor::new_srgb(1.0, 1.0, 1.0, 1.0);
            CGContext::set_fill_color_with_color(Some(cg), Some(&solid));
            CGContext::set_stroke_color_with_color(Some(cg), Some(&solid));
            CGContext::set_line_width(Some(cg), 1.65);
            // Bright centered focus circle + 4 subtle focus ticks
            fill_circle(cg, 9.0, 9.0, 3.0);
            CGContext::begin_path(Some(cg));
            CGContext::move_to_point(Some(cg), 9.0, 4.3);
            CGContext::add_line_to_point(Some(cg), 9.0, 5.1);
            CGContext::move_to_point(Some(cg), 9.0, 12.9);
            CGContext::add_line_to_point(Some(cg), 9.0, 13.7);
            CGContext::move_to_point(Some(cg), 4.3, 9.0);
            CGContext::add_line_to_point(Some(cg), 5.1, 9.0);
            CGContext::move_to_point(Some(cg), 12.9, 9.0);
            CGContext::add_line_to_point(Some(cg), 13.7, 9.0);
            CGContext::stroke_path(Some(cg));
        }
    }
}

// ---------------------------------------------------------------------------
// Instant `level = 1005` Floating Tooltip Bubble (always visible above level=1000 overlays!)
// ---------------------------------------------------------------------------

struct TooltipState {
    panel: Retained<NSPanel>,
    label: Retained<NSTextField>,
}

thread_local! {
    static TOOLTIP_BUBBLE: RefCell<Option<TooltipState>> = const { RefCell::new(None) };
}

/// Immediately shows a crisp dark macOS tooltip pill above (or below) `anchor_view`.
/// Sits at `level = 1005` so it is ALWAYS visible above fullscreen capture overlays (`level = 1000`)
/// and floating HUDs (`level = 1001`).
pub fn show_tooltip_for_view(anchor_view: &NSView, text: &str, mtm: MainThreadMarker) {
    if text.is_empty() {
        hide_tooltip();
        return;
    }
    let Some(win) = anchor_view.window() else {
        return;
    };
    let in_win = anchor_view.convertRect_toView(anchor_view.bounds(), None);
    let anchor_screen = win.convertRectToScreen(in_win);

    // Measure text accurately
    let font = NSFont::systemFontOfSize(11.5);
    let k_font = unsafe { objc2_app_kit::NSFontAttributeName };
    let keys = [k_font];
    let vals: [&objc2::runtime::AnyObject; 1] = [font.as_ref()];
    let attrs: Retained<NSDictionary<NSString, objc2::runtime::AnyObject>> =
        NSDictionary::from_slices(&keys, &vals);
    let ns_text = NSString::from_str(text);
    let measured = unsafe { ns_text.sizeWithAttributes(Some(&attrs)) };
    let tip_w = (measured.width.ceil() + 18.0).clamp(44.0, 280.0);
    let tip_h = 24.0;

    let screen_frame = win
        .screen()
        .or_else(|| NSScreen::mainScreen(mtm))
        .map(|s| s.frame())
        .unwrap_or_else(|| CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(1440.0, 900.0)));

    let tip_w = tip_w.min(screen_frame.size.width);
    let extra = (screen_frame.size.width - tip_w).max(0.0);
    let inset = (extra * 0.5).min(8.0);
    let x = screen_frame.origin.x
        + (anchor_screen.origin.x - screen_frame.origin.x
            + (anchor_screen.size.width - tip_w) * 0.5)
            .clamp(inset, extra - inset);

    // Prefer placing above the icon; flip below if near top edge of display
    let above_y = anchor_screen.origin.y + anchor_screen.size.height + 7.0;
    let below_y = anchor_screen.origin.y - tip_h - 7.0;
    let y = if above_y + tip_h + 6.0 <= screen_frame.origin.y + screen_frame.size.height {
        above_y
    } else {
        below_y.max(screen_frame.origin.y + 6.0)
    };

    let frame = CGRect::new(CGPoint::new(x, y), CGSize::new(tip_w, tip_h));

    TOOLTIP_BUBBLE.with(|slot| {
        let mut guard = slot.borrow_mut();
        if guard.is_none() {
            let panel: Retained<NSPanel> = unsafe {
                msg_send![
                    mtm.alloc::<NSPanel>(),
                    initWithContentRect: frame,
                    styleMask: NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
                    backing: NSBackingStoreType::Buffered,
                    defer: false
                ]
            };
            panel.setOpaque(false);
            panel.setBackgroundColor(Some(&NSColor::clearColor()));
            panel.setHasShadow(true);
            panel.setIgnoresMouseEvents(true);
            panel.setLevel(1005);
            panel.setCollectionBehavior(
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::FullScreenAuxiliary
                    | NSWindowCollectionBehavior::IgnoresCycle,
            );

            let root = NSView::initWithFrame(
                mtm.alloc::<NSView>(),
                CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(tip_w, tip_h)),
            );
            root.setWantsLayer(true);
            if let Some(l) = root.layer() {
                l.setCornerRadius(7.0);
                l.setMasksToBounds(true);
                let bg = CGColor::new_srgb(0.10, 0.11, 0.14, 0.94);
                l.setBackgroundColor(Some(&bg));
                l.setBorderWidth(0.75);
                let border = CGColor::new_srgb(1.0, 1.0, 1.0, 0.18);
                l.setBorderColor(Some(&border));
            }

            let label = NSTextField::labelWithString(&ns_text, mtm);
            label.setFrame(CGRect::new(CGPoint::new(0.0, 3.0), CGSize::new(tip_w, 18.0)));
            label.setFont(Some(&font));
            label.setTextColor(Some(&NSColor::colorWithWhite_alpha(0.96, 1.0)));
            label.setAlignment(NSTextAlignment::Center);
            root.addSubview(&label);

            panel.setContentView(Some(&root));
            *guard = Some(TooltipState { panel, label });
        }

        if let Some(ref st) = *guard {
            let dark = is_dark_effective(mtm);
            st.panel.setFrame_display(frame, false);
            if let Some(cv) = st.panel.contentView() {
                cv.setFrame(CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(tip_w, tip_h)));
                if let Some(l) = cv.layer() {
                    let (bg, border) = if dark {
                        (
                            CGColor::new_srgb(0.10, 0.11, 0.14, 0.94),
                            CGColor::new_srgb(1.0, 1.0, 1.0, 0.18),
                        )
                    } else {
                        (
                            CGColor::new_srgb(0.99, 0.99, 1.0, 0.96),
                            CGColor::new_srgb(0.0, 0.0, 0.0, 0.12),
                        )
                    };
                    l.setBackgroundColor(Some(&bg));
                    l.setBorderColor(Some(&border));
                }
            }
            st.label
                .setFrame(CGRect::new(CGPoint::new(0.0, 3.0), CGSize::new(tip_w, 18.0)));
            let tip_col = if dark {
                NSColor::colorWithWhite_alpha(0.96, 1.0)
            } else {
                NSColor::colorWithSRGBRed_green_blue_alpha(0.11, 0.12, 0.15, 0.96)
            };
            st.label.setTextColor(Some(&tip_col));
            st.label.setStringValue(&ns_text);
            st.panel.orderFrontRegardless();
        }
    });
}

/// Immediately hides the floating tooltip bubble.
pub(super) fn release_idle_images() {
    ICON_CACHE.with(|icons| icons.borrow_mut().fill(None));
    TOOLTIP_BUBBLE.with(|slot| {
        if slot
            .borrow()
            .as_ref()
            .is_some_and(|tip| !tip.panel.isVisible())
        {
            slot.take();
        }
    });
}

pub fn hide_tooltip() {
    TOOLTIP_BUBBLE.with(|slot| {
        if let Some(ref st) = *slot.borrow() {
            st.panel.orderOut(None);
        }
    });
}

// ---------------------------------------------------------------------------
// Reusable Uniform Hover-Tooltip Icon Button (`CapoIconButton`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconButtonStyle {
    Normal,
    PrimaryAccent,
    DestructiveTint,
    DestructiveFilled,
}

pub struct IconButtonIvars {
    style: IconButtonStyle,
    tooltip_text: RefCell<String>,
    selected: Cell<bool>,
    hovered: Cell<bool>,
    has_tracking: Cell<bool>,
    mtm: MainThreadMarker,
}

define_class!(
    /// Uniform native hover-responsive icon button with instant `level = 1005` tooltip support.
    #[unsafe(super(NSButton))]
    #[thread_kind = MainThreadOnly]
    #[ivars = IconButtonIvars]
    pub struct CapoIconButton;

    unsafe impl NSObjectProtocol for CapoIconButton {}

    impl CapoIconButton {
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(updateTrackingAreas))]
        fn update_tracking_areas(&self) {
            let _: () = unsafe { msg_send![super(self), updateTrackingAreas] };
            if !self.ivars().has_tracking.get() {
                let opts = NSTrackingAreaOptions::MouseEnteredAndExited
                    | NSTrackingAreaOptions::ActiveAlways
                    | NSTrackingAreaOptions::InVisibleRect;
                let area = unsafe {
                    NSTrackingArea::initWithRect_options_owner_userInfo(
                        NSTrackingArea::alloc(),
                        self.bounds(),
                        opts,
                        Some(self),
                        None,
                    )
                };
                self.addTrackingArea(&area);
                self.ivars().has_tracking.set(true);
            }
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: &NSEvent) {
            self.ivars().hovered.set(true);
            self.update_appearance();
            let tip = self.ivars().tooltip_text.borrow().clone();
            show_tooltip_for_view(self, &tip, self.ivars().mtm);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.ivars().hovered.set(false);
            self.update_appearance();
            hide_tooltip();
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn appearance_changed(&self) {
            self.update_appearance();
        }
    }
);

impl CapoIconButton {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        icon: CapoIcon,
        tooltip: &str,
        frame: CGRect,
        tag: isize,
        style: IconButtonStyle,
        target: &objc2::runtime::AnyObject,
        action: objc2::runtime::Sel,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        Self::new_with_image(
            render_icon(icon),
            tooltip,
            frame,
            tag,
            style,
            target,
            action,
            mtm,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new_sf_symbol(
        symbol: &str,
        tooltip: &str,
        frame: CGRect,
        tag: isize,
        style: IconButtonStyle,
        target: &objc2::runtime::AnyObject,
        action: objc2::runtime::Sel,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let img = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str(symbol),
            None,
        );
        if let Some(ref sym) = img {
            sym.setTemplate(true);
        }
        Self::new_with_image(img, tooltip, frame, tag, style, target, action, mtm)
    }

    #[allow(clippy::too_many_arguments)]
    fn new_with_image(
        image: Option<Retained<NSImage>>,
        tooltip: &str,
        frame: CGRect,
        tag: isize,
        style: IconButtonStyle,
        target: &objc2::runtime::AnyObject,
        action: objc2::runtime::Sel,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(IconButtonIvars {
            style,
            tooltip_text: RefCell::new(tooltip.to_string()),
            selected: Cell::new(false),
            hovered: Cell::new(false),
            has_tracking: Cell::new(false),
            mtm,
        });
        let btn: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        btn.setBordered(false);
        btn.setBezelStyle(NSBezelStyle::FlexiblePush);
        btn.setTag(tag);
        btn.setTitle(&NSString::from_str(""));
        unsafe {
            btn.setTarget(Some(target));
            btn.setAction(Some(action));
        }

        if let Some(img) = image {
            btn.setImage(Some(&img));
            btn.setImagePosition(NSCellImagePosition::ImageOnly);
        }

        btn.setWantsLayer(true);
        if let Some(layer) = btn.layer() {
            layer.setCornerRadius(8.0);
        }
        btn.update_appearance();
        btn
    }

    pub fn set_icon_and_tooltip(&self, icon: CapoIcon, tooltip: &str) {
        if let Some(img) = render_icon(icon) {
            self.setImage(Some(&img));
        }
        *self.ivars().tooltip_text.borrow_mut() = tooltip.to_string();
        if self.ivars().hovered.get() {
            show_tooltip_for_view(self, tooltip, self.ivars().mtm);
        }
    }

    pub fn set_selected(&self, selected: bool) {
        self.ivars().selected.set(selected);
        self.update_appearance();
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.setEnabled(enabled);
        if !enabled {
            self.ivars().hovered.set(false);
        }
        self.setAlphaValue(if enabled { 1.0 } else { 0.34 });
        self.update_appearance();
    }

    fn update_appearance(&self) {
        let selected = self.ivars().selected.get();
        let hovered = self.ivars().hovered.get();
        let style = self.ivars().style;
        let dark = is_dark_view(self);

        let tint = match style {
            IconButtonStyle::PrimaryAccent | IconButtonStyle::DestructiveFilled => {
                NSColor::whiteColor()
            }
            IconButtonStyle::DestructiveTint => {
                if dark {
                    NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.36, 0.33, 0.98)
                } else {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.90, 0.18, 0.16, 0.98)
                }
            }
            IconButtonStyle::Normal => {
                if selected {
                    NSColor::whiteColor()
                } else if dark {
                    if hovered {
                        NSColor::whiteColor()
                    } else {
                        NSColor::colorWithWhite_alpha(0.92, 0.94)
                    }
                } else if hovered {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.05, 0.06, 0.08, 1.0)
                } else {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.14, 0.15, 0.19, 0.90)
                }
            }
        };
        self.setContentTintColor(Some(&tint));

        if let Some(layer) = self.layer() {
            let bg = match style {
                IconButtonStyle::PrimaryAccent => {
                    if hovered {
                        CGColor::new_srgb(0.14, 0.58, 1.0, 0.98)
                    } else {
                        CGColor::new_srgb(0.06, 0.52, 1.0, 0.92)
                    }
                }
                IconButtonStyle::DestructiveFilled => {
                    if hovered {
                        CGColor::new_srgb(1.0, 0.30, 0.28, 0.98)
                    } else {
                        CGColor::new_srgb(0.92, 0.23, 0.22, 0.92)
                    }
                }
                IconButtonStyle::DestructiveTint => {
                    if hovered {
                        CGColor::new_srgb(1.0, 0.26, 0.22, if dark { 0.20 } else { 0.12 })
                    } else {
                        CGColor::new_srgb(0.0, 0.0, 0.0, 0.0)
                    }
                }
                IconButtonStyle::Normal => {
                    if selected {
                        CGColor::new_srgb(0.06, 0.52, 1.0, 0.90)
                    } else if hovered {
                        if dark {
                            CGColor::new_srgb(1.0, 1.0, 1.0, 0.14)
                        } else {
                            CGColor::new_srgb(0.0, 0.0, 0.0, 0.08)
                        }
                    } else {
                        CGColor::new_srgb(0.0, 0.0, 0.0, 0.0)
                    }
                }
            };
            layer.setBackgroundColor(Some(&bg));
        }
    }
}

/// Color swatch button with custom anti-aliased `drawRect:` rendering (immune to AppKit
/// `NSButton` layer resets), crisp selection halo, and instant `level = 1005` hover tooltip.
pub struct ColorSwatchIvars {
    color: crate::core::annotation::RgbaColor,
    tooltip_text: String,
    selected: Cell<bool>,
    hovered: Cell<bool>,
    has_tracking: Cell<bool>,
    mtm: MainThreadMarker,
}

define_class!(
    #[unsafe(super(NSButton))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ColorSwatchIvars]
    pub struct CapoColorSwatchButton;

    unsafe impl NSObjectProtocol for CapoColorSwatchButton {}

    impl CapoColorSwatchButton {
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(updateTrackingAreas))]
        fn update_tracking_areas(&self) {
            let _: () = unsafe { msg_send![super(self), updateTrackingAreas] };
            if !self.ivars().has_tracking.get() {
                let opts = NSTrackingAreaOptions::MouseEnteredAndExited
                    | NSTrackingAreaOptions::ActiveAlways
                    | NSTrackingAreaOptions::InVisibleRect;
                let area = unsafe {
                    NSTrackingArea::initWithRect_options_owner_userInfo(
                        NSTrackingArea::alloc(),
                        self.bounds(),
                        opts,
                        Some(self),
                        None,
                    )
                };
                self.addTrackingArea(&area);
                self.ivars().has_tracking.set(true);
            }
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: &NSEvent) {
            self.ivars().hovered.set(true);
            NSView::setNeedsDisplay(self, true);
            show_tooltip_for_view(self, &self.ivars().tooltip_text, self.ivars().mtm);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.ivars().hovered.set(false);
            NSView::setNeedsDisplay(self, true);
            hide_tooltip();
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: CGRect) {
            let Some(ns_ctx) = NSGraphicsContext::currentContext() else {
                return;
            };
            let cg = ns_ctx.CGContext();
            let b = self.bounds();
            let cx = b.origin.x + b.size.width * 0.5;
            let cy = b.origin.y + b.size.height * 0.5;
            let selected = self.ivars().selected.get();
            let hovered = self.ivars().hovered.get();
            let col = self.ivars().color;
            let dark = is_dark_view(self);

            CGContext::save_g_state(Some(&cg));
            // Selection / hover outer ring
            if selected {
                let ring_r = 9.8;
                let ring_rect = CGRect::new(
                    CGPoint::new(cx - ring_r, cy - ring_r),
                    CGSize::new(ring_r * 2.0, ring_r * 2.0),
                );
                let ring_col = if dark {
                    CGColor::new_srgb(1.0, 1.0, 1.0, 0.96)
                } else {
                    CGColor::new_srgb(0.06, 0.52, 1.0, 0.96)
                };
                CGContext::set_stroke_color_with_color(Some(&cg), Some(&ring_col));
                CGContext::set_line_width(Some(&cg), 2.0);
                CGContext::stroke_ellipse_in_rect(Some(&cg), ring_rect);
            } else if hovered {
                let ring_r = 9.5;
                let ring_rect = CGRect::new(
                    CGPoint::new(cx - ring_r, cy - ring_r),
                    CGSize::new(ring_r * 2.0, ring_r * 2.0),
                );
                let ring_col = if dark {
                    CGColor::new_srgb(1.0, 1.0, 1.0, 0.45)
                } else {
                    CGColor::new_srgb(0.0, 0.0, 0.0, 0.28)
                };
                CGContext::set_stroke_color_with_color(Some(&cg), Some(&ring_col));
                CGContext::set_line_width(Some(&cg), 1.4);
                CGContext::stroke_ellipse_in_rect(Some(&cg), ring_rect);
            }

            // Inner filled color circle
            let dot_r = if selected { 6.8 } else { 7.5 };
            let dot_rect = CGRect::new(
                CGPoint::new(cx - dot_r, cy - dot_r),
                CGSize::new(dot_r * 2.0, dot_r * 2.0),
            );
            let fill = CGColor::new_srgb(col.r, col.g, col.b, 1.0);
            CGContext::set_fill_color_with_color(Some(&cg), Some(&fill));
            CGContext::fill_ellipse_in_rect(Some(&cg), dot_rect);

            // Subtle contrast border so white/black swatches stand out on light/dark glass
            let rim = if dark {
                CGColor::new_srgb(1.0, 1.0, 1.0, 0.35)
            } else {
                CGColor::new_srgb(0.0, 0.0, 0.0, 0.22)
            };
            CGContext::set_stroke_color_with_color(Some(&cg), Some(&rim));
            CGContext::set_line_width(Some(&cg), 0.9);
            CGContext::stroke_ellipse_in_rect(Some(&cg), dot_rect);
            CGContext::restore_g_state(Some(&cg));
        }
    }
);

impl CapoColorSwatchButton {
    pub fn new(
        color: crate::core::annotation::RgbaColor,
        tooltip: &str,
        frame: CGRect,
        tag: isize,
        target: &objc2::runtime::AnyObject,
        action: objc2::runtime::Sel,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(ColorSwatchIvars {
            color,
            tooltip_text: tooltip.to_string(),
            selected: Cell::new(false),
            hovered: Cell::new(false),
            has_tracking: Cell::new(false),
            mtm,
        });
        let btn: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        btn.setTitle(&NSString::from_str(""));
        btn.setBordered(false);
        btn.setTag(tag);
        unsafe {
            btn.setTarget(Some(target));
            btn.setAction(Some(action));
        }
        btn
    }

    pub fn set_selected(&self, selected: bool) {
        self.ivars().selected.set(selected);
        NSView::setNeedsDisplay(self, true);
    }
}
