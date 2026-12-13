//! Pure-Rust pixel operations: block mosaic, 3-pass separable Gaussian box blur (zero CoreImage/Metal),
//! 15x15 loupe sampling, and HEX / RGB / Display P3 / HSL color formatting.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorFormat {
    Hex,
    Rgb,
    DisplayP3,
    Hsl,
}

impl ColorFormat {
    pub fn next(self) -> Self {
        match self {
            Self::Hex => Self::Rgb,
            Self::Rgb => Self::DisplayP3,
            Self::DisplayP3 => Self::Hsl,
            Self::Hsl => Self::Hex,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Hex => "HEX",
            Self::Rgb => "RGB",
            Self::DisplayP3 => "P3",
            Self::Hsl => "HSL",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb8 {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb8 {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    pub fn format(self, fmt: ColorFormat) -> String {
        match fmt {
            ColorFormat::Hex => format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b),
            ColorFormat::Rgb => format!("rgb({}, {}, {})", self.r, self.g, self.b),
            ColorFormat::DisplayP3 => format!(
                "color(display-p3 {:.3} {:.3} {:.3})",
                self.r as f64 / 255.0,
                self.g as f64 / 255.0,
                self.b as f64 / 255.0
            ),
            ColorFormat::Hsl => {
                let (h, s, l) = self.to_hsl();
                format!("hsl({h}, {s}%, {l}%)")
            }
        }
    }

    pub fn to_hsl(self) -> (u16, u8, u8) {
        let r = self.r as f64 / 255.0;
        let g = self.g as f64 / 255.0;
        let b = self.b as f64 / 255.0;
        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        let l = (max + min) * 0.5;
        let d = max - min;
        if d <= 1e-6 {
            return (0, 0, (l * 100.0).round() as u8);
        }
        let s = if l > 0.5 {
            d / (2.0 - max - min)
        } else {
            d / (max + min)
        };
        let mut h = if (max - r).abs() <= 1e-6 {
            (g - b) / d + if g < b { 6.0 } else { 0.0 }
        } else if (max - g).abs() <= 1e-6 {
            (b - r) / d + 2.0
        } else {
            (r - g) / d + 4.0
        };
        h *= 60.0;
        (
            (h.round() as u16) % 360,
            (s * 100.0).round() as u8,
            (l * 100.0).round() as u8,
        )
    }

    /// Relative luminance (0..=1) for selecting light/dark contrast text over a swatch.
    pub fn luminance(self) -> f64 {
        (0.2126 * self.r as f64 + 0.7152 * self.g as f64 + 0.0722 * self.b as f64) / 255.0
    }
}

/// Tightly packed, top-to-bottom RGBA samples. Quartz can lend its bitmap storage
/// directly to the filters between vector draws.
#[derive(Debug, Clone)]
pub struct RgbaRaster<D> {
    pub width: u32,
    pub height: u32,
    pub data: D,
}

pub type RgbaBuffer = RgbaRaster<Vec<u8>>;

pub trait PixelChannel: Copy + Default + Into<u64> {
    fn from_average(value: u64) -> Self;
}

impl PixelChannel for u8 {
    fn from_average(value: u64) -> Self {
        value as u8
    }
}

impl PixelChannel for u16 {
    fn from_average(value: u64) -> Self {
        value as u16
    }
}

impl RgbaBuffer {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            data: vec![0u8; (width as usize) * (height as usize) * 4],
        }
    }

    pub fn from_rgba(width: u32, height: u32, data: Vec<u8>) -> Option<Self> {
        let expected = (width as usize)
            .checked_mul(height as usize)?
            .checked_mul(4)?;
        if data.len() != expected {
            return None;
        }
        Some(Self {
            width,
            height,
            data,
        })
    }

    pub fn get_rgb(&self, x: i32, y: i32) -> Rgb8 {
        if self.width == 0 || self.height == 0 {
            return Rgb8::new(0, 0, 0);
        }
        let cx = x.clamp(0, self.width as i32 - 1) as usize;
        let cy = y.clamp(0, self.height as i32 - 1) as usize;
        let idx = (cy * self.width as usize + cx) * 4;
        Rgb8::new(self.data[idx], self.data[idx + 1], self.data[idx + 2])
    }

    /// Extracts a `grid_size x grid_size` RGBA pixel patch centered at `(cx, cy)` for the color loupe.
    pub fn sample_loupe_patch(&self, cx: i32, cy: i32, grid_size: usize) -> Vec<u8> {
        let half = (grid_size / 2) as i32;
        let mut out = vec![0u8; grid_size * grid_size * 4];
        for row in 0..grid_size {
            let sy = cy - half + row as i32;
            for col in 0..grid_size {
                let sx = cx - half + col as i32;
                let dst = (row * grid_size + col) * 4;
                if sx >= 0 && sy >= 0 && (sx as u32) < self.width && (sy as u32) < self.height {
                    let src = (sy as usize * self.width as usize + sx as usize) * 4;
                    out[dst..dst + 4].copy_from_slice(&self.data[src..src + 4]);
                } else {
                    out[dst] = 28;
                    out[dst + 1] = 28;
                    out[dst + 2] = 32;
                    out[dst + 3] = 255;
                }
            }
        }
        out
    }
}

impl<T: PixelChannel, D: std::ops::Deref<Target = [T]>> RgbaRaster<D> {
    /// Crops a sub-region `[x, x+w) x [y, y+h)` clamped to buffer bounds.
    pub fn crop(&self, x: u32, y: u32, w: u32, h: u32) -> RgbaRaster<Vec<T>> {
        let x0 = x.min(self.width);
        let y0 = y.min(self.height);
        let cw = w.min(self.width.saturating_sub(x0));
        let ch = h.min(self.height.saturating_sub(y0));
        let mut out = RgbaRaster {
            width: cw,
            height: ch,
            data: vec![T::default(); cw as usize * ch as usize * 4],
        };
        let src_stride = self.width as usize * 4;
        let dst_stride = cw as usize * 4;
        for row in 0..ch as usize {
            let s_off = (y0 as usize + row) * src_stride + x0 as usize * 4;
            let d_off = row * dst_stride;
            out.data[d_off..d_off + dst_stride]
                .copy_from_slice(&self.data[s_off..s_off + dst_stride]);
        }
        out
    }
}

/// Applies block mosaic in-place on `buf` within `[rx, rx+rw) x [ry, ry+rh)`.
pub fn apply_mosaic_rect<T: PixelChannel>(
    buf: &mut RgbaRaster<impl std::ops::DerefMut<Target = [T]>>,
    rx: u32,
    ry: u32,
    rw: u32,
    rh: u32,
    block_size: u32,
) {
    let bs = block_size.max(2);
    let x_start = rx.min(buf.width);
    let y_start = ry.min(buf.height);
    let x_end = rx.saturating_add(rw).min(buf.width);
    let y_end = ry.saturating_add(rh).min(buf.height);
    if x_start >= x_end || y_start >= y_end {
        return;
    }

    let stride = buf.width as usize;
    let mut by = y_start;
    while by < y_end {
        let by_end = (by + bs).min(y_end);
        let mut bx = x_start;
        while bx < x_end {
            let bx_end = (bx + bs).min(x_end);
            let mut sum_r: u64 = 0;
            let mut sum_g: u64 = 0;
            let mut sum_b: u64 = 0;
            let mut sum_a: u64 = 0;
            let mut count: u64 = 0;

            for y in by..by_end {
                let row = y as usize * stride;
                for x in bx..bx_end {
                    let i = (row + x as usize) * 4;
                    sum_r += buf.data[i].into();
                    sum_g += buf.data[i + 1].into();
                    sum_b += buf.data[i + 2].into();
                    sum_a += buf.data[i + 3].into();
                    count += 1;
                }
            }
            if count > 0 {
                let r = T::from_average(sum_r / count);
                let g = T::from_average(sum_g / count);
                let b = T::from_average(sum_b / count);
                let a = T::from_average(sum_a / count);
                for y in by..by_end {
                    let row = y as usize * stride;
                    for x in bx..bx_end {
                        let i = (row + x as usize) * 4;
                        buf.data[i] = r;
                        buf.data[i + 1] = g;
                        buf.data[i + 2] = b;
                        buf.data[i + 3] = a;
                    }
                }
            }
            bx = bx_end;
        }
        by = by_end;
    }
}

/// Applies a fast 3-pass separable box blur (approximates Gaussian blur) in-place on the sub-rectangle.
pub fn apply_gaussian_blur_rect<T: PixelChannel>(
    buf: &mut RgbaRaster<impl std::ops::DerefMut<Target = [T]>>,
    rx: u32,
    ry: u32,
    rw: u32,
    rh: u32,
    radius: u32,
) {
    let x_start = rx.min(buf.width);
    let y_start = ry.min(buf.height);
    let x_end = rx.saturating_add(rw).min(buf.width);
    let y_end = ry.saturating_add(rh).min(buf.height);
    let cw = (x_end - x_start) as usize;
    let ch = (y_end - y_start) as usize;
    if cw < 2 || ch < 2 || radius == 0 {
        return;
    }

    let r = (radius as usize).min(cw.max(ch) / 2).max(1);
    let mut patch = buf.crop(x_start, y_start, cw as u32, ch as u32).data;
    let mut tmp = vec![T::default(); patch.len()];

    for _ in 0..3 {
        box_blur_horizontal(&patch, &mut tmp, cw, ch, r);
        box_blur_vertical(&tmp, &mut patch, cw, ch, r);
    }

    let stride = buf.width as usize * 4;
    let patch_stride = cw * 4;
    for row in 0..ch {
        let dst = (y_start as usize + row) * stride + x_start as usize * 4;
        let src = row * patch_stride;
        buf.data[dst..dst + patch_stride].copy_from_slice(&patch[src..src + patch_stride]);
    }
}

fn box_blur_horizontal<T: PixelChannel>(src: &[T], dst: &mut [T], w: usize, h: usize, r: usize) {
    let win = (2 * r + 1) as u64;
    for y in 0..h {
        let row_off = y * w * 4;
        let mut acc = [0u64; 4];
        for k in -(r as isize)..=(r as isize) {
            let sx = k.clamp(0, (w - 1) as isize) as usize;
            let i = row_off + sx * 4;
            for c in 0..4 {
                acc[c] += src[i + c].into();
            }
        }
        for x in 0..w {
            let out_i = row_off + x * 4;
            for c in 0..4 {
                dst[out_i + c] = T::from_average(acc[c] / win);
            }
            let remove_x = (x as isize - r as isize).clamp(0, (w - 1) as isize) as usize;
            let add_x = (x as isize + r as isize + 1).clamp(0, (w - 1) as isize) as usize;
            let rem_i = row_off + remove_x * 4;
            let add_i = row_off + add_x * 4;
            for c in 0..4 {
                acc[c] = acc[c] + src[add_i + c].into() - src[rem_i + c].into();
            }
        }
    }
}

fn box_blur_vertical<T: PixelChannel>(src: &[T], dst: &mut [T], w: usize, h: usize, r: usize) {
    let win = (2 * r + 1) as u64;
    let stride = w * 4;
    for x in 0..w {
        let x_off = x * 4;
        let mut acc = [0u64; 4];
        for k in -(r as isize)..=(r as isize) {
            let sy = k.clamp(0, (h - 1) as isize) as usize;
            let i = sy * stride + x_off;
            for c in 0..4 {
                acc[c] += src[i + c].into();
            }
        }
        for y in 0..h {
            let out_i = y * stride + x_off;
            for c in 0..4 {
                dst[out_i + c] = T::from_average(acc[c] / win);
            }
            let remove_y = (y as isize - r as isize).clamp(0, (h - 1) as isize) as usize;
            let add_y = (y as isize + r as isize + 1).clamp(0, (h - 1) as isize) as usize;
            let rem_i = remove_y * stride + x_off;
            let add_i = add_y * stride + x_off;
            for c in 0..4 {
                acc[c] = acc[c] + src[add_i + c].into() - src[rem_i + c].into();
            }
        }
    }
}

/// Applies mosaic or blur only inside circular brush points along a freehand path.
pub fn apply_redact_brush<T: PixelChannel>(
    buf: &mut RgbaRaster<impl std::ops::DerefMut<Target = [T]>>,
    points_px: &[(f64, f64)],
    radius_px: f64,
    is_blur: bool,
    intensity: u32,
) {
    if points_px.is_empty() || buf.width == 0 || buf.height == 0 {
        return;
    }
    let r = radius_px.max(4.0);
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for &(px, py) in points_px {
        min_x = min_x.min(px - r);
        min_y = min_y.min(py - r);
        max_x = max_x.max(px + r);
        max_y = max_y.max(py + r);
    }
    let rx = min_x.floor().max(0.0) as u32;
    let ry = min_y.floor().max(0.0) as u32;
    let x2 = (max_x.ceil().max(0.0) as u32).min(buf.width);
    let y2 = (max_y.ceil().max(0.0) as u32).min(buf.height);
    if rx >= x2 || ry >= y2 {
        return;
    }
    let rw = x2 - rx;
    let rh = y2 - ry;

    let mut filtered = buf.crop(rx, ry, rw, rh);
    if is_blur {
        apply_gaussian_blur_rect(&mut filtered, 0, 0, rw, rh, intensity.max(4));
    } else {
        apply_mosaic_rect(&mut filtered, 0, 0, rw, rh, intensity.max(6));
    }

    let r2 = r * r;
    // Sweep a round brush continuously between input events, including isolated dabs.
    let mut start = points_px[0];
    for &end in points_px {
        let (dx, dy) = (end.0 - start.0, end.1 - start.1);
        let length_squared = dx * dx + dy * dy;
        let top = (start.1.min(end.1) - r).floor() as u32;
        let bottom = (start.1.max(end.1) + r).ceil() as u32;
        for y in top.max(ry)..bottom.min(y2) {
            let py = y as f64 + 0.5;
            // Only this part of the segment can reach the current pixel row.
            let (xa, xb) = if dy == 0.0 {
                (start.0, end.0)
            } else {
                let at_y = |probe_y: f64| start.0 + dx * ((probe_y - start.1) / dy).clamp(0.0, 1.0);
                (at_y(py - r), at_y(py + r))
            };
            let left = (xa.min(xb) - r).floor() as u32;
            let right = (xa.max(xb) + r).ceil() as u32;
            for x in left.max(rx)..right.min(x2) {
                let px = x as f64 + 0.5;
                let t = if length_squared > 0.0 {
                    (((px - start.0) * dx + (py - start.1) * dy) / length_squared).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let ex = px - (start.0 + t * dx);
                let ey = py - (start.1 + t * dy);
                if ex * ex + ey * ey <= r2 {
                    let dst = (y as usize * buf.width as usize + x as usize) * 4;
                    let src = ((y - ry) as usize * rw as usize + (x - rx) as usize) * 4;
                    buf.data[dst..dst + 4].copy_from_slice(&filtered.data[src..src + 4]);
                }
            }
        }
        start = end;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_formatting_outputs_all_formats() {
        let c = Rgb8::new(255, 128, 0);
        assert_eq!(c.format(ColorFormat::Hex), "#FF8000");
        assert_eq!(c.format(ColorFormat::Rgb), "rgb(255, 128, 0)");
        assert!(
            c.format(ColorFormat::DisplayP3)
                .starts_with("color(display-p3 1.000")
        );
        assert_eq!(c.format(ColorFormat::Hsl), "hsl(30, 100%, 50%)");
    }

    #[test]
    fn mosaic_and_blur_preserve_dimensions_and_smooth_checkerboard() {
        let mut buf = RgbaBuffer::new(32, 32);
        for y in 0..32 {
            for x in 0..32 {
                let v = if (x + y) % 2 == 0 { 255 } else { 0 };
                let i = (y * 32 + x) * 4;
                buf.data[i] = v;
                buf.data[i + 1] = v;
                buf.data[i + 2] = v;
                buf.data[i + 3] = 255;
            }
        }
        let mut mosaic = buf.clone();
        apply_mosaic_rect(&mut mosaic, 0, 0, 32, 32, 8);
        // Every pixel inside the 8x8 block should average ~127
        assert!((mosaic.data[0] as i32 - 127).abs() <= 1);
        assert_eq!(mosaic.data[0], mosaic.data[4]);

        let mut blur = buf;
        apply_gaussian_blur_rect(&mut blur, 0, 0, 32, 32, 4);
        let center_idx = (16 * 32 + 16) * 4;
        assert!((blur.data[center_idx] as i32 - 127).abs() <= 4);
    }
}
