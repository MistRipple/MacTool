//! Image encoding (Display P3 PNG / JPEG / GIF via native ImageIO), CGImage <-> RgbaBuffer conversion,
//! offscreen annotation + redaction compositing, clipboard image/text/color helpers,
//! and plain-text-to-CGImage card rendering for pinning clipboard text.

use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use crate::platform::output::{CommitMode, StagedOutput};

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{AnyThread, msg_send};
use objc2_app_kit::{
    NSBitmapImageRep, NSColor, NSFont, NSFontWeight, NSGraphicsContext, NSImage, NSPasteboard,
    NSPasteboardTypePNG, NSPasteboardTypeString, NSPasteboardTypeTIFF, NSPasteboardWriting,
    NSStringDrawing, NSStringNSExtendedStringDrawing,
};
use objc2_core_foundation::{
    CFBoolean, CFData, CFDictionary, CFMutableData, CFNumber, CFRetained, CFString, CGPoint,
    CGRect, CGSize,
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGBitmapInfo, CGColor, CGColorSpace,
    CGContext, CGDataProvider, CGImage, CGImageAlphaInfo, CGImageByteOrderInfo,
    CGInterpolationQuality, CGLineCap, CGLineJoin, kCGColorSpaceDisplayP3, kCGColorSpaceSRGB,
};
use objc2_foundation::{NSArray, NSData, NSDictionary, NSNumber, NSString};
use objc2_image_io::{
    CGImageDestination, CGImageSource, kCGImageDestinationLossyCompressionQuality,
    kCGImagePropertyGIFDelayTime, kCGImagePropertyGIFDictionary, kCGImagePropertyGIFLoopCount,
    kCGImagePropertyGIFUnclampedDelayTime,
};

use crate::core::annotation::{
    AnnotationItem, AnnotationKind, RedactStyle, RgbaColor, SpotlightShape, tapered_arrow_polygon,
};
use crate::core::geometry::Rect;
use crate::core::pixel_ops::{
    ColorFormat, Rgb8, RgbaBuffer, apply_gaussian_blur_rect, apply_mosaic_rect, apply_redact_brush,
};
use crate::core::settings::ExportImageFormat;

pub fn display_p3_colorspace() -> CFRetained<CGColorSpace> {
    CGColorSpace::with_name(Some(unsafe { kCGColorSpaceDisplayP3 }))
        .or_else(CGColorSpace::new_device_rgb)
        .expect("system RGB color space")
}

/// Ultra-fast zero-full-copy pixel patch sampler for the 15x15 Color Loupe:
/// crops ONLY the `grid x grid` sub-image (900 bytes instead of decoding a 59 MB 5K display!),
/// saving >99.99% memory and eliminating first-hover stutter.
pub fn sample_cgimage_loupe_patch(
    image: &CGImage,
    cx: i32,
    cy: i32,
    grid_size: usize,
) -> Option<(Rgb8, Vec<u8>)> {
    let cs = loupe_color_space(ColorFormat::Hex)?;
    sample_loupe_in_space(image, cx, cy, grid_size, &cs)
}

pub(crate) fn loupe_color_space(format: ColorFormat) -> Option<CFRetained<CGColorSpace>> {
    let name = if format == ColorFormat::DisplayP3 {
        unsafe { kCGColorSpaceDisplayP3 }
    } else {
        unsafe { kCGColorSpaceSRGB }
    };
    CGColorSpace::with_name(Some(name))
}

pub(crate) fn sample_loupe_in_space(
    image: &CGImage, cx: i32, cy: i32, grid_size: usize, color_space: &CGColorSpace,
) -> Option<(Rgb8, Vec<u8>)> {
    let img_w = CGImage::width(Some(image)) as i32;
    let img_h = CGImage::height(Some(image)) as i32;
    if !(0..img_w).contains(&cx) || !(0..img_h).contains(&cy) || grid_size == 0 {
        return None;
    }

    let half = (grid_size / 2) as i32;
    let x0 = cx - half;
    let y0 = cy - half;
    let x1 = x0 + grid_size as i32;
    let y1 = y0 + grid_size as i32;

    let clip_x0 = x0.clamp(0, img_w);
    let clip_y0 = y0.clamp(0, img_h);
    let clip_x1 = x1.clamp(0, img_w);
    let clip_y1 = y1.clamp(0, img_h);
    let cw = (clip_x1 - clip_x0) as usize;
    let ch = (clip_y1 - clip_y0) as usize;

    let mut out = vec![0u8; grid_size * grid_size * 4];
    for px in out.chunks_exact_mut(4) {
        px[0] = 28;
        px[1] = 28;
        px[2] = 32;
        px[3] = 255;
    }

    let crop_rect = CGRect::new(
        CGPoint::new(clip_x0 as f64, clip_y0 as f64),
        CGSize::new(cw as f64, ch as f64),
    );
    let sub = CGImage::with_image_in_rect(Some(image), crop_rect)?;
    let mut sub_rgba = vec![0u8; cw * ch * 4];
    let bitmap_info = CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0;
    let ctx = unsafe {
        CGBitmapContextCreate(sub_rgba.as_mut_ptr().cast(), cw, ch, 8, cw * 4, Some(color_space), bitmap_info)
    }?;
    CGContext::draw_image(
        Some(&ctx),
        CGRect::new(CGPoint::ZERO, CGSize::new(cw as f64, ch as f64)),
        Some(&sub),
    );
    drop(ctx);
    let dst_ox = (clip_x0 - x0) as usize;
    let dst_oy = (clip_y0 - y0) as usize;
    for row in 0..ch {
        let src = row * cw * 4;
        let dst = ((dst_oy + row) * grid_size + dst_ox) * 4;
        out[dst..dst + cw * 4].copy_from_slice(&sub_rgba[src..src + cw * 4]);
    }

    let i = (half as usize * grid_size + half as usize) * 4;
    let alpha = u32::from(out[i + 3]);
    if alpha == 0 { return None; }
    let channel = |c: u8| ((u32::from(c) * 255 + alpha / 2) / alpha).min(255) as u8;
    let rgb = Rgb8::new(channel(out[i]), channel(out[i + 1]), channel(out[i + 2]));
    Some((rgb, out))
}

