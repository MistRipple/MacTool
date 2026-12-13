//! Image encoding (Display P3 PNG / JPEG / GIF via native ImageIO), CGImage <-> RgbaBuffer conversion,
//! offscreen annotation + redaction compositing, clipboard image/text/color helpers,
//! and plain-text-to-CGImage card rendering for pinning clipboard text.

use crate::platform::output::{CommitMode, StagedOutput};
use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{AnyThread, msg_send};
use objc2_app_kit::{
    NSColor, NSFont, NSGraphicsContext, NSImage, NSLayoutManager, NSPasteboard,
    NSPasteboardTypePNG, NSPasteboardTypeString, NSPasteboardTypeTIFF, NSPasteboardWriting,
    NSStringDrawing, NSTextContainer, NSTextStorage,
};
use objc2_core_foundation::{
    CFBoolean, CFData, CFDictionary, CFMutableData, CFNumber, CFRetained, CFString, CFType,
    CGPoint, CGRect, CGSize,
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGBitmapContextGetData, CGBitmapInfo,
    CGBlendMode, CGColor, CGColorSpace, CGContext, CGDataProvider, CGImage, CGImageAlphaInfo,
    CGImageByteOrderInfo, CGImageComponentInfo, CGInterpolationQuality, CGLineCap, CGLineJoin,
    kCGColorSpaceDisplayP3, kCGColorSpaceITUR_2100_PQ, kCGColorSpaceSRGB,
};
use objc2_foundation::{NSArray, NSData, NSDictionary, NSString};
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
    ColorFormat, PixelChannel, Rgb8, RgbaBuffer, RgbaRaster, apply_gaussian_blur_rect,
    apply_mosaic_rect, apply_redact_brush,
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
    image: &CGImage,
    cx: i32,
    cy: i32,
    grid_size: usize,
    color_space: &CGColorSpace,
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
        CGBitmapContextCreate(
            sub_rgba.as_mut_ptr().cast(),
            cw,
            ch,
            8,
            cw * 4,
            Some(color_space),
            bitmap_info,
        )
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
    if alpha == 0 {
        return None;
    }
    let channel = |c: u8| ((u32::from(c) * 255 + alpha / 2) / alpha).min(255) as u8;
    let rgb = Rgb8::new(channel(out[i]), channel(out[i + 1]), channel(out[i + 2]));
    Some((rgb, out))
}

/// Samples a single pixel from `CGImage` without decoding the whole image.
pub fn sample_cgimage_pixel(image: &CGImage, x: i32, y: i32) -> Option<Rgb8> {
    sample_cgimage_loupe_patch(image, x, y, 1).map(|(rgb, _)| rgb)
}

/// Creates an 8-bit sampling context backed by `data`, falling back to Display P3
/// when the source profile cannot describe the SDR samples.
fn create_rgba_bitmap_context(
    data: &mut [u8],
    w: usize,
    h: usize,
    preferred_cs: Option<CFRetained<CGColorSpace>>,
) -> Option<(CFRetained<CGContext>, CFRetained<CGColorSpace>)> {
    let bitmap_info = CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0;
    if let Some(cs) = preferred_cs
        && !cs.uses_extended_range()
        && !cs.uses_itur_2100_tf()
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
pub fn rgba_to_cgimage(
    buf: &RgbaBuffer,
    color_space: Option<&CGColorSpace>,
) -> Option<CFRetained<CGImage>> {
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
    let bitmap_info =
        CGBitmapInfo(CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0);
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

fn image_content_headroom(image: &CGImage) -> Option<f32> {
    let get_headroom =
        unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"CGImageGetContentHeadroom".as_ptr()) };
    if get_headroom.is_null() {
        return None;
    }
    let get_headroom: unsafe extern "C" fn(&CGImage) -> f32 =
        unsafe { std::mem::transmute(get_headroom) };
    let headroom = unsafe { get_headroom(image) };
    (headroom.is_finite() && headroom > 0.0).then_some(headroom)
}

