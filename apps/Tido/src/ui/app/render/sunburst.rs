//! Native AppKit DaisyDisk-style concentric Sunburst + synchronized ranked list + live hover dock.
use super::*;
use crate::core::space::SubChild;
use objc2::AnyThread;

const MAX_TOP_SLICES: usize = 12;
const MAX_RANK_ROWS: usize = 60;
const RANK_ROW_H: f64 = 48.0;

// Restrained macOS mineral palette (H degrees, S fraction) harmonized with MistRipple's
// quiet chrome: Mist Blue, Sea-Glass Teal, Slate Periwinkle, Sage, Warm Sand, Dusty Rose,
// Soft Mauve, and Mineral Pewter. Low saturation avoids neon glare in both Light & Dark modes.
const PALETTE: [(f64, f64); 8] = [
    (213.0, 0.56),
    (191.0, 0.42),
    (234.0, 0.42),
    (156.0, 0.36),
    (34.0, 0.50),
    (352.0, 0.40),
    (274.0, 0.34),
    (208.0, 0.24),
];

fn hsl_to_rgb(h: f64, s: f64, l: f64) -> (f64, f64, f64) {
    let h = h.rem_euclid(360.0) / 360.0;
    let s = s.clamp(0.0, 1.0);
    let l = l.clamp(0.0, 1.0);
    if s <= 1e-6 {
        return (l, l, l);
    }
    let q = if l < 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let p = 2.0 * l - q;
    let hue2rgb = |mut t: f64| -> f64 {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    (hue2rgb(h + 1.0 / 3.0), hue2rgb(h), hue2rgb(h - 1.0 / 3.0))
}

fn slice_color(
    hue: f64,
    sat: f64,
    depth: usize,
    is_others: bool,
    dark: bool,
    alpha_scale: f64,
    boost: bool,
) -> Retained<NSColor> {
    let (h, mut s, mut l, base_a) = if is_others {
        (214.0, 0.08, if dark { 0.38 } else { 0.74 }, 0.54)
    } else {
        let s_base = if dark { sat * 0.88 } else { sat };
        let s = (s_base - depth as f64 * 0.06).max(0.20);
        let l = if dark {
            (0.49 - depth as f64 * 0.065).max(0.32)
        } else {
            (0.58 + depth as f64 * 0.105).min(0.81)
        };
        let a = match depth {
            0 => 0.88,
            1 => 0.76,
            _ => 0.62,
        };
        (hue, s, l, a)
    };
    if boost {
        s = (s + 0.08).min(0.72);
        l = if dark {
            (l + 0.06).min(0.68)
        } else {
            (l - 0.05).max(0.40)
        };
    }
    let (r, g, b) = hsl_to_rgb(h, s, l);
    NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, (base_a * alpha_scale).clamp(0.0, 1.0))
}

fn swatch_rgb(hue: f64, sat: f64, is_others: bool, dark: bool) -> (f64, f64, f64) {
    if is_others {
        hsl_to_rgb(214.0, 0.08, if dark { 0.48 } else { 0.62 })
    } else {
        hsl_to_rgb(
            hue,
            if dark { sat * 0.90 } else { sat },
            if dark { 0.54 } else { 0.56 },
        )
    }
}

fn fmt_pct(bytes: u64, total: u64) -> String {
    let p = if total == 0 {
        0.0
    } else {
        (bytes as f64 / total as f64) * 100.0
    };
    if p > 0.0 && p < 0.1 {
        "< 0.1%".into()
    } else {
        format!("{p:.1}%")
    }
}

fn folder_display_name(s: &State, l: Lang) -> String {
    let p = s.path();
    if p == s.scope.home {
        l.t("主目录", "Home").into()
    } else {
        p.file_name()
            .unwrap_or(p.as_os_str())
            .to_string_lossy()
            .into_owned()
    }
}

#[derive(Clone, Debug)]
pub(in crate::ui::app) enum SunburstAction {
    EnterRow(usize),
    EnterChain(Vec<u32>),
    RevealPath(PathBuf),
    ToggleList,
    Back,
}

#[derive(Clone, Debug)]
struct ArcSlice {
    depth: usize,
    top_key: usize,
    start_deg: f64,
    end_deg: f64,
    hue: f64,
    sat: f64,
    is_others: bool,
    name: String,
    rel_path: String,
    bytes: u64,
    is_dir: bool,
    action: SunburstAction,
}

#[derive(Clone, Debug)]
struct RankItem {
    top_key: usize,
    hue: f64,
    sat: f64,
    is_others: bool,
    name: String,
    bytes: u64,
    is_dir: bool,
    action: SunburstAction,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui::app) enum HitTarget {
    None,
    Center,
    Arc(usize),
}

#[derive(Clone, Copy, Debug)]
struct RingMetrics {
    cx: f64,
    cy: f64,
    hub_r: f64,
    rings: [(f64, f64); 3],
    max_depth: usize,
}

impl RingMetrics {
    fn from_bounds(bounds: CGRect, max_depth: usize) -> Self {
        let cx = bounds.size.width * 0.5;
        let cy = bounds.size.height * 0.5;
        let r_max = (bounds.size.width.min(bounds.size.height) * 0.5 - 14.0).clamp(92.0, 174.0);
        let depth = max_depth.min(2);
        let (hub_r, rings) = match depth {
            0 => {
                let hub = (r_max * 0.44).max(48.0);
                let r0 = (hub + 6.0, r_max * 0.88);
                (hub, [r0, (0.0, 0.0), (0.0, 0.0)])
            }
            1 => {
                let hub = (r_max * 0.39).max(46.0);
                let r0_out = r_max * 0.72;
                let r0 = (hub + 5.0, r0_out);
                let r1 = (r0_out + 4.0, r_max * 0.96);
                (hub, [r0, r1, (0.0, 0.0)])
            }
            _ => {
                let hub = (r_max * 0.37).max(46.0);
                let r0_out = r_max * 0.64;
                let r1_out = r_max * 0.84;
                (
                    hub,
                    [
                        (hub + 5.0, r0_out),
                        (r0_out + 3.5, r1_out),
                        (r1_out + 3.0, r_max),
                    ],
                )
            }
        };
        Self {
            cx,
            cy,
            hub_r,
            rings,
            max_depth: depth,
        }
    }