/// Samples a single pixel from `CGImage` without decoding the whole image.
pub fn sample_cgimage_pixel(image: &CGImage, x: i32, y: i32) -> Option<Rgb8> {
    sample_cgimage_loupe_patch(image, x, y, 1).map(|(rgb, _)| rgb)
}

/// Creates an 8-bit RGBA `CGBitmapContext` backed by `data`, safely falling back from
/// extended/HDR/non-output monitor color spaces (e.g. `ExtendedDisplayP3`, `ExtendedSRGB`)
/// to `Display P3` and finally device RGB so compositing & redaction NEVER silently fail.
fn create_rgba_bitmap_context(
    data: &mut [u8],
    w: usize,
    h: usize,
    preferred_cs: Option<CFRetained<CGColorSpace>>,
) -> Option<(CFRetained<CGContext>, CFRetained<CGColorSpace>)> {
    let bitmap_info =
        CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0;
    if let Some(cs) = preferred_cs
        && let Some(ctx) = unsafe {
            CGBitmapContextCreate(
                data.as_mut_ptr().cast::<c_void>(),
                w,
                h,
                8,
                w * 4,
                Some(&cs),
                bitmap_info,
            )
        }
    {
        return Some((ctx, cs));
    }
    let p3 = display_p3_colorspace();
    if let Some(ctx) = unsafe {
        CGBitmapContextCreate(
            data.as_mut_ptr().cast::<c_void>(),
            w,
            h,
            8,
            w * 4,
            Some(&p3),
            bitmap_info,
        )
    } {
        return Some((ctx, p3));
    }
    let dev = CGColorSpace::new_device_rgb()?;
    let ctx = unsafe {
        CGBitmapContextCreate(
            data.as_mut_ptr().cast::<c_void>(),
            w,
            h,
            8,
            w * 4,
            Some(&dev),
            bitmap_info,
        )
    }?;
    Some((ctx, dev))
}

/// Converts a `CGImage` into a tightly packed RGBA8 `RgbaBuffer` (top-to-bottom), preserving
/// compatible source color spaces and safely falling back to Display P3 for Extended/HDR spaces.
pub fn cgimage_to_rgba(image: &CGImage) -> Option<RgbaBuffer> {
    let w = CGImage::width(Some(image));
    let h = CGImage::height(Some(image));
    if w == 0 || h == 0 {
        return None;
    }
    let mut data = vec![0u8; w * h * 4];
    let (ctx, _) = create_rgba_bitmap_context(&mut data, w, h, CGImage::color_space(Some(image)))?;
    CGContext::draw_image(
        Some(&ctx),
        CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w as f64, h as f64)),
        Some(image),
    );
    drop(ctx);
    RgbaBuffer::from_rgba(w as u32, h as u32, data)
}

/// Converts a tightly packed RGBA8 `RgbaBuffer` (top-to-bottom) into a `CGImage` with optional source color space.
pub fn rgba_to_cgimage(buf: &RgbaBuffer, color_space: Option<&CGColorSpace>) -> Option<CFRetained<CGImage>> {
    if buf.width == 0 || buf.height == 0 {
        return None;
    }
    let cs_owned;
    let cs = match color_space {
        Some(c) => c,
        None => {
            cs_owned = display_p3_colorspace();
            &*cs_owned
        }
    };
    let cf_data = CFData::from_bytes(&buf.data);
    let provider = CGDataProvider::with_cf_data(Some(&cf_data))?;
    let bitmap_info = CGBitmapInfo(
        CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0,
    );
    unsafe {
        CGImage::new(
            buf.width as usize,
            buf.height as usize,
            8,
            32,
            buf.width as usize * 4,
            Some(cs),
            bitmap_info,
            Some(&provider),
            std::ptr::null(),
            true,
            objc2_core_graphics::CGColorRenderingIntent::RenderingIntentDefault,
        )
    }
}

fn rectangular_redaction_pixels(bounds: Rect, crop: Rect, scale: f64) -> Rect {
    Rect::new(
        ((crop.x + bounds.x) * scale).round(),
        ((crop.y + bounds.y) * scale).round(),
        (bounds.width * scale).round().max(1.0),
        (bounds.height * scale).round().max(1.0),
    )
}