pub(crate) fn is_hdr_image(image: &CGImage) -> bool {
    let bitmap_info = CGImage::bitmap_info(Some(image)).bits();
    let has_hdr_format = bitmap_info & CGImageComponentInfo::Float.0 != 0
        || CGImage::color_space(Some(image)).is_some_and(|cs| {
            cs.uses_itur_2100_tf()
                || (CGImage::bits_per_component(Some(image)) > 8 && cs.uses_extended_range())
        });
    if !has_hdr_format {
        return false;
    }
    // macOS 15+ tags SDR captures made under an HDR configuration (e.g. on an SDR display
    // with maxEDR == 1.0) with `contentHeadroom == 1.0`. Treating headroom <= 1.01 as SDR
    // prevents converting pure SDR screenshots into 16-bit ITUR_2100_PQ (which renders ~40%
    // darkened in non-HDR viewers).
    if let Some(headroom) = image_content_headroom(image)
        && headroom <= 1.01
    {
        return false;
    }
    true
}

/// Disable display-dependent tone mapping in offscreen contexts. Image data
/// used for compositing or numeric readback must retain its scene levels.
pub(crate) fn preserve_hdr_samples(ctx: &CGContext) -> bool {
    type SetHeadroom = unsafe extern "C" fn(&CGContext, f32) -> bool;
    static SET_HEADROOM: std::sync::OnceLock<Option<SetHeadroom>> = std::sync::OnceLock::new();
    let setter = SET_HEADROOM.get_or_init(|| {
        // Automatic tone mapping and this entry point both start on macOS 15.
        // SAFETY: the symbol has the signature above and CoreGraphics stays loaded.
        let addr = unsafe {
            libc::dlsym(
                libc::RTLD_DEFAULT,
                c"CGContextSetEDRTargetHeadroom".as_ptr(),
            )
        };
        (!addr.is_null()).then(|| unsafe { std::mem::transmute::<*mut c_void, SetHeadroom>(addr) })
    });
    // CG defines an unknown (zero) target as no tone mapping.
    setter.is_none_or(|set| unsafe { set(ctx, 0.0) })
}

/// A fixed-point PQ bitmap can represent luminance above SDR white and can also
/// be written directly by ImageIO. Keep ordinary captures in their 8-bit profile.
fn compositing_context(image: &CGImage, hdr: bool) -> Option<CFRetained<CGContext>> {
    let w = CGImage::width(Some(image));
    let h = CGImage::height(Some(image));
    let create = |bits, order: CGImageByteOrderInfo, cs: &CGColorSpace| unsafe {
        CGBitmapContextCreate(
            std::ptr::null_mut(),
            w,
            h,
            bits,
            w.checked_mul(4)?.checked_mul(bits / 8)?,
            Some(cs),
            CGImageAlphaInfo::PremultipliedLast.0 | order.0,
        )
    };
    let ctx = if hdr {
        let pq = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceITUR_2100_PQ }))?;
        let ctx = create(16, CGImageByteOrderInfo::Order16Little, &pq)?;
        preserve_hdr_samples(&ctx).then_some(())?;
        ctx
    } else {
        CGImage::color_space(Some(image))
            .filter(|cs| !cs.uses_extended_range())
            .and_then(|cs| create(8, CGImageByteOrderInfo::Order32Big, &cs))
            .or_else(|| {
                create(
                    8,
                    CGImageByteOrderInfo::Order32Big,
                    &display_p3_colorspace(),
                )
            })?
    };
    CGContext::set_blend_mode(Some(&ctx), CGBlendMode::Copy);
    CGContext::draw_image(
        Some(&ctx),
        CGRect::new(CGPoint::ZERO, CGSize::new(w as f64, h as f64)),
        Some(image),
    );
    CGContext::set_blend_mode(Some(&ctx), CGBlendMode::Normal);
    Some(ctx)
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
/// and composites annotations in the capture profile for SDR or in 16-bit BT.2100 PQ for HDR.
pub fn render_annotated_crop(
    source: &CGImage,
    local_rect: Rect,
    backing_scale: f64,
    annotations: &[AnnotationItem],
) -> Option<CFRetained<CGImage>> {
    render_crop_with_draft(source, local_rect, backing_scale, annotations, None)
}