    fn hit_test(&self, pt: CGPoint, slices: &[ArcSlice]) -> HitTarget {
        let dx = pt.x - self.cx;
        let dy = pt.y - self.cy;
        let dist = dx.hypot(dy);
        if dist <= self.hub_r {
            return HitTarget::Center;
        }
        let Some(depth) = self.rings[..=self.max_depth]
            .iter()
            .position(|&(r_in, r_out)| r_out > r_in && dist >= r_in && dist <= r_out + 2.5)
        else {
            return HitTarget::None;
        };
        let deg = (dy.atan2(dx).to_degrees() + 90.0).rem_euclid(360.0);
        for (idx, slice) in slices.iter().enumerate() {
            if slice.depth == depth && deg >= slice.start_deg && deg <= slice.end_deg {
                return HitTarget::Arc(idx);
            }
        }
        HitTarget::None
    }
}

fn annular_path(
    cx: f64,
    cy: f64,
    r_in: f64,
    r_out: f64,
    a0: f64,
    a1: f64,
) -> Retained<NSBezierPath> {
    let path = NSBezierPath::bezierPath();
    let center = CGPoint::new(cx, cy);
    if (a1 - a0) >= 359.75 {
        path.appendBezierPathWithArcWithCenter_radius_startAngle_endAngle_clockwise(
            center, r_out, -90.0, 270.0, false,
        );
        path.closePath();
        path.moveToPoint(CGPoint::new(cx, cy - r_in));
        path.appendBezierPathWithArcWithCenter_radius_startAngle_endAngle_clockwise(
            center, r_in, 270.0, -90.0, true,
        );
        path.closePath();
        return path;
    }
    let ns0 = a0 - 90.0;
    let ns1 = a1 - 90.0;
    path.appendBezierPathWithArcWithCenter_radius_startAngle_endAngle_clockwise(
        center, r_out, ns0, ns1, false,
    );
    path.appendBezierPathWithArcWithCenter_radius_startAngle_endAngle_clockwise(
        center, r_in, ns1, ns0, true,
    );
    path.closePath();
    path
}

struct NestedCtx<'a> {
    depth: usize,
    parent_hue: f64,
    parent_sat: f64,
    top_key: usize,
    parent_rel: &'a str,
    chain_prefix: &'a [u32],
}

fn push_nested_slices(
    out: &mut Vec<ArcSlice>,
    kids: &[SubChild],
    parent_bytes: u64,
    start_deg: f64,
    span_deg: f64,
    ctx: NestedCtx<'_>,
) {
    if ctx.depth > 2 || kids.is_empty() || parent_bytes == 0 || span_deg < 2.4 {
        return;
    }
    let mut angle = start_deg;
    let max_end = start_deg + span_deg;
    for (idx, child) in kids.iter().enumerate() {
        let frac = (child.bytes as f64 / parent_bytes as f64).min(1.0);
        let child_span = (frac * span_deg).min(max_end - angle);
        if child_span <= 0.05 {
            break;
        }
        let hue = (ctx.parent_hue + idx as f64 * 5.0).rem_euclid(360.0);
        let rel = format!("{} › {}", ctx.parent_rel, child.name);
        let mut chain = ctx.chain_prefix.to_vec();
        chain.push(child.node);
        let action = if child.is_dir {
            SunburstAction::EnterChain(chain.clone())
        } else {
            SunburstAction::RevealPath(child.path.clone())
        };
        if child_span >= 1.2 {
            out.push(ArcSlice {
                depth: ctx.depth,
                top_key: ctx.top_key,
                start_deg: angle,
                end_deg: angle + child_span,
                hue,
                sat: ctx.parent_sat,
                is_others: false,
                name: child.name.clone(),
                rel_path: rel.clone(),
                bytes: child.bytes,
                is_dir: child.is_dir,
                action,
            });
            if child.is_dir && !child.children.is_empty() && ctx.depth < 2 {
                push_nested_slices(
                    out,
                    &child.children,
                    child.bytes,
                    angle,
                    child_span,
                    NestedCtx {
                        depth: ctx.depth + 1,
                        parent_hue: hue,
                        parent_sat: ctx.parent_sat,
                        top_key: ctx.top_key,
                        parent_rel: &rel,
                        chain_prefix: &chain,
                    },
                );
            }
        }
        angle += child_span;
    }
}

fn build_sunburst_data(
    report: &Report,
    indices: &[usize],
    l: Lang,
) -> (Vec<ArcSlice>, Vec<RankItem>, u64) {
    let mut sorted: Vec<usize> = indices
        .iter()
        .copied()
        .filter(|&i| report.rows[i].bytes > 0)
        .collect();
    sorted.sort_by_key(|&i| std::cmp::Reverse(report.rows[i].bytes));
    let total: u64 = sorted
        .iter()
        .fold(0u64, |acc, &i| acc.saturating_add(report.rows[i].bytes));
    if total == 0 {
        return (Vec::new(), Vec::new(), 0);
    }

    let mut slices = Vec::new();
    let mut rank_items = Vec::new();
    let mut angle = 0.0f64;

    let top_count = sorted.len().min(MAX_TOP_SLICES);
    for (rank, &row_idx) in sorted.iter().take(top_count).enumerate() {
        let row = &report.rows[row_idx];
        let (hue, sat) = PALETTE[rank % PALETTE.len()];
        let span = (row.bytes as f64 / total as f64) * 360.0;
        let is_dir = row.kind == Kind::Folder;
        let name = row.name();
        let action = if is_dir {
            SunburstAction::EnterRow(row_idx)
        } else {
            SunburstAction::RevealPath(row.path.clone())
        };
        rank_items.push(RankItem {
            top_key: row_idx,
            hue,
            sat,
            is_others: false,
            name: name.clone(),
            bytes: row.bytes,
            is_dir,
            action: action.clone(),
        });
        if span >= 0.8 {
            slices.push(ArcSlice {
                depth: 0,
                top_key: row_idx,
                start_deg: angle,
                end_deg: (angle + span).min(360.0),
                hue,
                sat,
                is_others: false,
                name: name.clone(),
                rel_path: name.clone(),
                bytes: row.bytes,
                is_dir,
                action,
            });
            if is_dir
                && span >= 3.5
                && let Some(node_id) = row.node_id()
            {
                let kids = report.sub_children(row_idx, 2, 10);
                if !kids.is_empty() {
                    push_nested_slices(
                        &mut slices,
                        &kids,
                        row.bytes,
                        angle,
                        span,
                        NestedCtx {
                            depth: 1,
                            parent_hue: hue,
                            parent_sat: sat,
                            top_key: row_idx,
                            parent_rel: &name,
                            chain_prefix: &[node_id],
                        },
                    );
                }
            }
        }
        angle = (angle + span).min(360.0);
    }

    // Aggregate tail items beyond MAX_TOP_SLICES into one Others slice on the ring,
    // while still listing up to MAX_RANK_ROWS individually in the scrollable rank list.
    if sorted.len() > top_count {
        let tail = &sorted[top_count..];
        let rest_bytes: u64 = tail
            .iter()
            .fold(0u64, |acc, &i| acc.saturating_add(report.rows[i].bytes));
        let rest_span = (360.0 - angle).max(0.0);
        let others_name = format!(
            "{}（{} {}）",
            l.t("其他", "Others"),
            tail.len(),
            l.t("项", "items")
        );
        if rest_bytes > 0 && rest_span >= 0.8 {
            slices.push(ArcSlice {
                depth: 0,
                top_key: usize::MAX,
                start_deg: angle,
                end_deg: 360.0,
                hue: 215.0,
                sat: 0.08,
                is_others: true,
                name: others_name.clone(),
                rel_path: others_name,
                bytes: rest_bytes,
                is_dir: false,
                action: SunburstAction::ToggleList,
            });
        }
        for &row_idx in tail.iter().take(MAX_RANK_ROWS - top_count) {
            let row = &report.rows[row_idx];
            let is_dir = row.kind == Kind::Folder;
            rank_items.push(RankItem {
                top_key: usize::MAX,
                hue: 215.0,
                sat: 0.08,
                is_others: true,
                name: row.name(),
                bytes: row.bytes,
                is_dir,
                action: if is_dir {
                    SunburstAction::EnterRow(row_idx)
                } else {
                    SunburstAction::RevealPath(row.path.clone())
                },
            });
        }
    }

    (slices, rank_items, total)
}