/// Crops `source` (pixel dimensions) by `local_rect` (flipped display-local logical points, `backing_scale`)
/// and composites all vector annotations & redactions cleanly onto a new Display-P3-preserving `CGImage`.
pub fn render_annotated_crop(
    source: &CGImage,
    local_rect: Rect,
    backing_scale: f64,
    annotations: &[AnnotationItem],
) -> Option<CFRetained<CGImage>> {
    let scale = backing_scale.max(1.0);
    let src_w = CGImage::width(Some(source)) as f64;
    let src_h = CGImage::height(Some(source)) as f64;
    if src_w < 1.0 || src_h < 1.0 {
        return None;
    }

    let px_x = (local_rect.x * scale).round().clamp(0.0, src_w - 1.0);
    let px_y = (local_rect.y * scale).round().clamp(0.0, src_h - 1.0);
    let px_w = (local_rect.width * scale)
        .round()
        .clamp(1.0, src_w - px_x) as usize;
    let px_h = (local_rect.height * scale)
        .round()
        .clamp(1.0, src_h - px_y) as usize;

    let output = Rect::new(px_x, px_y, px_w as f64, px_h as f64);
    let mut work = output;
    let source_bounds = Rect::new(0.0, 0.0, src_w, src_h);
    // Filter complete redactions before taking the final crop. A single visible column of
    // a blurred region still needs the neighboring pixels that the user cropped away.
    // Walk backwards because a later filter can sample pixels changed by an earlier one.
    for item in annotations.iter().rev() {
        let AnnotationKind::Redact { points, bounds, .. } = &item.kind else { continue };
        let footprint = if points.is_empty() {
            rectangular_redaction_pixels(*bounds, local_rect, scale)
        } else {
            let b = item.bounding_box();
            let x = ((local_rect.x + b.x) * scale).floor();
            let y = ((local_rect.y + b.y) * scale).floor();
            let right = ((local_rect.x + b.max_x()) * scale).ceil();
            let bottom = ((local_rect.y + b.max_y()) * scale).ceil();
            Rect::new(x, y, right - x, bottom - y)
        };
        if let Some(region) = footprint.intersect(source_bounds)
            && region.intersect(work).is_some()
        {
            work = work.union(region);
        }
    }
    let cg_rect = |r: Rect| CGRect::new(CGPoint::new(r.x, r.y), CGSize::new(r.width, r.height));
    let cropped = CGImage::with_image_in_rect(Some(source), cg_rect(work))?;

    if annotations.is_empty() {
        return Some(cropped);
    }

    let preferred_cs = CGImage::color_space(Some(source));
    let mut rgba = cgimage_to_rgba(&cropped)?;
    let offset_x = local_rect.x * scale - work.x;
    let offset_y = local_rect.y * scale - work.y;

    // Pass 1: apply pixel redactions within the working bitmap.
    for item in annotations {
        if let AnnotationKind::Redact {
            style,
            points,
            bounds,
            brush_radius,
            intensity,
        } = &item.kind
        {
            let is_blur = matches!(style, RedactStyle::Blur);
            let scaled_intensity = ((*intensity as f64) * scale).round().max(4.0) as u32;
            if points.is_empty() {
                let Some(region) = rectangular_redaction_pixels(*bounds, local_rect, scale).intersect(work) else {
                    continue;
                };
                let rx = (region.x - work.x) as u32;
                let ry = (region.y - work.y) as u32;
                let rw = region.width as u32;
                let rh = region.height as u32;
                if is_blur {
                    apply_gaussian_blur_rect(&mut rgba, rx, ry, rw, rh, scaled_intensity);
                } else {
                    apply_mosaic_rect(&mut rgba, rx, ry, rw, rh, scaled_intensity);
                }
            } else {
                let pts_px: Vec<(f64, f64)> = points
                    .iter()
                    .map(|p| (p.x * scale + offset_x, p.y * scale + offset_y))
                    .collect();
                apply_redact_brush(
                    &mut rgba,
                    &pts_px,
                    brush_radius * scale,
                    is_blur,
                    scaled_intensity,
                );
            }
        }
    }

    // Pass 2: draw vector shapes, freehand strokes, step counters, and text onto a flipped bitmap CGContext backed by `rgba`.
    let rgba_w = rgba.width as usize;
    let rgba_h = rgba.height as usize;
    let (ctx, _) = create_rgba_bitmap_context(&mut rgba.data, rgba_w, rgba_h, preferred_cs)?;
    CGContext::set_interpolation_quality(Some(&ctx), CGInterpolationQuality::High);
    CGContext::set_allows_antialiasing(Some(&ctx), true);
    CGContext::set_should_antialias(Some(&ctx), true);

    // Flip context to top-left origin in logical points (so annotations draw in identical coords to overlay).
    CGContext::save_g_state(Some(&ctx));
    CGContext::translate_ctm(Some(&ctx), offset_x, rgba.height as f64 - offset_y);
    CGContext::scale_ctm(Some(&ctx), scale, -scale);

    // Pass 2: unified Spotlight focus dim veil (multiple spotlights punch clean bright cutouts without double-dimming).
    let spotlights: Vec<(SpotlightShape, Rect, f64)> = annotations
        .iter()
        .filter_map(|item| match item.kind {
            AnnotationKind::Spotlight {
                shape,
                rect,
                dim_opacity,
            } => Some((shape, rect, dim_opacity)),
            _ => None,
        })
        .collect();
    if !spotlights.is_empty() {
        draw_spotlight_veil(
            &ctx,
            Rect::new(0.0, 0.0, local_rect.width, local_rect.height),
            &spotlights,
        );
    }

    // Pass 3: draw vector shapes, freehand strokes, step counters, and text ON TOP of any spotlight veil.
    for item in annotations {
        draw_vector_annotation(&ctx, item);
    }

    CGContext::restore_g_state(Some(&ctx));
    let composited = CGBitmapContextCreateImage(Some(&ctx))?;
    if work == output {
        return Some(composited);
    }
    let visible = Rect::new(output.x - work.x, output.y - work.y, output.width, output.height);
    CGImage::with_image_in_rect(Some(&composited), cg_rect(visible))
}