pub(crate) fn render_crop_with_draft(
    source: &CGImage,
    local_rect: Rect,
    backing_scale: f64,
    annotations: &[AnnotationItem],
    draft: Option<&AnnotationItem>,
) -> Option<CFRetained<CGImage>> {
    let items = annotations.iter().chain(draft);
    let scale = backing_scale.max(1.0);
    let src_w = CGImage::width(Some(source)) as f64;
    let src_h = CGImage::height(Some(source)) as f64;
    if src_w < 1.0 || src_h < 1.0 {
        return None;
    }

    let px_x = (local_rect.x * scale).round().clamp(0.0, src_w - 1.0);
    let px_y = (local_rect.y * scale).round().clamp(0.0, src_h - 1.0);
    let px_w = (local_rect.width * scale).round().clamp(1.0, src_w - px_x) as usize;
    let px_h = (local_rect.height * scale).round().clamp(1.0, src_h - px_y) as usize;

    let output = Rect::new(px_x, px_y, px_w as f64, px_h as f64);
    let mut work = output;
    let source_bounds = Rect::new(0.0, 0.0, src_w, src_h);
    // Filter complete redactions before taking the final crop. A single visible column of
    // a blurred region still needs the neighboring pixels that the user cropped away.
    // Walk backwards because a later filter can sample pixels changed by an earlier one.
    for item in items.clone().rev() {
        let AnnotationKind::Redact { points, bounds, .. } = &item.kind else {
            continue;
        };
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

    if annotations.is_empty() && draft.is_none() {
        return Some(cropped);
    }

    let hdr = is_hdr_image(source);
    let ctx = compositing_context(&cropped, hdr)?;
    let offset_x = local_rect.x * scale - work.x;
    let offset_y = local_rect.y * scale - work.y;
    CGContext::set_interpolation_quality(Some(&ctx), CGInterpolationQuality::High);
    CGContext::set_allows_antialiasing(Some(&ctx), true);
    CGContext::set_should_antialias(Some(&ctx), true);
    CGContext::translate_ctm(Some(&ctx), offset_x, work.height - offset_y);
    CGContext::scale_ctm(Some(&ctx), scale, -scale);

    // The spotlight tool has a single shared veil underneath the editable marks.
    let spotlights: Vec<_> = items
        .clone()
        .filter_map(|item| match item.kind {
            AnnotationKind::Spotlight {
                shape,
                rect,
                dim_opacity,
            } => Some((shape, rect, dim_opacity)),
            _ => None,
        })
        .collect();
    let working_canvas = Rect::new(
        -offset_x / scale,
        -offset_y / scale,
        work.width / scale,
        work.height / scale,
    );
    draw_spotlight_veil(&ctx, working_canvas, &spotlights);

    let width = u32::try_from(CGImage::width(Some(&cropped))).ok()?;
    let height = u32::try_from(CGImage::height(Some(&cropped))).ok()?;
    let samples = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    for item in items {
        if !matches!(item.kind, AnnotationKind::Redact { .. }) {
            draw_vector_annotation(&ctx, item);
            continue;
        }
        // Quartz owns the tightly packed, aligned storage requested above. Flush all
        // preceding draws before borrowing it; the slice ends before the next CG call.
        CGContext::flush(Some(&ctx));
        let data = std::ptr::NonNull::new(CGBitmapContextGetData(Some(&ctx)))?;
        if hdr {
            let data =
                unsafe { std::slice::from_raw_parts_mut(data.cast::<u16>().as_ptr(), samples) };
            let mut pixels = RgbaRaster {
                width,
                height,
                data,
            };
            redact_pixels(&mut pixels, item, local_rect, work, scale);
        } else {
            let data =
                unsafe { std::slice::from_raw_parts_mut(data.cast::<u8>().as_ptr(), samples) };
            let mut pixels = RgbaRaster {
                width,
                height,
                data,
            };
            redact_pixels(&mut pixels, item, local_rect, work, scale);
        }
    }
    let composited = CGBitmapContextCreateImage(Some(&ctx))?;
    if work == output {
        return Some(composited);
    }
    let visible = Rect::new(
        output.x - work.x,
        output.y - work.y,
        output.width,
        output.height,
    );
    CGImage::with_image_in_rect(Some(&composited), cg_rect(visible))
}

fn redact_pixels<T: PixelChannel>(
    pixels: &mut RgbaRaster<&mut [T]>,
    item: &AnnotationItem,
    crop: Rect,
    work: Rect,
    scale: f64,
) {
    let AnnotationKind::Redact {
        style,
        points,
        bounds,
        brush_radius,
        intensity,
    } = &item.kind
    else {
        return;
    };
    let blur = *style == RedactStyle::Blur;
    let strength = (*intensity as f64 * scale).round().max(4.0) as u32;
    if points.is_empty() {
        let Some(region) = rectangular_redaction_pixels(*bounds, crop, scale).intersect(work)
        else {
            return;
        };
        let x = (region.x - work.x) as u32;
        let y = (region.y - work.y) as u32;
        if blur {
            apply_gaussian_blur_rect(
                pixels,
                x,
                y,
                region.width as u32,
                region.height as u32,
                strength,
            );
        } else {
            apply_mosaic_rect(
                pixels,
                x,
                y,
                region.width as u32,
                region.height as u32,
                strength,
            );
        }
    } else {
        let points_px: Vec<_> = points
            .iter()
            .map(|p| {
                (
                    (crop.x + p.x) * scale - work.x,
                    (crop.y + p.y) * scale - work.y,
                )
            })
            .collect();
        apply_redact_brush(pixels, &points_px, brush_radius * scale, blur, strength);
    }
}

/// Filter the complete visible composition once for clipping along the live drag.
pub fn render_live_redact_preview(
    source: &CGImage,
    local_rect: Rect,
    backing_scale: f64,
    committed_items: &[AnnotationItem],
    style: RedactStyle,
    intensity: u32,
) -> Option<CFRetained<CGImage>> {
    let filter = AnnotationItem {
        id: 0,
        color: RgbaColor::WHITE,
        stroke_width: 0.0,
        kind: AnnotationKind::Redact {
            style,
            points: Vec::new(),
            bounds: Rect::new(0.0, 0.0, local_rect.width, local_rect.height),
            brush_radius: 0.0,
            intensity,
        },
    };
    render_crop_with_draft(
        source,
        local_rect,
        backing_scale,
        committed_items,
        Some(&filter),
    )
}

/// Dims the canvas once, outside the union of the spotlight regions.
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

    let canvas = CGRect::new(
        CGPoint::new(canvas_rect.x, canvas_rect.y),
        CGSize::new(canvas_rect.width, canvas_rect.height),
    );
    CGContext::save_g_state(Some(ctx));
    CGContext::clip_to_rect(Some(ctx), canvas);

    // Intersect the area outside each spotlight, leaving their union undimmed.
    for &(shape, r, _) in spotlights {
        if r.width < 1.0 || r.height < 1.0 {
            continue;
        }
        CGContext::begin_path(Some(ctx));
        CGContext::add_rect(Some(ctx), canvas);
        add_spotlight_path(ctx, shape, r);
        CGContext::eo_clip(Some(ctx));
    }
    let veil_color = CGColor::new_srgb(0.0, 0.0, 0.0, dim_alpha);
    CGContext::set_fill_color_with_color(Some(ctx), Some(&veil_color));
    CGContext::fill_rect(Some(ctx), canvas);
    CGContext::restore_g_state(Some(ctx));
}