// ---------------------------------------------------------------------------
// Native AppKit Concentric Sunburst View (`TidoSunburstView`)
// ---------------------------------------------------------------------------

pub struct SunburstViewIvars {
    slices: RefCell<Vec<ArcSlice>>,
    max_depth: Cell<usize>,
    total_bytes: Cell<u64>,
    can_go_back: Cell<bool>,
    default_title: RefCell<String>,
    default_sub: RefCell<String>,
    hovered_top: Cell<Option<usize>>,
    hovered_arc: Cell<Option<usize>>,
    hovered_center: Cell<bool>,
    hub_title: Retained<NSTextField>,
    hub_size: Retained<NSTextField>,
    hub_sub: Retained<NSTextField>,
    controller: objc2::rc::Weak<Controller>,
    tracking_area: RefCell<Option<Retained<NSTrackingArea>>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SunburstViewIvars]
    pub struct TidoSunburstView;

    unsafe impl NSObjectProtocol for TidoSunburstView {}

    impl TidoSunburstView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(hitTest:))]
        fn hit_test_view(&self, point: CGPoint) -> *mut NSView {
            let f = self.frame();
            if !self.isHidden()
                && point.x >= f.origin.x
                && point.y >= f.origin.y
                && point.x <= f.origin.x + f.size.width
                && point.y <= f.origin.y + f.size.height
            {
                (self as *const TidoSunburstView as *mut TidoSunburstView).cast()
            } else {
                std::ptr::null_mut()
            }
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn appearance_changed(&self) {
            self.setNeedsDisplay(true);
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

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            let local = self.convertPoint_fromView(event.locationInWindow(), None);
            let m = RingMetrics::from_bounds(self.bounds(), self.ivars().max_depth.get());
            let target = m.hit_test(local, &self.ivars().slices.borrow());
            if let Some(ctrl) = self.ivars().controller.load() {
                ctrl.on_sunburst_hover_target(target);
            }
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            if let Some(ctrl) = self.ivars().controller.load() {
                ctrl.on_sunburst_hover_target(HitTarget::None);
            }
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let local = self.convertPoint_fromView(event.locationInWindow(), None);
            let m = RingMetrics::from_bounds(self.bounds(), self.ivars().max_depth.get());
            let target = m.hit_test(local, &self.ivars().slices.borrow());
            let action = match target {
                HitTarget::Center if self.ivars().can_go_back.get() => Some(SunburstAction::Back),
                HitTarget::Arc(idx) => self
                    .ivars()
                    .slices
                    .borrow()
                    .get(idx)
                    .map(|s| s.action.clone()),
                _ => None,
            };
            if let Some(action) = action
                && let Some(ctrl) = self.ivars().controller.load()
            {
                ctrl.on_sunburst_click(action);
            }
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: CGRect) {
            let iv = self.ivars();
            let bounds = self.bounds();
            let m = RingMetrics::from_bounds(bounds, iv.max_depth.get());
            let dark = is_dark_appearance(self);
            let slices = iv.slices.borrow();
            let hovered_top = iv.hovered_top.get();
            let hovered_arc = iv.hovered_arc.get();
            let hovered_center = iv.hovered_center.get() && iv.can_go_back.get();

            // Subtle architectural guide track under Ring 0.
            let track_color = if dark {
                NSColor::whiteColor().colorWithAlphaComponent(0.05)
            } else {
                NSColor::blackColor().colorWithAlphaComponent(0.035)
            };
            track_color.setFill();
            annular_path(m.cx, m.cy, m.rings[0].0, m.rings[0].1, 0.0, 360.0).fill();

            // Draw concentric rings.
            for (idx, s) in slices.iter().enumerate() {
                let (r_in, mut r_out) = m.rings[s.depth.min(2)];
                let is_exact = hovered_arc == Some(idx);
                let in_branch = hovered_top.is_none_or(|t| t == s.top_key);
                let alpha_scale = if in_branch { 1.0 } else { 0.23 };
                if is_exact {
                    r_out += 2.5;
                }
                let span = s.end_deg - s.start_deg;
                let gap = if span >= 359.75 {
                    0.0
                } else if span > 6.0 {
                    1.0
                } else if span > 2.2 {
                    0.5
                } else {
                    0.0
                };
                let a0 = s.start_deg + gap * 0.5;
                let a1 = s.end_deg - gap * 0.5;
                if a1 <= a0 {
                    continue;
                }
                let path = annular_path(m.cx, m.cy, r_in, r_out, a0, a1);
                let fill = slice_color(
                    s.hue,
                    s.sat,
                    s.depth,
                    s.is_others,
                    dark,
                    alpha_scale,
                    is_exact,
                );
                fill.setFill();
                path.fill();

                if is_exact {
                    let stroke = if dark {
                        NSColor::whiteColor().colorWithAlphaComponent(0.65)
                    } else {
                        NSColor::whiteColor().colorWithAlphaComponent(0.92)
                    };
                    stroke.setStroke();
                    path.setLineWidth(1.5);
                    path.stroke();
                }
            }

            // Soft hub halo + elevated center disc.
            let halo_rect = rect(
                m.cx - m.hub_r - 1.5,
                m.cy - m.hub_r - 1.5,
                (m.hub_r + 1.5) * 2.0,
                (m.hub_r + 1.5) * 2.0,
            );
            let halo_color = if dark {
                NSColor::blackColor().colorWithAlphaComponent(0.28)
            } else {
                NSColor::blackColor().colorWithAlphaComponent(0.055)
            };
            halo_color.setFill();
            NSBezierPath::bezierPathWithOvalInRect(halo_rect).fill();

            let hub_rect = rect(
                m.cx - m.hub_r,
                m.cy - m.hub_r,
                m.hub_r * 2.0,
                m.hub_r * 2.0,
            );
            let hub_path = NSBezierPath::bezierPathWithOvalInRect(hub_rect);
            let hub_fill = if hovered_center {
                if dark {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.16, 0.21, 0.30, 0.96)
                } else {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.94, 0.97, 1.0, 0.98)
                }
            } else if dark {
                NSColor::colorWithSRGBRed_green_blue_alpha(0.145, 0.152, 0.172, 0.96)
            } else {
                NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.97)
            };
            hub_fill.setFill();
            hub_path.fill();

            let hub_border = if hovered_center {
                NSColor::controlAccentColor().colorWithAlphaComponent(0.65)
            } else if dark {
                NSColor::whiteColor().colorWithAlphaComponent(0.11)
            } else {
                NSColor::blackColor().colorWithAlphaComponent(0.08)
            };
            hub_border.setStroke();
            hub_path.setLineWidth(if hovered_center { 1.5 } else { 0.85 });
            hub_path.stroke();
        }
    }
);