/// Precomputes a fully mosaic-ed or Gaussian-blurred `CGImage` of `local_rect` (built on top of
/// the already-redacted base pixels) ONCE on `mouseDown` so `mouseDragged` can paint real-time
/// 120fps live Mosaic / Gaussian Blur strokes and rectangles via CoreGraphics path clipping.
pub fn render_live_redact_preview(
    source: &CGImage,
    local_rect: Rect,
    backing_scale: f64,
    committed_items: &[AnnotationItem],
    style: RedactStyle,
    intensity: u32,
) -> Option<CFRetained<CGImage>> {
    let scale = backing_scale.max(1.0);
    let src_w = CGImage::width(Some(source)) as f64;
    let src_h = CGImage::height(Some(source)) as f64;
    if src_w < 1.0 || src_h < 1.0 {
        return None;
    }

    let px_x = (local_rect.x * scale).round().clamp(0.0, src_w - 1.0);
    let px_y = (local_rect.y * scale).round().clamp(0.0, src_h - 1.0);
    let px_w = (local_rect.width * scale).round().clamp(1.0, src_w - px_x);
    let px_h = (local_rect.height * scale).round().clamp(1.0, src_h - px_y);

    // Base image already includes any previously committed redactions (so stacking works cleanly).
    let base_img = if committed_items
        .iter()
        .any(|it| matches!(it.kind, AnnotationKind::Redact { .. }))
    {
        let redacts_only: Vec<AnnotationItem> = committed_items
            .iter()
            .filter(|it| matches!(it.kind, AnnotationKind::Redact { .. }))
            .cloned()
            .collect();
        render_annotated_crop(source, local_rect, backing_scale, &redacts_only)?
    } else {
        CGImage::with_image_in_rect(
            Some(source),
            CGRect::new(CGPoint::new(px_x, px_y), CGSize::new(px_w, px_h)),
        )?
    };

    let mut rgba = cgimage_to_rgba(&base_img)?;
    let rw = rgba.width;
    let rh = rgba.height;
    let scaled_intensity = ((intensity as f64) * scale).round().max(4.0) as u32;
    match style {
        RedactStyle::Mosaic => apply_mosaic_rect(&mut rgba, 0, 0, rw, rh, scaled_intensity),
        RedactStyle::Blur => apply_gaussian_blur_rect(&mut rgba, 0, 0, rw, rh, scaled_intensity),
    }
    let cs = display_p3_colorspace();
    rgba_to_cgimage(&rgba, Some(&cs))
}

/// Draws a unified dim veil over `canvas_rect` while punching crisp bright cutouts for every
/// spotlight region using CoreGraphics EvenOdd fill (multiple spotlights never double-darken).
pub fn draw_spotlight_veil(
    ctx: &CGContext,
    canvas_rect: Rect,
    spotlights: &[(SpotlightShape, Rect, f64)],
) {
    if spotlights.is_empty() {
        return;
    }
    let dim_alpha = spotlights
        .iter()
        .map(|(_, _, a)| *a)
        .fold(0.0f64, f64::max)
        .clamp(0.15, 0.85);

    CGContext::save_g_state(Some(ctx));
    CGContext::clip_to_rect(
        Some(ctx),
        CGRect::new(
            CGPoint::new(canvas_rect.x, canvas_rect.y),
            CGSize::new(canvas_rect.width, canvas_rect.height),
        ),
    );

    // 1. EvenOdd dim veil leaving all spotlight regions at 100% original brightness
    let veil_color = CGColor::new_srgb(0.0, 0.0, 0.0, dim_alpha);
    CGContext::set_fill_color_with_color(Some(ctx), Some(&veil_color));
    CGContext::begin_path(Some(ctx));
    CGContext::add_rect(
        Some(ctx),
        CGRect::new(
            CGPoint::new(canvas_rect.x, canvas_rect.y),
            CGSize::new(canvas_rect.width, canvas_rect.height),
        ),
    );
    for &(shape, r, _) in spotlights {
        if r.width < 1.0 || r.height < 1.0 {
            continue;
        }
        let cgr = CGRect::new(CGPoint::new(r.x, r.y), CGSize::new(r.width, r.height));
        match shape {
            SpotlightShape::Rect => {
                let rad = 6.0f64.min(r.width * 0.5).min(r.height * 0.5);
                if rad > 0.5 {
                    let path = unsafe {
                        objc2_core_graphics::CGPath::with_rounded_rect(
                            cgr,
                            rad,
                            rad,
                            std::ptr::null(),
                        )
                    };
                    CGContext::add_path(Some(ctx), Some(&path));
                } else {
                    CGContext::add_rect(Some(ctx), cgr);
                }
            }
            SpotlightShape::Ellipse => {
                CGContext::add_ellipse_in_rect(Some(ctx), cgr);
            }
        }
    }
    CGContext::eo_fill_path(Some(ctx));

    // 2. Crisp subtle luminous border around each highlighted cutout so it pops cleanly
    let rim = CGColor::new_srgb(1.0, 1.0, 1.0, 0.55);
    CGContext::set_stroke_color_with_color(Some(ctx), Some(&rim));
    CGContext::set_line_width(Some(ctx), 1.35);
    for &(shape, r, _) in spotlights {
        if r.width < 1.0 || r.height < 1.0 {
            continue;
        }
        let cgr = CGRect::new(CGPoint::new(r.x, r.y), CGSize::new(r.width, r.height));
        match shape {
            SpotlightShape::Rect => {
                let rad = 6.0f64.min(r.width * 0.5).min(r.height * 0.5);
                if rad > 0.5 {
                    let path = unsafe {
                        objc2_core_graphics::CGPath::with_rounded_rect(
                            cgr,
                            rad,
                            rad,
                            std::ptr::null(),
                        )
                    };
                    CGContext::add_path(Some(ctx), Some(&path));
                    CGContext::stroke_path(Some(ctx));
                } else {
                    CGContext::stroke_rect(Some(ctx), cgr);
                }
            }
            SpotlightShape::Ellipse => {
                CGContext::stroke_ellipse_in_rect(Some(ctx), cgr);
            }
        }
    }
    CGContext::restore_g_state(Some(ctx));
}