fn add_spotlight_path(ctx: &CGContext, shape: SpotlightShape, rect: Rect) {
    let bounds = CGRect::new(
        CGPoint::new(rect.x, rect.y),
        CGSize::new(rect.width, rect.height),
    );
    match shape {
        SpotlightShape::Rect => {
            let radius = 6.0f64.min(rect.width / 2.0).min(rect.height / 2.0);
            if radius > 0.5 {
                let path = unsafe {
                    objc2_core_graphics::CGPath::with_rounded_rect(
                        bounds,
                        radius,
                        radius,
                        std::ptr::null(),
                    )
                };
                CGContext::add_path(Some(ctx), Some(&path));
            } else {
                CGContext::add_rect(Some(ctx), bounds);
            }
        }
        SpotlightShape::Ellipse => CGContext::add_ellipse_in_rect(Some(ctx), bounds),
    }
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
            draw_step_number(
                ctx,
                &number.to_string(),
                CGRect::new(
                    CGPoint::new(center.x - *radius, center.y - *radius * 0.68),
                    CGSize::new(*radius * 2.0, *radius * 1.5),
                ),
                (*radius * 1.05).max(11.0),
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
                let layout = TextLayout::new(
                    text,
                    *font_size,
                    item.color,
                    CGSize::new(measured_size.0, f64::MAX),
                    ANNOTATION_LINE_PADDING,
                );
                CGContext::save_g_state(Some(ctx));
                let shadow = CGColor::new_srgb(0.0, 0.0, 0.0, 0.45);
                CGContext::set_shadow_with_color(
                    Some(ctx),
                    CGSize::new(0.75, -0.75),
                    0.0,
                    Some(&shadow),
                );
                layout.draw(
                    ctx,
                    CGPoint::new(origin.x, origin.y + ANNOTATION_VERTICAL_INSET),
                );
                CGContext::restore_g_state(Some(ctx));
            }
        }
        AnnotationKind::Spotlight { shape, rect, .. } => {
            if rect.width >= 1.0 && rect.height >= 1.0 {
                let rim = CGColor::new_srgb(1.0, 1.0, 1.0, 0.55);
                CGContext::save_g_state(Some(ctx));
                CGContext::set_stroke_color_with_color(Some(ctx), Some(&rim));
                CGContext::set_line_width(Some(ctx), 1.35);
                CGContext::begin_path(Some(ctx));
                add_spotlight_path(ctx, *shape, *rect);
                CGContext::stroke_path(Some(ctx));
                CGContext::restore_g_state(Some(ctx));
            }
        }
        AnnotationKind::Redact { .. } => {}
    }
}