impl TidoSunburstView {
    #[allow(clippy::too_many_arguments)]
    fn new(
        frame: CGRect,
        slices: Vec<ArcSlice>,
        max_depth: usize,
        total_bytes: u64,
        can_go_back: bool,
        default_title: String,
        default_sub: String,
        controller: objc2::rc::Weak<Controller>,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let m = RingMetrics::from_bounds(CGRect::new(CGPoint::ZERO, frame.size), max_depth);
        let label_w = (m.hub_r * 1.66).max(76.0);
        let lx = (m.cx - label_w * 0.5).round();

        let hub_title = make_label(&default_title, 11.5, true, true, mtm);
        hub_title.setAlignment(NSTextAlignment::Center);
        hub_title.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
        hub_title.setFrame(rect(lx, (m.cy - 28.0).round(), label_w, 16.0));

        let hub_size = make_mono_digit_label(&size(total_bytes), 16.5, true, false, mtm);
        hub_size.setAlignment(NSTextAlignment::Center);
        hub_size.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        hub_size.setFrame(rect(lx, (m.cy - 10.0).round(), label_w, 22.0));

        let hub_sub = make_mono_digit_label(&default_sub, 11.5, true, !can_go_back, mtm);
        hub_sub.setAlignment(NSTextAlignment::Center);
        hub_sub.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        if can_go_back {
            hub_sub.setTextColor(Some(&NSColor::controlAccentColor()));
        }
        hub_sub.setFrame(rect(lx, (m.cy + 14.0).round(), label_w, 16.0));

        let this = mtm.alloc::<Self>().set_ivars(SunburstViewIvars {
            slices: RefCell::new(slices),
            max_depth: Cell::new(max_depth),
            total_bytes: Cell::new(total_bytes),
            can_go_back: Cell::new(can_go_back),
            default_title: RefCell::new(default_title),
            default_sub: RefCell::new(default_sub),
            hovered_top: Cell::new(None),
            hovered_arc: Cell::new(None),
            hovered_center: Cell::new(false),
            hub_title: hub_title.clone(),
            hub_size: hub_size.clone(),
            hub_sub: hub_sub.clone(),
            controller,
            tracking_area: RefCell::new(None),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.addSubview(&hub_title);
        view.addSubview(&hub_size);
        view.addSubview(&hub_sub);
        view
    }

    fn apply_highlight(
        &self,
        top_key: Option<usize>,
        arc_idx: Option<usize>,
        center: bool,
        focus: Option<(&str, u64)>,
    ) {
        let iv = self.ivars();
        iv.hovered_top.set(top_key);
        iv.hovered_arc.set(arc_idx);
        iv.hovered_center.set(center);
        let total = iv.total_bytes.get();
        if let Some((name, bytes)) = focus {
            iv.hub_title.setStringValue(&ns(name));
            iv.hub_size.setStringValue(&ns(&size(bytes)));
            iv.hub_sub.setStringValue(&ns(&fmt_pct(bytes, total)));
            iv.hub_sub
                .setTextColor(Some(&NSColor::controlAccentColor()));
        } else {
            iv.hub_title.setStringValue(&ns(&iv.default_title.borrow()));
            iv.hub_size.setStringValue(&ns(&size(total)));
            iv.hub_sub.setStringValue(&ns(&iv.default_sub.borrow()));
            let color = if iv.can_go_back.get() {
                NSColor::controlAccentColor()
            } else {
                NSColor::secondaryLabelColor()
            };
            iv.hub_sub.setTextColor(Some(&color));
        }
        self.setNeedsDisplay(true);
    }
}

// ---------------------------------------------------------------------------
// Synchronized Right-Hand Ranked Row (`TidoRankRow`)
// ---------------------------------------------------------------------------

pub struct RankRowIvars {
    top_key: usize,
    row_rank: usize,
    highlighted: Cell<bool>,
    dimmed: Cell<bool>,
    item: RankItem,
    controller: objc2::rc::Weak<Controller>,
    tracking_area: RefCell<Option<Retained<NSTrackingArea>>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = RankRowIvars]
    pub struct TidoRankRow;

    unsafe impl NSObjectProtocol for TidoRankRow {}

    impl TidoRankRow {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(hitTest:))]
        fn hit_test_row(&self, point: CGPoint) -> *mut NSView {
            let f = self.frame();
            if !self.isHidden()
                && point.x >= f.origin.x
                && point.y >= f.origin.y
                && point.x <= f.origin.x + f.size.width
                && point.y <= f.origin.y + f.size.height
            {
                (self as *const TidoRankRow as *mut TidoRankRow).cast()
            } else {
                std::ptr::null_mut()
            }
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
            let iv = self.ivars();
            if let Some(ctrl) = iv.controller.load() {
                ctrl.on_sunburst_hover_row(Some(iv.row_rank));
            }
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            let iv = self.ivars();
            if let Some(ctrl) = iv.controller.load() {
                ctrl.on_sunburst_hover_row_exit(iv.row_rank);
            }
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {
            let iv = self.ivars();
            if let Some(ctrl) = iv.controller.load() {
                ctrl.on_sunburst_click(iv.item.action.clone());
            }
        }
    }
);