/// Draws a single vector annotation into a flipped logical-point `CGContext` (origin top-left, Y down).
/// Used by both offscreen export compositing and live overlay rendering.
pub fn draw_vector_annotation(ctx: &CGContext, item: &AnnotationItem) {
    let cg_color = rgba_to_cgcolor(item.color);
    match &item.kind {
        AnnotationKind::Rect {
            rect,
            corner_radius,
        } => {
            CGContext::save_g_state(Some(ctx));
            CGContext::set_stroke_color_with_color(Some(ctx), Some(&cg_color));
            CGContext::set_line_width(Some(ctx), item.stroke_width);
            CGContext::set_line_join(Some(ctx), CGLineJoin::Round);
            let r = (*corner_radius)
                .min(rect.width * 0.5)
                .min(rect.height * 0.5)
                .max(0.0);
            let cgr = CGRect::new(
                CGPoint::new(rect.x, rect.y),
                CGSize::new(rect.width, rect.height),
            );
            if r > 0.5 {
                let path = unsafe {
                    objc2_core_graphics::CGPath::with_rounded_rect(cgr, r, r, std::ptr::null())
                };
                CGContext::add_path(Some(ctx), Some(&path));
                CGContext::stroke_path(Some(ctx));
            } else {
                CGContext::stroke_rect(Some(ctx), cgr);
            }
            CGContext::restore_g_state(Some(ctx));
        }
        AnnotationKind::Ellipse { rect } => {
            CGContext::save_g_state(Some(ctx));
            CGContext::set_stroke_color_with_color(Some(ctx), Some(&cg_color));
            CGContext::set_line_width(Some(ctx), item.stroke_width);
            let cgr = CGRect::new(
                CGPoint::new(rect.x, rect.y),
                CGSize::new(rect.width, rect.height),
            );
            CGContext::stroke_ellipse_in_rect(Some(ctx), cgr);
            CGContext::restore_g_state(Some(ctx));
        }
        AnnotationKind::Arrow { start, end } => {
            if let Some(poly) = tapered_arrow_polygon(*start, *end, item.stroke_width) {
                CGContext::save_g_state(Some(ctx));
                CGContext::set_fill_color_with_color(Some(ctx), Some(&cg_color));
                CGContext::set_line_cap(Some(ctx), CGLineCap::Round);
                CGContext::begin_path(Some(ctx));
                CGContext::move_to_point(Some(ctx), poly[0].x, poly[0].y);
                for p in &poly[1..] {
                    CGContext::add_line_to_point(Some(ctx), p.x, p.y);
                }
                CGContext::close_path(Some(ctx));
                CGContext::fill_path(Some(ctx));
                CGContext::restore_g_state(Some(ctx));
            }
        }
        AnnotationKind::Freehand { points } => {
            if !points.is_empty() {
                CGContext::save_g_state(Some(ctx));
                if points.len() == 1 {
                    let r = (item.stroke_width * 0.5).max(1.5);
                    CGContext::set_fill_color_with_color(Some(ctx), Some(&cg_color));
                    CGContext::fill_ellipse_in_rect(
                        Some(ctx),
                        CGRect::new(
                            CGPoint::new(points[0].x - r, points[0].y - r),
                            CGSize::new(r * 2.0, r * 2.0),
                        ),
                    );
                } else {
                    CGContext::set_stroke_color_with_color(Some(ctx), Some(&cg_color));
                    CGContext::set_line_width(Some(ctx), item.stroke_width);
                    CGContext::set_line_cap(Some(ctx), CGLineCap::Round);
                    CGContext::set_line_join(Some(ctx), CGLineJoin::Round);
                    CGContext::begin_path(Some(ctx));
                    CGContext::move_to_point(Some(ctx), points[0].x, points[0].y);
                    for i in 1..points.len() {
                        let prev = points[i - 1];
                        let curr = points[i];
                        let mid_x = (prev.x + curr.x) * 0.5;
                        let mid_y = (prev.y + curr.y) * 0.5;
                        CGContext::add_quad_curve_to_point(Some(ctx), prev.x, prev.y, mid_x, mid_y);
                    }
                    if let Some(last) = points.last() {
                        CGContext::add_line_to_point(Some(ctx), last.x, last.y);
                    }
                    CGContext::stroke_path(Some(ctx));
                }
                CGContext::restore_g_state(Some(ctx));
            }
        }
        AnnotationKind::StepCounter {
            center,
            number,
            radius,
        } => {
            CGContext::save_g_state(Some(ctx));
            let circle = CGRect::new(
                CGPoint::new(center.x - *radius, center.y - *radius),
                CGSize::new(*radius * 2.0, *radius * 2.0),
            );
            CGContext::set_fill_color_with_color(Some(ctx), Some(&cg_color));
            CGContext::fill_ellipse_in_rect(Some(ctx), circle);
            let white = rgba_to_cgcolor(RgbaColor::WHITE);
            CGContext::set_stroke_color_with_color(Some(ctx), Some(&white));
            CGContext::set_line_width(Some(ctx), 1.6);
            CGContext::stroke_ellipse_in_rect(Some(ctx), circle);

            // Draw centered white numeral via NSGraphicsContext + NSStringDrawing.
            draw_ns_string_in_flipped_cg(
                ctx,
                &number.to_string(),
                CGRect::new(
                    CGPoint::new(center.x - *radius, center.y - *radius * 0.68),
                    CGSize::new(*radius * 2.0, *radius * 1.5),
                ),
                (*radius * 1.05).max(11.0),
                true,
                RgbaColor::WHITE,
                true,
            );
            CGContext::restore_g_state(Some(ctx));
        }
        AnnotationKind::Text {
            origin,
            text,
            font_size,
            measured_size,
        } => {
            if !text.is_empty() {
                CGContext::save_g_state(Some(ctx));
                let rect = CGRect::new(
                    CGPoint::new(origin.x, origin.y),
                    CGSize::new(measured_size.0.max(200.0), measured_size.1.max(40.0)),
                );
                // Subtle shadow for legibility over arbitrary backgrounds.
                draw_ns_string_in_flipped_cg(
                    ctx,
                    text,
                    CGRect::new(
                        CGPoint::new(rect.origin.x + 0.75, rect.origin.y + 0.75),
                        rect.size,
                    ),
                    *font_size,
                    false,
                    RgbaColor::rgba(0.0, 0.0, 0.0, 0.45),
                    false,
                );
                draw_ns_string_in_flipped_cg(
                    ctx,
                    text,
                    rect,
                    *font_size,
                    false,
                    item.color,
                    false,
                );
                CGContext::restore_g_state(Some(ctx));
            }
        }
        AnnotationKind::Redact { .. } | AnnotationKind::Spotlight { .. } => {
            // Redactions and spotlight veils are applied in Passes 1 & 2 before vector pass.
        }
    }
}