pub(crate) const ANNOTATION_LINE_PADDING: f64 = 5.0;
pub(crate) const ANNOTATION_VERTICAL_INSET: f64 = 3.0;

/// Keep the TextKit storage alive for exactly as long as its layout manager draws glyphs.
struct TextLayout {
    storage: Retained<NSTextStorage>,
    manager: Retained<NSLayoutManager>,
    container: Retained<NSTextContainer>,
}

impl TextLayout {
    fn new(text: &str, font_size: f64, color: RgbaColor, size: CGSize, padding: f64) -> Self {
        let font = NSFont::systemFontOfSize(font_size);
        let fg = NSColor::colorWithSRGBRed_green_blue_alpha(color.r, color.g, color.b, color.a);
        let keys = unsafe {
            [
                objc2_app_kit::NSFontAttributeName,
                objc2_app_kit::NSForegroundColorAttributeName,
            ]
        };
        let values: [&objc2::runtime::AnyObject; 2] = [font.as_ref(), fg.as_ref()];
        let attrs = NSDictionary::from_slices(&keys, &values);
        let string = NSString::from_str(text);
        let storage: Retained<NSTextStorage> = unsafe {
            msg_send![NSTextStorage::alloc(), initWithString: &*string, attributes: &*attrs]
        };
        let manager = NSLayoutManager::new();
        let container = NSTextContainer::initWithSize(NSTextContainer::alloc(), size);
        container.setLineFragmentPadding(padding);
        manager.addTextContainer(&container);
        storage.addLayoutManager(&manager);
        manager.ensureLayoutForTextContainer(&container);
        Self {
            storage,
            manager,
            container,
        }
    }

    fn draw(&self, ctx: &CGContext, origin: CGPoint) {
        let previous = NSGraphicsContext::currentContext();
        let flipped = NSGraphicsContext::graphicsContextWithCGContext_flipped(ctx, true);
        NSGraphicsContext::setCurrentContext(Some(&flipped));
        let range = self.manager.glyphRangeForTextContainer(&self.container);
        self.manager.drawGlyphsForGlyphRange_atPoint(range, origin);
        NSGraphicsContext::setCurrentContext(previous.as_deref());
    }
}