impl TidoRankRow {
    fn new(
        frame: CGRect,
        row_rank: usize,
        item: RankItem,
        total_bytes: u64,
        controller: objc2::rc::Weak<Controller>,
        l: Lang,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let top_key = item.top_key;
        let hue = item.hue;
        let sat = item.sat;
        let is_others = item.is_others;
        let bytes = item.bytes;
        let is_dir = item.is_dir;
        let name = item.name.clone();

        let this = mtm.alloc::<Self>().set_ivars(RankRowIvars {
            top_key,
            row_rank,
            highlighted: Cell::new(false),
            dimmed: Cell::new(false),
            item,
            controller,
            tracking_area: RefCell::new(None),
        });
        let row: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        row.setWantsLayer(true);
        row.setToolTip(Some(&ns(&format!(
            "{name} · {} ({})",
            size(bytes),
            fmt_pct(bytes, total_bytes)
        ))));

        let w = frame.size.width;
        let (r, g, b) = swatch_rgb(hue, sat, is_others, false);

        // Color swatch dot
        panel(
            &row,
            rect(10.0, 12.0, 8.5, 8.5),
            SurfaceStyle::Pill {
                r,
                g,
                b,
                alpha: 0.88,
            },
        );

        // Crisp folder / document symbol
        let sym_tint = if is_dir {
            NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, 0.82)
        } else {
            NSColor::secondaryLabelColor()
        };
        symbol_in(
            &row,
            if is_dir { "folder.fill" } else { "doc" },
            rect(24.0, 6.5, 20.0, 20.0),
            12.5,
            false,
            &sym_tint,
        );

        // Right-aligned chevron / reveal glyph + percentage + tabular size
        let right_margin = 10.0;
        let chev_w = 14.0;
        let pct_w = 46.0;
        let size_w = 78.0;
        let chev_x = w - right_margin - chev_w;
        let pct_x = chev_x - pct_w - 4.0;
        let size_x = pct_x - size_w - 4.0;

        let name_lbl = make_label(&name, 12.5, true, false, mtm);
        name_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
        name_lbl.setFrame(rect(47.0, 8.0, (size_x - 53.0).max(60.0), 17.0));
        row.addSubview(&name_lbl);

        let size_lbl = make_mono_digit_label(&size(bytes), 12.0, true, false, mtm);
        size_lbl.setAlignment(NSTextAlignment::Right);
        size_lbl.setFrame(rect(size_x, 8.5, size_w, 16.0));
        row.addSubview(&size_lbl);

        let pct_lbl = make_mono_digit_label(&fmt_pct(bytes, total_bytes), 11.5, false, true, mtm);
        pct_lbl.setAlignment(NSTextAlignment::Right);
        pct_lbl.setFrame(rect(pct_x, 9.0, pct_w, 15.0));
        row.addSubview(&pct_lbl);

        let trailing_sym = if is_dir {
            "chevron.right"
        } else {
            "arrow.up.forward.app"
        };
        let trailing_tip = if is_dir {
            l.t("点击进入子目录", "Click to open folder")
        } else {
            l.t("点击在访达中定位", "Click to reveal in Finder")
        };
        let trail = symbol_in(
            &row,
            trailing_sym,
            rect(chev_x, 8.5, chev_w, 16.0),
            10.5,
            true,
            &NSColor::tertiaryLabelColor(),
        );
        trail.setToolTip(Some(&ns(trailing_tip)));

        // Sleek proportional bar along the lower baseline
        let bar_x = 47.0;
        let bar_w = (w - bar_x - right_margin - 4.0).max(40.0);
        let frac = if total_bytes == 0 {
            0.0
        } else {
            (bytes as f64 / total_bytes as f64).clamp(0.0, 1.0)
        };
        panel(
            &row,
            rect(bar_x, 32.0, bar_w, 4.5),
            SurfaceStyle::Pill {
                r: 0.5,
                g: 0.54,
                b: 0.60,
                alpha: 0.14,
            },
        );
        if frac > 0.0 {
            panel(
                &row,
                rect(bar_x, 32.0, (bar_w * frac).max(4.0), 4.5),
                SurfaceStyle::Pill {
                    r,
                    g,
                    b,
                    alpha: 0.76,
                },
            );
        }

        row.apply_style();
        row
    }

    fn set_sync_state(&self, highlighted: bool, dimmed: bool) {
        let iv = self.ivars();
        if iv.highlighted.get() == highlighted && iv.dimmed.get() == dimmed {
            return;
        }
        iv.highlighted.set(highlighted);
        iv.dimmed.set(dimmed);
        self.apply_style();
        self.setAlphaValue(if dimmed { 0.52 } else { 1.0 });
    }

    fn apply_style(&self) {
        let Some(layer) = self.layer() else {
            return;
        };
        let dark = is_dark_appearance(self);
        let highlighted = self.ivars().highlighted.get();
        layer.setCornerRadius(8.0);
        if highlighted {
            let bg = if dark {
                NSColor::whiteColor().colorWithAlphaComponent(0.085)
            } else {
                NSColor::blackColor().colorWithAlphaComponent(0.048)
            };
            let border = if dark {
                NSColor::whiteColor().colorWithAlphaComponent(0.14)
            } else {
                NSColor::blackColor().colorWithAlphaComponent(0.08)
            };
            layer.setBackgroundColor(Some(&bg.CGColor()));
            layer.setBorderColor(Some(&border.CGColor()));
            layer.setBorderWidth(0.5);
        } else {
            layer.setBackgroundColor(Some(&NSColor::clearColor().CGColor()));
            layer.setBorderWidth(0.0);
        }
    }
}