fn draw_ns_string_in_flipped_cg(
    ctx: &CGContext,
    text: &str,
    rect: CGRect,
    font_size: f64,
    bold: bool,
    color: RgbaColor,
    centered: bool,
) {
    let ns_ctx = NSGraphicsContext::graphicsContextWithCGContext_flipped(ctx, true);
    let prev = NSGraphicsContext::currentContext();
    NSGraphicsContext::setCurrentContext(Some(&ns_ctx));

    let font = if bold {
        NSFont::boldSystemFontOfSize(font_size)
    } else {
        NSFont::systemFontOfSize_weight(font_size, 0.23 as NSFontWeight)
    };
    let ns_color = NSColor::colorWithSRGBRed_green_blue_alpha(color.r, color.g, color.b, color.a);
    let para = objc2_app_kit::NSMutableParagraphStyle::new();
    if centered {
        para.setAlignment(objc2_app_kit::NSTextAlignment::Center);
    }

    let k_font = unsafe { objc2_app_kit::NSFontAttributeName };
    let k_color = unsafe { objc2_app_kit::NSForegroundColorAttributeName };
    let k_para = unsafe { objc2_app_kit::NSParagraphStyleAttributeName };

    let keys = [k_font, k_color, k_para];
    let vals: [&objc2::runtime::AnyObject; 3] = [
        font.as_ref(),
        ns_color.as_ref(),
        para.as_ref(),
    ];
    let attrs: Retained<NSDictionary<NSString, objc2::runtime::AnyObject>> =
        NSDictionary::from_slices(&keys, &vals);
    let ns_str = NSString::from_str(text);
    unsafe {
        ns_str.drawInRect_withAttributes(rect, Some(&attrs));
    }

    ns_ctx.flushGraphics();
    NSGraphicsContext::setCurrentContext(prev.as_deref());
}

pub fn rgba_to_cgcolor(c: RgbaColor) -> CFRetained<CGColor> {
    CGColor::new_srgb(c.r, c.g, c.b, c.a)
}

/// Encodes a `CGImage` into PNG or JPEG bytes using macOS ImageIO (preserving ICC/Display P3 profile).
pub fn encode_cgimage(
    image: &CGImage,
    format: ExportImageFormat,
    jpeg_quality: f64,
) -> Option<Vec<u8>> {
    let data = CFMutableData::new(None, 0)?;
    let uti = match format {
        ExportImageFormat::Png => CFString::from_str("public.png"),
        ExportImageFormat::Jpeg => CFString::from_str("public.jpeg"),
    };
    let dest = unsafe { CGImageDestination::with_data(&data, &uti, 1, None) }?;
    match format {
        ExportImageFormat::Png => unsafe {
            dest.add_image(image, None);
        },
        ExportImageFormat::Jpeg => unsafe {
            let q = CFNumber::new_f64(jpeg_quality.clamp(0.3, 1.0));
            let keys = [kCGImageDestinationLossyCompressionQuality];
            let vals = [&*q];
            let props = CFDictionary::from_slices(&keys, &vals);
            dest.add_image(image, Some(props.as_opaque()));
        },
    }
    if !unsafe { dest.finalize() } {
        return None;
    }
    let slice = unsafe { data.as_bytes_unchecked() };
    Some(slice.to_vec())
}