fn draw_step_number(ctx: &CGContext, text: &str, rect: CGRect, font_size: f64) {
    let ns_ctx = NSGraphicsContext::graphicsContextWithCGContext_flipped(ctx, true);
    let prev = NSGraphicsContext::currentContext();
    NSGraphicsContext::setCurrentContext(Some(&ns_ctx));

    let font = NSFont::boldSystemFontOfSize(font_size);
    let ns_color = NSColor::whiteColor();
    let para = objc2_app_kit::NSMutableParagraphStyle::new();
    para.setAlignment(objc2_app_kit::NSTextAlignment::Center);

    let k_font = unsafe { objc2_app_kit::NSFontAttributeName };
    let k_color = unsafe { objc2_app_kit::NSForegroundColorAttributeName };
    let k_para = unsafe { objc2_app_kit::NSParagraphStyleAttributeName };

    let keys = [k_font, k_color, k_para];
    let vals: [&objc2::runtime::AnyObject; 3] = [font.as_ref(), ns_color.as_ref(), para.as_ref()];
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
    // PNG and ordinary JPEG cannot directly store extended floating-point samples.
    // - True HDR captures (headroom > 1.01 or untagged extended float): convert to 16-bit PQ.
    // - SDR captures tagged with extended/16-bit profiles (e.g. headroom == 1.0): normalize to
    //   crisp 8-bit Display P3 so screenshots keep 1:1 brightness across every macOS/chat/web app.
    let converted_image;
    let image = if is_hdr_image(image) {
        if !CGImage::color_space(Some(image)).is_some_and(|cs| cs.is_pq_based()) {
            let ctx = compositing_context(image, true)?;
            converted_image = CGBitmapContextCreateImage(Some(&ctx))?;
            &*converted_image
        } else {
            image
        }
    } else if CGImage::bits_per_component(Some(image)) > 8
        || CGImage::color_space(Some(image)).is_some_and(|cs| cs.uses_extended_range())
    {
        let ctx = compositing_context(image, false)?;
        converted_image = CGBitmapContextCreateImage(Some(&ctx))?;
        &*converted_image
    } else {
        image
    };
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

pub(crate) fn animated_gif_data(
    frames: &[(CFRetained<CGImage>, f64)],
) -> Result<CFRetained<CFMutableData>, String> {
    if frames.is_empty() {
        return Err("没有可编码的 GIF 帧".to_string());
    }
    // GIF stores a 16-bit delay in centiseconds. Quantize cumulative time so fractional
    // frame periods do not drift, and repeat an image when its hold exceeds 655.35 s.
    const MAX_DELAY: u64 = u16::MAX as u64;
    let mut timeline = 0.0;
    let mut written_ticks = 0u64;
    let mut count = 0usize;
    let mut timings = Vec::with_capacity(frames.len());
    for (_, secs) in frames {
        if !secs.is_finite() || *secs < 0.0 {
            return Err("无效的 GIF 帧时长".into());
        }
        timeline += secs * 100.0;
        let ticks = (timeline.round() as u64)
            .saturating_sub(written_ticks)
            .max(1);
        written_ticks = written_ticks.saturating_add(ticks);
        let parts = ticks.div_ceil(MAX_DELAY);
        count = count.checked_add(parts as usize).ok_or("GIF 帧数溢出")?;
        timings.push((ticks, parts));
    }
    let data = CFMutableData::new(None, 0).ok_or_else(|| "无法分配 GIF 缓冲区".to_string())?;
    let uti = CFString::from_str("com.compuserve.gif");
    let dest = unsafe { CGImageDestination::with_data(&data, &uti, count, None) }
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

        for ((img, _), (ticks, parts)) in frames.iter().zip(timings) {
            for i in 0..parts {
                let delay = ticks / parts + u64::from(i < ticks % parts);
                let d = CFNumber::new_f64(delay as f64 / 100.0);
                let f_keys = [
                    kCGImagePropertyGIFUnclampedDelayTime,
                    kCGImagePropertyGIFDelayTime,
                ];
                let f_vals = [&*d, &*d];
                let f_gif = CFDictionary::from_slices(&f_keys, &f_vals);
                let p_keys = [kCGImagePropertyGIFDictionary];
                let p_vals = [&*f_gif];
                let f_props = CFDictionary::from_slices(&p_keys, &p_vals);
                dest.add_image(img, Some(f_props.as_opaque()));
            }
        }

        if !dest.finalize() {
            return Err("GIF 编码 finalize 失败".to_string());
        }
    }

    Ok(data)
}

fn save_image(
    image: &CGImage,
    path: PathBuf,
    format: ExportImageFormat,
    quality: f64,
    mode: CommitMode,
) -> Result<PathBuf, String> {
    let bytes = encode_cgimage(image, format, quality).ok_or_else(|| {
        crate::core::settings::current_lang()
            .pick("图像编码失败", "Image encoding failed")
            .to_string()
    })?;
    let staged = StagedOutput::new(path)?;
    fs::write(staged.path(), bytes).map_err(|e| e.to_string())?;
    staged.commit(mode)
}