// ---------------------------------------------------------------------------
// Live Bidirectional Sync State (`SunburstSync`, owned by `BodyViews`)
// ---------------------------------------------------------------------------

pub(in crate::ui::app) struct SunburstSync {
    view: Retained<TidoSunburstView>,
    rows: Vec<Retained<TidoRankRow>>,
    dock_dot: Retained<NSView>,
    dock_path: Retained<NSTextField>,
    dock_meta: Retained<NSTextField>,
    dock_hint: Retained<NSTextField>,
    dock_path_max_w: f64,
    dock_meta_w: f64,
    default_path: String,
    default_meta: String,
    default_hint: String,
    total_bytes: u64,
    active_row: Cell<Option<usize>>,
    active_target: Cell<HitTarget>,
}

impl SunburstSync {
    fn set_dock(
        &self,
        dot_color: (f64, f64, f64),
        path_text: &str,
        meta_text: &str,
        hint_text: &str,
    ) {
        if let Some(layer) = self.dock_dot.layer() {
            let c = NSColor::colorWithSRGBRed_green_blue_alpha(
                dot_color.0,
                dot_color.1,
                dot_color.2,
                0.95,
            );
            layer.setBackgroundColor(Some(&c.CGColor()));
        }
        self.dock_path.setStringValue(&ns(path_text));
        self.dock_path.setToolTip(Some(&ns(path_text)));
        self.dock_path.sizeToFit();
        let actual_w = self
            .dock_path
            .frame()
            .size
            .width
            .ceil()
            .min(self.dock_path_max_w);
        self.dock_path.setFrame(rect(36.0, 11.5, actual_w, 17.0));
        self.dock_meta.setStringValue(&ns(meta_text));
        self.dock_meta
            .setFrame(rect(36.0 + actual_w + 10.0, 12.0, self.dock_meta_w, 16.0));
        self.dock_hint.setStringValue(&ns(hint_text));
    }

    fn reset_dock(&self) {
        let (r, g, b) = swatch_rgb(PALETTE[0].0, PALETTE[0].1, false, false);
        self.set_dock(
            (r, g, b),
            &self.default_path,
            &self.default_meta,
            &self.default_hint,
        );
    }
}

