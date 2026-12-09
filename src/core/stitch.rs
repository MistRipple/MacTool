//! Pure-Rust vertical scrolling screenshot stitcher.
//!
//! Key capabilities:
//! - Excludes right-edge scrollbar pixels during alignment so scrollbar motion never fools matching.
//! - Automatically detects static sticky header & sticky footer bands between consecutive frames
//!   so fixed web navbars / chat input bars never duplicate in the stitched long image.
//! - Fast 2-stage matching: 1D luminance row-signature coarse search + 2D strided RGB SAD verification.
//! - Safely clamps maximum stitched height to prevent runaway memory allocations.

use crate::core::pixel_ops::RgbaBuffer;

pub const MAX_STITCHED_HEIGHT: u32 = 32_768;
// The capture frame and exported CGImage need additional memory beside the stitched canvas.
const MAX_CANVAS_BYTES: usize = 128 * 1024 * 1024;

pub fn max_stitched_height(width: u32) -> u32 {
    (MAX_CANVAS_BYTES / (width.max(1) as usize * 4)).min(MAX_STITCHED_HEIGHT as usize) as u32
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StitchOutcome {
    /// First frame initialized the canvas.
    Initialized,
    /// Frame was identical or moved too little; ignored.
    NoMovement,
    /// Successfully appended `added_rows` new vertical pixels.
    Appended { added_rows: u32, total_height: u32 },
    /// Could not confidently align with previous frame (user scrolled too fast or switched content).
    AlignmentLost,
    /// Reached `MAX_STITCHED_HEIGHT`.
    HeightLimitReached,
}

#[derive(Debug, Clone)]
pub struct ScrollStitcher {
    width: u32,
    /// Accumulated stitched pixels (excluding the current trailing sticky footer until `finalize`).
    body_rows: Vec<u8>,
    body_height: u32,
    /// Last viewport accepted into the image, retained as the reference after an alignment loss.
    last_frame: Option<RgbaBuffer>,
    alignment_lost: bool,
    /// Detected sticky top header height (pixels from top of viewport that remain stationary).
    sticky_top: u32,
    /// Detected sticky bottom footer height (pixels from bottom of viewport that remain stationary).
    sticky_bottom: u32,
    /// Number of successful appends (used to lock sticky estimates after initial movement).
    appends: u32,
}

impl ScrollStitcher {
    pub fn new() -> Self {
        Self {
            width: 0,
            body_rows: Vec::new(),
            body_height: 0,
            last_frame: None,
            alignment_lost: false,
            sticky_top: 0,
            sticky_bottom: 0,
            appends: 0,
        }
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn total_height(&self) -> u32 {
        self.body_height + self.sticky_bottom
    }

    pub fn alignment_lost(&self) -> bool {
        self.alignment_lost
    }

    pub fn sticky_bands(&self) -> (u32, u32) {
        (self.sticky_top, self.sticky_bottom)
    }

    /// Feeds a new captured viewport frame (RGBA8, fixed dimensions) into the stitcher.
    pub fn push_frame(&mut self, frame: RgbaBuffer) -> StitchOutcome {
        let Some(prev) = self.last_frame.as_ref() else {
            if frame.width < 16 || frame.height < 16 {
                return StitchOutcome::NoMovement;
            }
            if frame.height > max_stitched_height(frame.width) { return StitchOutcome::HeightLimitReached; }
            self.width = frame.width;
            self.body_height = frame.height;
            self.body_rows = frame.data.clone();
            self.last_frame = Some(frame);
            return StitchOutcome::Initialized;
        };

        if frame.width != self.width || frame.height != prev.height {
            self.alignment_lost = true;
            return StitchOutcome::AlignmentLost;
        }

        let h = frame.height;
        let w = frame.width;
        let row_bytes = w as usize * 4;

        // Ignore right 24px (or 6% of width) where macOS scrollbars live.
        let sb_margin = ((w as f64 * 0.06).round() as u32).clamp(12, 28);
        let x_start = 4u32.min(w / 8);
        let x_end = w.saturating_sub(sb_margin).max(x_start + 8).min(w);

        // Quick check: did the middle content actually change?
        if frames_nearly_identical(prev, &frame, x_start, x_end, h / 6, (h * 5) / 6) {
            if self.alignment_lost {
                // A stationary middle region alone is insufficient proof the user scrolled back.
                let content = x_start as usize * 4..x_end as usize * 4;
                let returned_to_last_frame = prev.data.chunks_exact(row_bytes)
                    .zip(frame.data.chunks_exact(row_bytes))
                    .all(|(a, b)| a[content.clone()] == b[content.clone()]);
                if !returned_to_last_frame {
                    return StitchOutcome::AlignmentLost;
                }
                self.alignment_lost = false;
            }
            return StitchOutcome::NoMovement;
        }

        // Detect static sticky header & footer bands between `prev` and `frame`.
        let (obs_top, obs_bottom) = detect_sticky_bands(prev, &frame, x_start, x_end);

        // Keep sticky bands conservative (never exceed 40% of viewport height combined).
        let max_sticky = (h * 2) / 5;
        let cur_top = if self.appends == 0 {
            obs_top.min(max_sticky)
        } else {
            self.sticky_top.min(obs_top)
        };
        let cur_bottom = if self.appends == 0 {
            obs_bottom.min(max_sticky.saturating_sub(cur_top))
        } else {
            self.sticky_bottom.min(obs_bottom)
        };

        let content_top = cur_top;
        let content_bottom = h.saturating_sub(cur_bottom);
        if content_bottom <= content_top + 16 {
            return StitchOutcome::NoMovement;
        }

        let Some(shift) = find_vertical_down_shift(
            prev,
            &frame,
            x_start,
            x_end,
            content_top,
            content_bottom,
        ) else {
            self.alignment_lost = true;
            return StitchOutcome::AlignmentLost;
        };

        if shift == 0 {
            return StitchOutcome::NoMovement;
        }

        // On first confirmed append, trim the sticky footer from the initial frame stored in `body_rows`
        // so that it will only appear once at the very end when `finalize()` runs.
        if self.appends == 0 {
            self.sticky_top = cur_top;
            self.sticky_bottom = cur_bottom;
            if self.sticky_bottom > 0 && self.body_height > self.sticky_bottom {
                self.body_height -= self.sticky_bottom;
                self.body_rows.truncate(self.body_height as usize * row_bytes);
            }
        } else if cur_bottom < self.sticky_bottom {
            self.sticky_bottom = cur_bottom;
        }

        let new_start_row = content_bottom.saturating_sub(shift);
        let available_rows = content_bottom.saturating_sub(new_start_row);
        if available_rows == 0 {
            return StitchOutcome::NoMovement;
        }

        let max_body = max_stitched_height(w).saturating_sub(self.sticky_bottom);
        let allowed = max_body.saturating_sub(self.body_height);
        if allowed == 0 {
            return StitchOutcome::HeightLimitReached;
        }
        let to_append = available_rows.min(allowed);

        let src_start = new_start_row as usize * row_bytes;
        let src_end = (new_start_row + to_append) as usize * row_bytes;
        let needed = self.body_rows.len() + src_end - src_start;
        if needed > self.body_rows.capacity() {
            let capacity = needed.max(self.body_rows.capacity().saturating_mul(2)).min(max_body as usize * row_bytes);
            self.body_rows.reserve_exact(capacity - self.body_rows.len());
        }
        self.body_rows.extend_from_slice(&frame.data[src_start..src_end]);
        self.body_height += to_append;
        self.appends += 1;
        self.last_frame = Some(frame);
        self.alignment_lost = false;

        if self.body_height >= max_body {
            StitchOutcome::HeightLimitReached
        } else {
            StitchOutcome::Appended {
                added_rows: to_append,
                total_height: self.total_height(),
            }
        }
    }

    /// Produces a fast downsampled thumbnail directly from `body_rows` with ZERO full-image clone
    /// so live 5Hz scrolling previews allocate ~150 KB instead of tens of megabytes.
    pub fn build_thumbnail(&self, max_w: u32, max_h: u32) -> Option<RgbaBuffer> {
        if self.width == 0 || self.body_height == 0 || max_w == 0 || max_h == 0 {
            return None;
        }
        let scale = (max_w as f64 / self.width as f64)
            .min(max_h as f64 / self.body_height as f64)
            .min(1.0);
        let tw = ((self.width as f64 * scale).round() as u32).max(1);
        let th = ((self.body_height as f64 * scale).round() as u32).max(1);
        let mut out = RgbaBuffer::new(tw, th);
        let src_w = self.width as usize;
        for ty in 0..th {
            let sy = (((ty as f64 + 0.5) / th as f64) * self.body_height as f64)
                .floor()
                .clamp(0.0, (self.body_height - 1) as f64) as usize;
            let src_row = sy * src_w * 4;
            let dst_row = ty as usize * tw as usize * 4;
            for tx in 0..tw {
                let sx = (((tx as f64 + 0.5) / tw as f64) * self.width as f64)
                    .floor()
                    .clamp(0.0, (self.width - 1) as f64) as usize;
                let s = src_row + sx * 4;
                let d = dst_row + tx as usize * 4;
                out.data[d..d + 4].copy_from_slice(&self.body_rows[s..s + 4]);
            }
        }
        Some(out)
    }

    /// Produces the final stitched RGBA buffer (including the trailing sticky footer once).
    pub fn build_image(&self) -> Option<RgbaBuffer> {
        if self.width == 0 || self.body_height == 0 {
            return None;
        }
        let footer = self.footer();
        let mut out = Vec::with_capacity(self.body_rows.len() + footer.len());
        out.extend_from_slice(&self.body_rows);
        out.extend_from_slice(footer);
        RgbaBuffer::from_rgba(self.width, self.total_height(), out)
    }

    fn footer(&self) -> &[u8] {
        let Some(last) = &self.last_frame else { return &[]; };
        let start = (last.height - self.sticky_bottom) as usize * self.width as usize * 4;
        &last.data[start..]
    }

    /// Lend the completed canvas directly to the exporter. Keep the original body usable
    /// if image creation fails and the caller leaves the capture panel open for retry.
    pub fn with_image<T>(&mut self, export: impl FnOnce(&RgbaBuffer) -> Option<T>) -> Option<T> {
        if self.body_height == 0 { return None; }
        let mut pixels = std::mem::take(&mut self.body_rows);
        let body_len = pixels.len();
        let footer = self.footer();
        pixels.reserve_exact(footer.len());
        pixels.extend_from_slice(footer);
        let image = RgbaBuffer { width: self.width, height: self.total_height(), data: pixels };
        let result = export(&image);
        self.body_rows = image.data;
        self.body_rows.truncate(body_len);
        result
    }
}

impl Default for ScrollStitcher {
    fn default() -> Self {
        Self::new()
    }
}

fn row_sad(a: &RgbaBuffer, ay: u32, b: &RgbaBuffer, by: u32, x_start: u32, x_end: u32, step: u32) -> f64 {
    let a_row = ay as usize * a.width as usize * 4;
    let b_row = by as usize * b.width as usize * 4;
    let mut sum: u64 = 0;
    let mut count: u64 = 0;
    let mut x = x_start;
    while x < x_end {
        let off = x as usize * 4;
        let dr = a.data[a_row + off].abs_diff(b.data[b_row + off]) as u64;
        let dg = a.data[a_row + off + 1].abs_diff(b.data[b_row + off + 1]) as u64;
        let db = a.data[a_row + off + 2].abs_diff(b.data[b_row + off + 2]) as u64;
        sum += dr + dg + db;
        count += 3;
        x += step;
    }
    if count == 0 {
        0.0
    } else {
        sum as f64 / count as f64
    }
}

fn frames_nearly_identical(
    a: &RgbaBuffer,
    b: &RgbaBuffer,
    x_start: u32,
    x_end: u32,
    y_start: u32,
    y_end: u32,
) -> bool {
    let mut total = 0.0;
    let mut rows = 0u32;
    let mut y = y_start;
    while y < y_end {
        total += row_sad(a, y, b, y, x_start, x_end, 4);
        rows += 1;
        y += 4;
    }
    rows == 0 || (total / rows as f64) < 1.2
}

fn detect_sticky_bands(a: &RgbaBuffer, b: &RgbaBuffer, x_start: u32, x_end: u32) -> (u32, u32) {
    let h = a.height.min(b.height);
    let max_scan = (h * 2) / 5;

    let mut top = 0u32;
    while top < max_scan {
        if row_sad(a, top, b, top, x_start, x_end, 3) <= 2.2 {
            top += 1;
        } else {
            break;
        }
    }
    // Only treat as a real sticky header if at least 12px tall.
    if top < 12 {
        top = 0;
    }

    let mut bottom = 0u32;
    while bottom < max_scan {
        let y = h - 1 - bottom;
        if row_sad(a, y, b, y, x_start, x_end, 3) <= 2.2 {
            bottom += 1;
        } else {
            break;
        }
    }
    if bottom < 12 {
        bottom = 0;
    }

    (top, bottom)
}

/// Finds downward scroll displacement `dy > 0` where content in `prev[y + dy]` matches `next[y]`.
fn find_vertical_down_shift(
    prev: &RgbaBuffer,
    next: &RgbaBuffer,
    x_start: u32,
    x_end: u32,
    content_top: u32,
    content_bottom: u32,
) -> Option<u32> {
    let content_h = content_bottom.saturating_sub(content_top);
    if content_h < 24 {
        return None;
    }

    // Coarse 1D row-luminance signatures inside [content_top, content_bottom).
    let prev_sig = build_row_signatures(prev, x_start, x_end, content_top, content_bottom);
    let next_sig = build_row_signatures(next, x_start, x_end, content_top, content_bottom);

    let min_overlap = (content_h / 5).max(16);
    let max_shift = content_h.saturating_sub(min_overlap);
    if max_shift < 2 {
        return None;
    }

    // Coarse pass: evaluate top candidate shifts via 1D signature L1 distance.
    let mut candidates: Vec<(u32, f64)> = Vec::with_capacity(max_shift as usize);
    for dy in 1..=max_shift {
        let overlap = (content_h - dy) as usize;
        let sample_step = (overlap / 40).max(1);
        let mut diff = 0.0;
        let mut n = 0u32;
        let mut i = 0usize;
        while i < overlap {
            diff += (prev_sig[i + dy as usize] - next_sig[i]).abs();
            n += 1;
            i += sample_step;
        }
        candidates.push((dy, diff / n.max(1) as f64));
    }
    candidates.sort_by(|a, b| a.1.total_cmp(&b.1));

    // Fine 2D verification on top 12 coarse candidates (and their ±1 neighbors).
    let mut best_dy: Option<u32> = None;
    let mut best_err = f64::INFINITY;
    let mut tested = Vec::with_capacity(36);

    for &(cand_dy, _) in candidates.iter().take(12) {
        for delta in [-1i32, 0, 1] {
            let dy_i = cand_dy as i32 + delta;
            if dy_i < 1 || dy_i > max_shift as i32 {
                continue;
            }
            let dy = dy_i as u32;
            if tested.contains(&dy) {
                continue;
            }
            tested.push(dy);

            let overlap = content_h - dy;
            let row_step = (overlap / 32).max(1);
            let mut sum_err = 0.0;
            let mut count = 0u32;
            let mut i = 0u32;
            while i < overlap {
                sum_err += row_sad(
                    prev,
                    content_top + i + dy,
                    next,
                    content_top + i,
                    x_start,
                    x_end,
                    3,
                );
                count += 1;
                i += row_step;
            }
            let avg_err = sum_err / count.max(1) as f64;
            if avg_err < best_err {
                best_err = avg_err;
                best_dy = Some(dy);
            }
        }
    }

    // Reject weak/false matches (threshold ~9.5 out of 255 average channel diff).
    if best_err <= 9.5 {
        best_dy
    } else {
        None
    }
}

fn build_row_signatures(
    buf: &RgbaBuffer,
    x_start: u32,
    x_end: u32,
    y_start: u32,
    y_end: u32,
) -> Vec<f64> {
    let mut out = Vec::with_capacity((y_end - y_start) as usize);
    for y in y_start..y_end {
        let row = y as usize * buf.width as usize * 4;
        let mut acc = 0.0;
        let mut cnt = 0u32;
        let mut x = x_start;
        while x < x_end {
            let i = row + x as usize * 4;
            // Weighted luminance with slight position hash to distinguish mirrored rows.
            let lum = 0.299 * buf.data[i] as f64
                + 0.587 * buf.data[i + 1] as f64
                + 0.114 * buf.data[i + 2] as f64;
            acc += lum;
            cnt += 1;
            x += 4;
        }
        out.push(acc / cnt.max(1) as f64);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a synthetic tall webpage with rich non-repeating bands, plus optional sticky header & footer.
    fn make_synthetic_page(w: u32, total_content_h: u32) -> RgbaBuffer {
        let mut buf = RgbaBuffer::new(w, total_content_h);
        for y in 0..total_content_h {
            // Unique color/texture pattern per row so alignment is unambiguous.
            let band = y / 12;
            for x in 0..w {
                let i = (y * w + x) as usize * 4;
                let r = ((y * 7 + x * 3 + band * 29) % 251) as u8;
                let g = ((y * 13 + x * 5 + (band * band) % 199) % 241) as u8;
                let b = ((y * 19 + x * 11 + band * 43) % 233) as u8;
                buf.data[i] = r;
                buf.data[i + 1] = g;
                buf.data[i + 2] = b;
                buf.data[i + 3] = 255;
            }
        }
        buf
    }

    fn render_viewport(
        page: &RgbaBuffer,
        scroll_y: u32,
        vp_h: u32,
        sticky_top: u32,
        sticky_bottom: u32,
    ) -> RgbaBuffer {
        let w = page.width;
        let mut vp = RgbaBuffer::new(w, vp_h);
        let row_bytes = w as usize * 4;
        let content_h = vp_h - sticky_top - sticky_bottom;

        // Draw fixed dark-blue sticky header
        for y in 0..sticky_top {
            for x in 0..w {
                let i = (y * w + x) as usize * 4;
                vp.data[i] = 24;
                vp.data[i + 1] = 36;
                vp.data[i + 2] = 64;
                vp.data[i + 3] = 255;
            }
        }
        // Copy scrolling body slice
        for row in 0..content_h {
            let src_y = scroll_y + row;
            let dst_y = sticky_top + row;
            let s = src_y as usize * row_bytes;
            let d = dst_y as usize * row_bytes;
            vp.data[d..d + row_bytes].copy_from_slice(&page.data[s..s + row_bytes]);
        }
        // Draw fixed dark-gray sticky footer
        for row in 0..sticky_bottom {
            let y = vp_h - sticky_bottom + row;
            for x in 0..w {
                let i = (y * w + x) as usize * 4;
                vp.data[i] = 42;
                vp.data[i + 1] = 42;
                vp.data[i + 2] = 48;
                vp.data[i + 3] = 255;
            }
        }
        vp
    }

    #[test]
    fn canvas_limit_accounts_for_pixel_width() {
        assert_eq!(max_stitched_height(320), MAX_STITCHED_HEIGHT);
        assert_eq!(max_stitched_height(4096), 8192);
        assert!(max_stitched_height(6016) as usize * 6016 * 4 <= MAX_CANVAS_BYTES);
    }

    #[test]
    fn jump_keeps_partial_image_until_last_viewport_or_overlap_returns() {
        let page = make_synthetic_page(120, 800);
        let frame = |y| render_viewport(&page, y, 200, 0, 0);
        let mut st = ScrollStitcher::new();
        st.push_frame(frame(0));
        assert_eq!(st.push_frame(frame(320)), StitchOutcome::AlignmentLost);
        assert_eq!(st.build_thumbnail(240, 240).unwrap().data, frame(0).data);
        st.push_frame(frame(50));
        let valid = st.build_image().unwrap();
        assert_eq!(valid.height, 250);

        for y in [320, 320, 410] {
            assert_eq!(st.push_frame(frame(y)), StitchOutcome::AlignmentLost);
            assert!(st.alignment_lost());
            assert_eq!(st.build_image().unwrap().data, valid.data);
        }
        // A matching middle band with different page edges must not clear the warning.
        let mut near_match = frame(50);
        near_match.data[..120 * 4].fill(255);
        assert_eq!(st.push_frame(near_match), StitchOutcome::AlignmentLost);
        assert!(st.alignment_lost());

        assert_eq!(st.push_frame(frame(50)), StitchOutcome::NoMovement);
        assert!(!st.alignment_lost());
        assert_eq!(st.total_height(), 250);
        assert_eq!(st.push_frame(frame(400)), StitchOutcome::AlignmentLost);
        assert!(st.alignment_lost());
        assert_eq!(st.push_frame(frame(85)), StitchOutcome::Appended {
            added_rows: 35, total_height: 285,
        });
        assert!(!st.alignment_lost());
        assert_eq!(st.build_image().unwrap().data, page.data[..285 * 120 * 4]);
    }

    #[test]
    fn stitches_scrolling_frames_and_deduplicates_sticky_header_and_footer() {
        let page = make_synthetic_page(200, 600);
        let vp_h = 200;
        let sticky_top = 24;
        let sticky_bottom = 20;

        let mut stitcher = ScrollStitcher::new();
        assert_eq!(
            stitcher.push_frame(render_viewport(&page, 0, vp_h, sticky_top, sticky_bottom)),
            StitchOutcome::Initialized
        );
        // Duplicate frame -> NoMovement
        assert_eq!(
            stitcher.push_frame(render_viewport(&page, 0, vp_h, sticky_top, sticky_bottom)),
            StitchOutcome::NoMovement
        );
        // Scroll down by 60px
        assert_eq!(
            stitcher.push_frame(render_viewport(&page, 60, vp_h, sticky_top, sticky_bottom)),
            StitchOutcome::Appended {
                added_rows: 60,
                total_height: 260,
            }
        );
        // Scroll down another 75px (scroll_y = 135)
        assert_eq!(
            stitcher.push_frame(render_viewport(&page, 135, vp_h, sticky_top, sticky_bottom)),
            StitchOutcome::Appended {
                added_rows: 75,
                total_height: 335,
            }
        );

        assert_eq!(stitcher.sticky_bands(), (sticky_top, sticky_bottom));
        let stitched = stitcher.build_image().unwrap();
        assert!(stitcher.with_image::<()>(|_| None).is_none());
        assert_eq!(stitcher.with_image(|image| Some(image.data.clone())).unwrap(), stitched.data);
        assert_eq!(stitched.width, 200);
        assert_eq!(stitched.height, 335);

        let thumb = stitcher.build_thumbnail(100, 100).unwrap();
        assert!(thumb.width <= 100 && thumb.height <= 100 && thumb.width > 0 && thumb.height > 0);

        // Verify top sticky header is preserved at y=0, body is continuous, and footer appears at the bottom.
        assert_eq!(stitched.get_rgb(50, 5), crate::core::pixel_ops::Rgb8::new(24, 36, 64));
        assert_eq!(stitched.get_rgb(50, 330), crate::core::pixel_ops::Rgb8::new(42, 42, 48));
        // Check pixel inside appended region matches original page at exact offset
        assert_eq!(
            stitched.get_rgb(80, (sticky_top + 180) as i32),
            page.get_rgb(80, 180)
        );
    }
}