/// The user has chosen this exact destination in a save panel, including replacement consent.
pub fn save_cgimage_to_path(
    image: &CGImage,
    path: &Path,
    format: ExportImageFormat,
    quality: f64,
) -> Result<(), String> {
    save_image(image, path.to_owned(), format, quality, CommitMode::Replace).map(|_| ())
}

/// A drag promise must produce the exact file requested by its receiver without replacing it.
pub fn save_cgimage_to_new_path(
    image: &CGImage,
    path: &Path,
    format: ExportImageFormat,
    quality: f64,
) -> Result<(), String> {
    save_image(image, path.to_owned(), format, quality, CommitMode::Exact).map(|_| ())
}

pub fn save_timestamped_cgimage(
    image: &CGImage,
    dir: &Path,
    prefix: &str,
    format: ExportImageFormat,
    quality: f64,
) -> Result<PathBuf, String> {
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

fn write_file_url(pb: &NSPasteboard, path: &Path) -> Result<isize, String> {
    let failed = || {
        crate::core::settings::current_lang()
            .pick("无法复制文件", "Could not copy file")
            .to_owned()
    };
    let url = objc2_foundation::NSURL::from_file_path(path).ok_or_else(failed)?;
    let obj: &ProtocolObject<dyn NSPasteboardWriting> = ProtocolObject::from_ref(&*url);
    let arr = NSArray::from_slice(&[obj]);
    pb.clearContents();
    pb.writeObjects(&arr)
        .then(|| pb.changeCount())
        .ok_or_else(failed)
}

/// Copies an independently owned file URL to the general pasteboard.
pub(crate) fn copy_share_file(share: crate::platform::output::ShareFile) -> Result<(), String> {
    share.publish(|path| write_file_url(&NSPasteboard::generalPasteboard(), path))?;
    maintain_recording_files();
    Ok(())
}

/// Scan only Capo's managed recording directories. A pasteboard generation is sufficient
/// to retire our previous publication. Never fetch pasteboard items, data, or strings.
pub(crate) fn maintain_recording_files() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;
    static SCHEDULED: AtomicBool = AtomicBool::new(false);
    std::thread::spawn(|| {
        let shares_remain = objc2::rc::autoreleasepool(|_| {
            crate::platform::output::sweep_recordings(|| {
                NSPasteboard::generalPasteboard().changeCount()
            })
        });
        if shares_remain && !SCHEDULED.swap(true, Ordering::Relaxed) {
            let when = Duration::from_secs(12 * 60 * 60)
                .try_into()
                .expect("valid dispatch interval");
            if dispatch2::DispatchQueue::main()
                .after(when, || {
                    SCHEDULED.store(false, Ordering::Relaxed);
                    maintain_recording_files();
                })
                .is_err()
            {
                SCHEDULED.store(false, Ordering::Relaxed);
            }
        }
    });
}

#[cfg(test)]
mod recording_url_tests;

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

/// Keep the source dynamic range when ImageIO has an explicit decode policy.
/// The two CFString constants arrived together in macOS 14.
fn imageio_hdr_option() -> Option<(&'static CFString, &'static CFString)> {
    // SAFETY: ImageIO exports each symbol as a global CFStringRef. Its
    // process-lifetime framework owns both strings.
    unsafe {
        let request = libc::dlsym(libc::RTLD_DEFAULT, c"kCGImageSourceDecodeRequest".as_ptr());
        let hdr = libc::dlsym(libc::RTLD_DEFAULT, c"kCGImageSourceDecodeToHDR".as_ptr());
        Some((
            *request.cast::<&'static CFString>().as_ref()?,
            *hdr.cast::<&'static CFString>().as_ref()?,
        ))
    }
}

pub fn decode_cgimage_from_bytes(bytes: &[u8]) -> Option<CFRetained<CGImage>> {
    let cf_data = CFData::from_bytes(bytes);
    let source = unsafe { CGImageSource::with_data(&cf_data, None) }?;
    if unsafe { source.count() } == 0 {
        return None;
    }
    let yes: &CFType = CFBoolean::new(true);
    let mut keys = unsafe {
        vec![
            objc2_image_io::kCGImageSourceShouldCache,
            objc2_image_io::kCGImageSourceShouldCacheImmediately,
            objc2_image_io::kCGImageSourceShouldAllowFloat,
        ]
    };
    let mut vals = vec![yes; keys.len()];
    if let Some((request, hdr)) = imageio_hdr_option() {
        keys.push(request);
        vals.push(hdr);
    }
    let opts = CFDictionary::from_slices(&keys, &vals);
    unsafe { source.image_at_index(0, Some(opts.as_opaque())) }
}