impl Controller {
    /// Render the DaisyDisk-style split card: concentric Sunburst on left, synchronized ranked list on right.
    pub(super) fn render_sunburst(
        &self,
        card: &NSView,
        dock_host: &NSView,
        s: &State,
        l: Lang,
        indices: &[usize],
        busy: bool,
    ) {
        let mtm = self.mtm();
        let report = s.report.as_ref().unwrap();
        let (slices, rank_items, total_bytes) = build_sunburst_data(report, indices, l);
        let max_depth = slices.iter().map(|s| s.depth).max().unwrap_or(0);
        let w = card.bounds().size.width;
        let h = card.bounds().size.height;
        let hdr_h = 34.0;

        let left_w = (w * 0.45).clamp(276.0, 396.0).round();
        let right_x = left_w + 1.0;
        let right_w = (w - right_x).max(200.0);

        // Unified 34pt card header across Sunburst (left) and Ranked List (right)
        let ring_tag = match max_depth {
            2 => l.t("3 层结构透视", "3-level view"),
            1 => l.t("2 层结构透视", "2-level view"),
            _ => l.t("当前目录", "Current folder"),
        };
        let left_hdr = make_colored_label(
            &format!("{} · {ring_tag}", l.t("空间分布", "Distribution")),
            11.5,
            true,
            &NSColor::tertiaryLabelColor(),
            mtm,
        );
        left_hdr.setFrame(rect(16.0, 9.0, left_w - 28.0, 16.0));
        card.addSubview(&left_hdr);

        let can_back = s.can_go_back();
        let title = folder_display_name(s, l);
        let sub = if can_back {
            l.t("‹ 返回上级", "‹ Up").to_string()
        } else {
            format!("{} {}", indices.len(), l.t("项", "items"))
        };

        let weak = objc2::rc::Weak::new(self);
        let sunburst_view = TidoSunburstView::new(
            rect(0.0, hdr_h, left_w, (h - hdr_h).max(120.0)),
            slices,
            max_depth,
            total_bytes,
            can_back,
            title.clone(),
            sub,
            weak.clone(),
            mtm,
        );
        card.addSubview(&sunburst_view);

        // Seamless vertical hairline divider & full-width header hairline
        panel(card, rect(left_w, 0.0, 0.5, h), SurfaceStyle::Hairline);
        line(card, 0.0, hdr_h, w);

        // Right-hand ranked panel header
        let hdr_left = format!(
            "{}（{} {}）",
            l.t("占用排行", "Largest Items"),
            fmt_count(indices.len() as u64),
            l.t("项", "items")
        );
        let lbl_l = make_colored_label(&hdr_left, 11.5, true, &NSColor::tertiaryLabelColor(), mtm);
        lbl_l.setFrame(rect(right_x + 14.0, 9.0, (right_w - 130.0).max(80.0), 16.0));
        card.addSubview(&lbl_l);

        let lbl_r = make_colored_label(
            l.t("占当前目录", "Share"),
            11.5,
            true,
            &NSColor::tertiaryLabelColor(),
            mtm,
        );
        lbl_r.setAlignment(NSTextAlignment::Right);
        lbl_r.setFrame(rect(right_x + right_w - 106.0, 9.0, 92.0, 16.0));
        card.addSubview(&lbl_r);

        // Scrollable synchronized ranked list
        let scroll_frame = rect(
            right_x + 4.0,
            hdr_h + 2.0,
            right_w - 8.0,
            (h - hdr_h - 6.0).max(40.0),
        );
        let scroll = NSScrollView::initWithFrame(NSScrollView::alloc(mtm), scroll_frame);
        scroll.setDrawsBackground(false);
        scroll.setHasHorizontalScroller(false);
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setVerticalLineScroll(RANK_ROW_H);
        card.addSubview(&scroll);

        let has_more_footer = indices.len() > rank_items.len();
        let footer_h = if has_more_footer { 38.0 } else { 6.0 };
        let doc_h =
            (rank_items.len() as f64 * RANK_ROW_H + footer_h).max(scroll.contentSize().height);
        let doc_w = scroll.contentSize().width;
        let doc = MistFlippedView::new(rect(0.0, 0.0, doc_w, doc_h), mtm);
        doc.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        scroll.setDocumentView(Some(&doc));

        let mut mounted_rows = Vec::with_capacity(rank_items.len());
        for (rank, item) in rank_items.into_iter().enumerate() {
            let y = rank as f64 * RANK_ROW_H + 2.0;
            let row_view = TidoRankRow::new(
                rect(2.0, y, (doc_w - 4.0).max(160.0), RANK_ROW_H - 4.0),
                rank,
                item,
                total_bytes,
                weak.clone(),
                l,
                mtm,
            );
            doc.addSubview(&row_view);
            mounted_rows.push(row_view);
        }

        if has_more_footer {
            let btn_y = mounted_rows.len() as f64 * RANK_ROW_H + 5.0;
            let more_lbl = format!(
                "{}（{} {}）→",
                l.t("在列表视图查看全部", "View all in List"),
                fmt_count(indices.len() as u64),
                l.t("项", "items")
            );
            let btn = self.action_toned(
                &doc,
                &more_lbl,
                rect((doc_w * 0.5 - 110.0).max(12.0), btn_y, 220.0, 26.0),
                TAG_TOGGLE_MAP,
                CapsuleTone::SoftNeutral,
            );
            btn.set_enabled(!busy);
        }

        // Build live floating glass inspector pill at bottom
        clear_subviews(dock_host);
        let host_w = dock_host.bounds().size.width;
        let pill_w = (host_w - PAGE_PAD_X * 2.).clamp(460.0, 780.0);
        let pill_h = 40.0;
        let pill_x = ((host_w - pill_w) * 0.5).round();
        let container = crate::ui::glass::FloatingPillView::new(
            rect(pill_x, 4.0, pill_w, pill_h),
            pill_h * 0.5,
            mtm,
        );
        dock_host.addSubview(&container);
        let dock = container.surface();
        let body_w = pill_w;

        let (dr, dg, db) = swatch_rgb(PALETTE[0].0, PALETTE[0].1, false, false);
        let dock_dot =
            NSView::initWithFrame(NSView::alloc(dock.mtm()), rect(18.0, 15.0, 10.0, 10.0));
        dock_dot.setWantsLayer(true);
        if let Some(layer) = dock_dot.layer() {
            layer.setCornerRadius(5.0);
            layer.setMasksToBounds(true);
            layer.setBackgroundColor(Some(
                &NSColor::colorWithSRGBRed_green_blue_alpha(dr, dg, db, 0.95).CGColor(),
            ));
        }
        dock.addSubview(&dock_dot);
        let default_path = title;
        let default_meta = format!(
            "{} · {} {}",
            size(total_bytes),
            fmt_count(indices.len() as u64),
            l.t("项", "items")
        );
        let default_hint = if can_back {
            l.t(
                "悬停查看详情 · 点击下钻，点圆心返回上级",
                "Hover to inspect · Click folder to open, center to go up",
            )
            .to_string()
        } else {
            l.t(
                "悬停扇区或排行查看详情 · 点击下钻或访达定位",
                "Hover to inspect · Click folder to open, file to reveal",
            )
            .to_string()
        };

        let hint_w = (body_w * 0.36).clamp(180.0, 290.0);
        let meta_w = 148.0;
        let path_max_w = (body_w - 36.0 - meta_w - hint_w - 36.0).max(110.0);

        let dock_path = make_label(&default_path, 12.0, true, false, mtm);
        dock_path.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
        dock_path.sizeToFit();
        let actual_path_w = dock_path.frame().size.width.ceil().min(path_max_w);
        dock_path.setFrame(rect(36.0, 11.5, actual_path_w, 17.0));
        dock.addSubview(&dock_path);

        let dock_meta = make_mono_digit_label(&default_meta, 11.5, false, true, mtm);
        dock_meta.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        dock_meta.setFrame(rect(36.0 + actual_path_w + 10.0, 12.0, meta_w, 16.0));
        dock.addSubview(&dock_meta);

        let dock_hint = make_label(&default_hint, 11.0, false, true, mtm);
        dock_hint.setAlignment(NSTextAlignment::Right);
        dock_hint.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        dock_hint.setFrame(rect(body_w - 18.0 - hint_w, 12.5, hint_w, 15.0));
        dock.addSubview(&dock_hint);

        self.ivars().body.borrow_mut().sunburst = Some(SunburstSync {
            view: sunburst_view,
            rows: mounted_rows,
            dock_dot,
            dock_path,
            dock_meta,
            dock_hint,
            dock_path_max_w: path_max_w,
            dock_meta_w: meta_w,
            default_path,
            default_meta,
            default_hint,
            total_bytes,
            active_row: Cell::new(None),
            active_target: Cell::new(HitTarget::None),
        });
    }

    fn on_sunburst_hover_target(&self, target: HitTarget) {
        let l = language();
        let bv = self.ivars().body.borrow();
        let Some(sync) = bv.sunburst.as_ref() else {
            return;
        };
        if sync.active_target.get() == target && sync.active_row.get().is_none() {
            return;
        }
        sync.active_target.set(target);
        sync.active_row.set(None);
        match target {
            HitTarget::None => {
                sync.view.apply_highlight(None, None, false, None);
                for r in &sync.rows {
                    r.set_sync_state(false, false);
                }
                sync.reset_dock();
            }
            HitTarget::Center => {
                let can_back = sync.view.ivars().can_go_back.get();
                sync.view.apply_highlight(None, None, can_back, None);
                for r in &sync.rows {
                    r.set_sync_state(false, false);
                }
                if can_back {
                    let (r, g, b) = swatch_rgb(PALETTE[0].0, PALETTE[0].1, false, false);
                    sync.set_dock(
                        (r, g, b),
                        &sync.default_path,
                        &sync.default_meta,
                        l.t("点击圆心返回上一级目录", "Click center to go up one folder"),
                    );
                } else {
                    sync.reset_dock();
                }
            }
            HitTarget::Arc(idx) => {
                let slice_info = sync.view.ivars().slices.borrow().get(idx).cloned();
                let Some(s) = slice_info else {
                    return;
                };
                sync.view.apply_highlight(
                    Some(s.top_key),
                    Some(idx),
                    false,
                    Some((&s.name, s.bytes)),
                );
                for r in &sync.rows {
                    let match_row = r.ivars().top_key == s.top_key;
                    r.set_sync_state(match_row, !match_row);
                }
                let rgb = swatch_rgb(s.hue, s.sat, s.is_others, false);
                let meta = format!("{} ({})", size(s.bytes), fmt_pct(s.bytes, sync.total_bytes));
                let hint = if s.is_others {
                    l.t(
                        "点击切换列表视图查看所有小项",
                        "Click to open List view for all items",
                    )
                } else if s.is_dir {
                    l.t("点击直接进入此目录", "Click to open this folder")
                } else {
                    l.t(
                        "文件 · 点击在访达中定位",
                        "File · Click to reveal in Finder",
                    )
                };
                sync.set_dock(rgb, &s.rel_path, &meta, hint);
            }
        }
    }