/// Encodes a sequence of `(CGImage, delay_secs)` frames into an animated GIF via native macOS ImageIO.
pub fn encode_animated_gif(frames: &[(CFRetained<CGImage>, f64)], out_path: &Path) -> Result<(), String> {
    if frames.is_empty() {
        return Err("没有可编码的 GIF 帧".to_string());
    }
    let data = CFMutableData::new(None, 0).ok_or_else(|| "无法分配 GIF 缓冲区".to_string())?;
    let uti = CFString::from_str("com.compuserve.gif");
    let dest = unsafe { CGImageDestination::with_data(&data, &uti, frames.len(), None) }
        .ok_or_else(|| "无法创建 ImageIO GIF 目标".to_string())?;

    unsafe {
        let loop_zero = CFNumber::new_i32(0);
        let gif_keys = [kCGImagePropertyGIFLoopCount];
        let gif_vals = [&*loop_zero];
        let gif_dict = CFDictionary::from_slices(&gif_keys, &gif_vals);
        let top_keys = [kCGImagePropertyGIFDictionary];
        let top_vals = [&*gif_dict];
        let top_props = CFDictionary::from_slices(&top_keys, &top_vals);
        dest.set_properties(Some(top_props.as_opaque()));

        for (img, delay) in frames {
            let d = CFNumber::new_f64((*delay).clamp(0.02, 2.0));
            let f_keys = [kCGImagePropertyGIFUnclampedDelayTime, kCGImagePropertyGIFDelayTime];
            let f_vals = [&*d, &*d];
            let f_gif = CFDictionary::from_slices(&f_keys, &f_vals);
            let p_keys = [kCGImagePropertyGIFDictionary];
            let p_vals = [&*f_gif];
            let f_props = CFDictionary::from_slices(&p_keys, &p_vals);
            dest.add_image(img, Some(f_props.as_opaque()));
        }

        if !dest.finalize() {
            return Err("GIF 编码 finalize 失败".to_string());
        }
    }

    let bytes = unsafe { data.as_bytes_unchecked() };
    fs::write(out_path, bytes).map_err(|e| format!("写入 GIF 文件失败: {e}"))
}

fn save_image(image: &CGImage, path: PathBuf, format: ExportImageFormat, quality: f64, mode: CommitMode) -> Result<PathBuf, String> {
    let bytes = encode_cgimage(image, format, quality)
        .ok_or_else(|| crate::core::settings::current_lang().pick("图像编码失败", "Image encoding failed").to_string())?;
    let staged = StagedOutput::new(path)?;
    fs::write(staged.path(), bytes).map_err(|e| e.to_string())?;
    staged.commit(mode)
}

/// The user has chosen this exact destination in a save panel, including replacement consent.
pub fn save_cgimage_to_path(image: &CGImage, path: &Path, format: ExportImageFormat, quality: f64) -> Result<(), String> {
    save_image(image, path.to_owned(), format, quality, CommitMode::Replace).map(|_| ())
}

/// A drag promise must produce the exact file requested by its receiver without replacing it.
pub fn save_cgimage_to_new_path(image: &CGImage, path: &Path, format: ExportImageFormat, quality: f64) -> Result<(), String> {
    save_image(image, path.to_owned(), format, quality, CommitMode::Exact).map(|_| ())
}

pub fn save_timestamped_cgimage(image: &CGImage, dir: &Path, prefix: &str, format: ExportImageFormat, quality: f64) -> Result<PathBuf, String> {
    let path = timestamped_output_path(dir, prefix, format.extension());
    save_image(image, path, format, quality, CommitMode::Unique)
}

/// Copies a `CGImage` to the macOS general pasteboard as high-fidelity Display P3 PNG.
pub fn copy_cgimage_to_pasteboard(image: &CGImage) -> bool {
    let Some(png_bytes) = encode_cgimage(image, ExportImageFormat::Png, 1.0) else {
        return false;
    };
    let pb = NSPasteboard::generalPasteboard();
    pb.clearContents();
    let ns_data = NSData::with_bytes(&png_bytes);
    unsafe { pb.setData_forType(Some(&ns_data), NSPasteboardTypePNG) }
}

/// Copies UTF-8 text (e.g. HEX color or OCR result) to the macOS general pasteboard.
pub fn copy_string_to_pasteboard(text: &str) -> bool {
    let pb = NSPasteboard::generalPasteboard();
    pb.clearContents();
    let s = NSString::from_str(text);
    unsafe { pb.setString_forType(&s, NSPasteboardTypeString) }
}

/// Copies a file URL to the macOS general pasteboard (for pasting recorded MP4/GIF directly into Finder/chat).
pub fn copy_file_url_to_pasteboard(path: &Path) -> bool {
    let Some(url) = objc2_foundation::NSURL::from_file_path(path) else {
        return false;
    };
    let pb = NSPasteboard::generalPasteboard();
    pb.clearContents();
    let obj: &ProtocolObject<dyn NSPasteboardWriting> = ProtocolObject::from_ref(&*url);
    let arr = NSArray::from_slice(&[obj]);
    pb.writeObjects(&arr)
}

/// Reads an image or plain text card from the system pasteboard for Pin-from-Clipboard.
pub enum ClipboardPinContent {
    Image(CFRetained<CGImage>),
    Text(String),
}

pub fn read_pasteboard_for_pin() -> Option<ClipboardPinContent> {
    let pb = NSPasteboard::generalPasteboard();

    // 1. Prefer PNG data directly (preserves Display P3 ICC profile)
    if let Some(data) = unsafe { pb.dataForType(NSPasteboardTypePNG) }
        && let Some(cg) = decode_cgimage_from_bytes(unsafe { data.as_bytes_unchecked() })
    {
        return Some(ClipboardPinContent::Image(cg));
    }

    // 2. Fallback to TIFF data (standard AppKit image pasteboard representation)
    if let Some(data) = unsafe { pb.dataForType(NSPasteboardTypeTIFF) }
        && let Some(cg) = decode_cgimage_from_bytes(unsafe { data.as_bytes_unchecked() })
    {
        return Some(ClipboardPinContent::Image(cg));
    }

    // 3. Plain text fallback -> caller can render a clean readable text note card!
    if let Some(s) = unsafe { pb.stringForType(NSPasteboardTypeString) } {
        let text = s.to_string();
        if !text.trim().is_empty() {
            return Some(ClipboardPinContent::Text(text));
        }
    }

    None
}