/// Render a complete clipboard text card, or let the caller offer the original UTF-8 text.
pub fn render_text_card_cgimage(text: &str) -> Option<CFRetained<CGImage>> {
    const PAD: f64 = 18.0;
    const WIDTH: f64 = 520.0;
    const MAX_SIDE: f64 = 32_767.0;
    const MAX_PIXELS: f64 = 16.0 * 1024.0 * 1024.0;
    if text.len() > 1024 * 1024 {
        return None;
    }
    let layout = TextLayout::new(
        text,
        14.0,
        RgbaColor::rgba(0.95, 0.96, 0.98, 1.0),
        CGSize::new(WIDTH - 2.0 * PAD, MAX_SIDE - 2.0 * PAD),
        0.0,
    );
    let range = layout.manager.glyphRangeForTextContainer(&layout.container);
    let characters = unsafe {
        layout
            .manager
            .characterRangeForGlyphRange_actualGlyphRange(range, std::ptr::null_mut())
    };
    if characters.length != layout.storage.length() {
        return None;
    }
    let used = layout
        .manager
        .usedRectForTextContainer(&layout.container)
        .max();
    let width = (used.x.ceil() + 2.0 * PAD).clamp(160.0, WIDTH);
    let height = (used
        .y
        .max(layout.manager.extraLineFragmentUsedRect().max().y)
        .ceil()
        + 2.0 * PAD)
        .max(64.0);
    // Prefer Retina, then native resolution. Both paths keep the same lines and full text.
    let scale = [2.0, 1.0]
        .into_iter()
        .find(|s| height * s <= MAX_SIDE && width * height * s * s <= MAX_PIXELS)?;
    let (w, h) = ((width * scale) as usize, (height * scale) as usize);
    let color_space = display_p3_colorspace();
    let info = CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0;
    let ctx = unsafe {
        CGBitmapContextCreate(std::ptr::null_mut(), w, h, 8, 0, Some(&color_space), info)
    }?;
    CGContext::translate_ctm(Some(&ctx), 0.0, h as f64);
    CGContext::scale_ctm(Some(&ctx), scale, -scale);
    let bg = CGColor::new_srgb(0.11, 0.12, 0.15, 0.96);
    CGContext::set_fill_color_with_color(Some(&ctx), Some(&bg));
    CGContext::fill_rect(
        Some(&ctx),
        CGRect::new(CGPoint::ZERO, CGSize::new(width, height)),
    );
    layout.draw(&ctx, CGPoint::new(PAD, PAD));
    CGBitmapContextCreateImage(Some(&ctx))
}

/// Converts a `CGImage` to an `NSImage` sized in logical points.
pub fn cgimage_to_nsimage(cg: &CGImage, logical_size: CGSize) -> Retained<NSImage> {
    NSImage::initWithCGImage_size(NSImage::alloc(), cg, logical_size)
}

fn timestamped_stem(prefix: &str) -> String {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let now = unsafe { libc::time(std::ptr::null_mut()) };
    unsafe {
        libc::localtime_r(&now, &mut tm);
    }
    format!(
        "{prefix}_{:04}-{:02}-{:02}_{:02}-{:02}-{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    )
}

/// Suggest a filename without probing a volume that the user may never save to.
pub(crate) fn timestamped_filename(prefix: &str, ext: &str) -> String {
    format!("{}.{ext}", timestamped_stem(prefix))
}

pub fn timestamped_output_path(dir: &Path, prefix: &str, ext: &str) -> std::path::PathBuf {
    let stem = timestamped_stem(prefix);
    let mut candidate = dir.join(format!("{stem}.{ext}"));
    let mut suffix = 2u32;
    while candidate.exists() {
        candidate = dir.join(format!("{stem}_{suffix}.{ext}"));
        suffix += 1;
    }
    candidate
}

#[cfg(test)]
mod text_tests;