    fn on_sunburst_hover_row(&self, row_rank: Option<usize>) {
        let l = language();
        let bv = self.ivars().body.borrow();
        let Some(sync) = bv.sunburst.as_ref() else {
            return;
        };
        if sync.active_row.get() == row_rank {
            return;
        }
        sync.active_row.set(row_rank);
        sync.active_target.set(HitTarget::None);
        let Some(rank) = row_rank else {
            sync.view.apply_highlight(None, None, false, None);
            for r in &sync.rows {
                r.set_sync_state(false, false);
            }
            sync.reset_dock();
            return;
        };
        let Some(row) = sync.rows.get(rank) else {
            return;
        };
        let item = &row.ivars().item;
        let top_key = item.top_key;
        sync.view
            .apply_highlight(Some(top_key), None, false, Some((&item.name, item.bytes)));
        for (i, r) in sync.rows.iter().enumerate() {
            let is_this = i == rank;
            r.set_sync_state(is_this, !is_this);
        }
        let rgb = swatch_rgb(item.hue, item.sat, item.is_others, false);
        let meta = format!(
            "{} ({})",
            size(item.bytes),
            fmt_pct(item.bytes, sync.total_bytes)
        );
        let hint = if item.is_dir {
            l.t("点击进入子目录", "Click to open folder")
        } else {
            l.t(
                "文件 · 点击在访达中定位",
                "File · Click to reveal in Finder",
            )
        };
        sync.set_dock(rgb, &item.name, &meta, hint);
    }

    fn on_sunburst_hover_row_exit(&self, row_rank: usize) {
        let is_active = self
            .ivars()
            .body
            .borrow()
            .sunburst
            .as_ref()
            .is_some_and(|s| s.active_row.get() == Some(row_rank));
        if is_active {
            self.on_sunburst_hover_row(None);
        }
    }

    fn on_sunburst_click(&self, action: SunburstAction) {
        let l = language();
        if self.current_busy() {
            if let SunburstAction::RevealPath(path) = action {
                self.reveal_path(
                    path,
                    l.t(
                        "该路径当前已不存在（可能已被清理或移动）",
                        "Path no longer exists on disk",
                    ),
                    false,
                );
            }
            return;
        }
        match action {
            SunburstAction::Back => self.act(TAG_BACK),
            SunburstAction::ToggleList => self.act(TAG_TOGGLE_MAP),
            SunburstAction::EnterRow(idx) => self.act(row_tag(idx, ROW_ENTER)),
            SunburstAction::RevealPath(path) => self.reveal_path(
                path,
                l.t(
                    "该路径当前已不存在（可能已被清理或移动）",
                    "Path no longer exists on disk",
                ),
                false,
            ),
            SunburstAction::EnterChain(chain) => {
                let mut s = self.state();
                if s.navigate_chain(&chain) {
                    drop(s);
                    self.render_body();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sunburst_hit_testing_maps_center_and_all_quadrants() {
        let bounds = rect(0.0, 0.0, 320.0, 320.0);
        let m = RingMetrics::from_bounds(bounds, 2);
        let slices = vec![
            ArcSlice {
                depth: 0,
                top_key: 0,
                start_deg: 0.0,
                end_deg: 180.0,
                hue: 211.0,
                sat: 0.88,
                is_others: false,
                name: "RightHalf".into(),
                rel_path: "RightHalf".into(),
                bytes: 50,
                is_dir: true,
                action: SunburstAction::EnterRow(0),
            },
            ArcSlice {
                depth: 0,
                top_key: 1,
                start_deg: 180.0,
                end_deg: 360.0,
                hue: 346.0,
                sat: 0.82,
                is_others: false,
                name: "LeftHalf".into(),
                rel_path: "LeftHalf".into(),
                bytes: 50,
                is_dir: false,
                action: SunburstAction::ToggleList,
            },
            ArcSlice {
                depth: 1,
                top_key: 0,
                start_deg: 0.0,
                end_deg: 90.0,
                hue: 216.0,
                sat: 0.88,
                is_others: false,
                name: "TopRightSub".into(),
                rel_path: "RightHalf › TopRightSub".into(),
                bytes: 25,
                is_dir: false,
                action: SunburstAction::ToggleList,
            },
        ];

        assert_eq!(
            m.hit_test(CGPoint::new(m.cx, m.cy), &slices),
            HitTarget::Center
        );
        let r0 = (m.rings[0].0 + m.rings[0].1) * 0.5;
        let r1 = (m.rings[1].0 + m.rings[1].1) * 0.5;
        // 3 o'clock (90°) -> RightHalf
        assert_eq!(
            m.hit_test(CGPoint::new(m.cx + r0, m.cy), &slices),
            HitTarget::Arc(0)
        );
        // 9 o'clock (270°) -> LeftHalf
        assert_eq!(
            m.hit_test(CGPoint::new(m.cx - r0, m.cy), &slices),
            HitTarget::Arc(1)
        );
        // 1:30 (45°) in Ring 1 -> TopRightSub
        let diag = r1 * std::f64::consts::FRAC_1_SQRT_2;
        assert_eq!(
            m.hit_test(CGPoint::new(m.cx + diag, m.cy - diag), &slices),
            HitTarget::Arc(2)
        );
        // Outside all rings -> None
        assert_eq!(m.hit_test(CGPoint::new(2.0, 2.0), &slices), HitTarget::None);
    }

    #[test]
    fn hsl_palette_produces_bounded_srgb_channels() {
        for (h, s) in PALETTE {
            for l in [0.35, 0.52, 0.78] {
                let (r, g, b) = hsl_to_rgb(h, s, l);
                assert!((0.0..=1.0).contains(&r));
                assert!((0.0..=1.0).contains(&g));
                assert!((0.0..=1.0).contains(&b));
            }
        }
        assert_eq!(fmt_pct(5, 10000), "< 0.1%");
        assert_eq!(fmt_pct(402, 1000), "40.2%");
    }
}