pub fn decode_cgimage_from_bytes(bytes: &[u8]) -> Option<CFRetained<CGImage>> {
    let cf_data = CFData::from_bytes(bytes);
    let source = unsafe { CGImageSource::with_data(&cf_data, None) }?;
    if unsafe { source.count() } == 0 {
        return None;
    }
    let yes = CFBoolean::new(true);
    let keys = unsafe {
        [
            objc2_image_io::kCGImageSourceShouldCache,
            objc2_image_io::kCGImageSourceShouldCacheImmediately,
        ]
    };
    let vals = [yes, yes];
    let opts = CFDictionary::from_slices(&keys, &vals);
    unsafe { source.image_at_index(0, Some(opts.as_opaque())) }
}

/// Renders clipboard text into a crisp 2x Retina sticky-note `CGImage` so users can pin text snippets!
pub fn render_text_card_cgimage(text: &str) -> Option<CFRetained<CGImage>> {
    let scale = 2.0f64;
    let max_w = 520.0f64;
    let pad = 18.0f64;
    let font = NSFont::systemFontOfSize(14.0);
    let fg = NSColor::colorWithSRGBRed_green_blue_alpha(0.95, 0.96, 0.98, 1.0);
    let k_font = unsafe { objc2_app_kit::NSFontAttributeName };
    let k_color = unsafe { objc2_app_kit::NSForegroundColorAttributeName };
    let keys = [k_font, k_color];
    let vals: [&objc2::runtime::AnyObject; 2] = [font.as_ref(), fg.as_ref()];
    let attrs: Retained<NSDictionary<NSString, objc2::runtime::AnyObject>> =
        NSDictionary::from_slices(&keys, &vals);

    let ns_str = NSString::from_str(text);
    let bounding = unsafe {
        ns_str.boundingRectWithSize_options_attributes_context(
            CGSize::new(max_w - pad * 2.0, 720.0),
            objc2_app_kit::NSStringDrawingOptions::UsesLineFragmentOrigin
                | objc2_app_kit::NSStringDrawingOptions::UsesFontLeading,
            Some(&attrs),
            None,
        )
    };
    let pt_w = (bounding.size.width.ceil() + pad * 2.0).clamp(160.0, max_w);
    let pt_h = (bounding.size.height.ceil() + pad * 2.0).clamp(64.0, 760.0);

    let px_w = (pt_w * scale).ceil() as isize;
    let px_h = (pt_h * scale).ceil() as isize;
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
            objc2_app_kit::NSCalibratedRGBColorSpace,
            0,
            0,
        )
    }?;
    rep.setSize(CGSize::new(pt_w, pt_h));

    let ctx = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep)?;
    let prev = NSGraphicsContext::currentContext();
    NSGraphicsContext::setCurrentContext(Some(&ctx));

    let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.11, 0.12, 0.15, 0.96);
    bg.setFill();
    let full = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(pt_w, pt_h));
    objc2_app_kit::NSBezierPath::fillRect(full);

    let text_rect = CGRect::new(
        CGPoint::new(pad, pad),
        CGSize::new(pt_w - pad * 2.0, pt_h - pad * 2.0),
    );
    unsafe {
        ns_str.drawWithRect_options_attributes_context(
            text_rect,
            objc2_app_kit::NSStringDrawingOptions::UsesLineFragmentOrigin
                | objc2_app_kit::NSStringDrawingOptions::UsesFontLeading,
            Some(&attrs),
            None,
        );
    }

    ctx.flushGraphics();
    NSGraphicsContext::setCurrentContext(prev.as_deref());

    let raw_cg: *mut CGImage = unsafe { msg_send![&*rep, CGImage] };
    if raw_cg.is_null() {
        return None;
    }
    let ptr = std::ptr::NonNull::new(raw_cg)?;
    Some(unsafe { CFRetained::retain(ptr) })
}

/// Converts a `CGImage` to an `NSImage` sized in logical points.
pub fn cgimage_to_nsimage(cg: &CGImage, logical_size: CGSize) -> Retained<NSImage> {
    NSImage::initWithCGImage_size(NSImage::alloc(), cg, logical_size)
}

/// Helper to create a timestamped filename in `dir` such as `Capo_2026-12-08_22-45-01.png`.
pub fn timestamped_output_path(dir: &Path, prefix: &str, ext: &str) -> std::path::PathBuf {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let now = unsafe { libc::time(std::ptr::null_mut()) };
    unsafe {
        libc::localtime_r(&now, &mut tm);
    }
    let name = format!(
        "{prefix}_{:04}-{:02}-{:02}_{:02}-{:02}-{:02}.{ext}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    );
    let mut candidate = dir.join(&name);
    let mut suffix = 2u32;
    while candidate.exists() {
        candidate = dir.join(format!(
            "{prefix}_{:04}-{:02}-{:02}_{:02}-{:02}-{:02}_{suffix}.{ext}",
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday,
            tm.tm_hour,
            tm.tm_min,
            tm.tm_sec
        ));
        suffix += 1;
    }
    candidate
}

#[allow(dead_code)]
pub fn unused_ns_number_helper(v: f64) -> Retained<NSNumber> {
    NSNumber::new_f64(v)
}
