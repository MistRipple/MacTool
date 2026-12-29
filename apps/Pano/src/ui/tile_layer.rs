use std::cell::RefCell;
use std::collections::HashMap;

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2::{AnyThread, MainThreadMarker, msg_send};
use objc2_app_kit::{
    NSBezierPath, NSBitmapImageRep, NSCalibratedRGBColorSpace, NSColor, NSFont,
    NSFontAttributeName, NSFontWeightMedium, NSFontWeightRegular, NSFontWeightSemibold,
    NSForegroundColorAttributeName, NSGraphicsContext, NSImageInterpolation, NSLineBreakMode,
    NSMutableParagraphStyle, NSParagraphStyleAttributeName, NSShadow, NSShadowAttributeName,
    NSTextAlignment, NSView,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGColor, CGContext, CGImage};
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString, NSValue};
use objc2_quartz_core::{
    CAAnimation, CABasicAnimation, CAGradientLayer, CAKeyframeAnimation, CALayer, CAMediaTiming,
    CAMediaTimingFunction, CATransform3D, NSValueCATransform3DAdditions, kCACornerCurveContinuous,
    kCAFilterTrilinear, kCAGravityResize, kCAGravityResizeAspect,
};

use crate::core::theme::ResolvedTheme;
use crate::ui::glass::{self, GlassStyle, PassThroughView};

/// Snaps a coordinate/length to an exact physical display pixel boundary (`1.0 / scale`) so
/// icons and Chinese glyph strokes NEVER straddle two Retina pixels.
#[inline]
pub fn snap_px(v: f64, scale: f64) -> f64 {
    let s = scale.max(1.0);
    (v * s).round() / s
}

#[inline]
pub fn snap_rect_px(r: CGRect, scale: f64) -> CGRect {
    CGRect::new(
        CGPoint::new(snap_px(r.origin.x, scale), snap_px(r.origin.y, scale)),
        CGSize::new(snap_px(r.size.width, scale), snap_px(r.size.height, scale)),
    )
}

type LabelStyleKey = (u16, u8, u16, u16, ResolvedTheme);
type LabelCacheEntry = (LabelStyleKey, Retained<CGImage>, f64);

struct LabelCache {
    map: HashMap<Box<str>, Vec<LabelCacheEntry>>,
    total: usize,
}

impl LabelCache {
    fn new() -> Self {
        Self {
            map: HashMap::new(),
            total: 0,
        }
    }

    /// Zero-allocation lookup by `&str` + style tuple.
    fn get(&self, text: &str, style: LabelStyleKey) -> Option<(Retained<CGImage>, f64)> {
        let list = self.map.get(text)?;
        list.iter()
            .find(|(k, _, _)| *k == style)
            .map(|(_, cg, w)| (cg.clone(), *w))
    }

    fn insert(&mut self, text: &str, style: LabelStyleKey, cg: Retained<CGImage>, w: f64) {
        if self.total >= 512 {
            self.map.clear();
            self.total = 0;
        }
        if let Some(list) = self.map.get_mut(text) {
            list.push((style, cg, w));
        } else {
            self.map.insert(text.into(), vec![(style, cg, w)]);
        }
        self.total += 1;
    }
}

thread_local! {
    /// Main-thread zero-allocation-hit cache of rendered SF Pro label `CGImage`s keyed by
    /// `(text -> [(font_x10, weight, max_w, scale_x10, is_dark)])`.
    static LABEL_CACHE: RefCell<LabelCache> = RefCell::new(LabelCache::new());
    /// Shared single 24×24pt Retina `×` badge glyph reused across all uninstallable app tiles (~2 KB total).
    static DELETE_BADGE_GLYPH: RefCell<Option<Retained<CGImage>>> = const { RefCell::new(None) };
    /// Cached Apple fluid deceleration timing curve reused across all 120Hz reflow/ghost animations.
    static FLUID_TIMING_CACHE: RefCell<Option<Retained<CAMediaTimingFunction>>> = const { RefCell::new(None) };
    /// Cached animation `NSString` keys to avoid per-tile ObjC allocations during 120Hz reflow.
    static SHIFT_KEY_CACHE: RefCell<Option<Retained<NSString>>> = const { RefCell::new(None) };
    static POS_KEYPATH_CACHE: RefCell<Option<Retained<NSString>>> = const { RefCell::new(None) };
}

/// Returns `true` for user-installed apps that can safely be moved to Trash (excludes SIP-protected `/System`).
pub fn is_uninstallable_app(path: &str) -> bool {
    if path.starts_with("/System/") {
        return false;
    }
    if path.ends_with("/Pano.app") {
        return false;
    }
    path.starts_with("/Applications/") || path.contains("/Applications/")
}

/// Scales a layer around its geometric center even when its `anchorPoint` is `(0, 0)` (AppKit NSView backing layers).
fn centered_layer_scale(layer: &CALayer, s: f64) -> CATransform3D {
    let b = layer.bounds();
    let cx = b.size.width * 0.5;
    let cy = b.size.height * 0.5;
    let to_origin = CATransform3D::new_translation(-cx, -cy, 0.0);
    let scaled = CATransform3D::new_scale(s, s, 1.0);
    let back = CATransform3D::new_translation(cx, cy, 0.0);
    to_origin.concat(scaled).concat(back)
}

/// Rotates a layer around its geometric center even when its `anchorPoint` is `(0, 0)`.
fn centered_layer_rotate(layer: &CALayer, radians: f64) -> CATransform3D {
    let b = layer.bounds();
    let cx = b.size.width * 0.5;
    let cy = b.size.height * 0.5;
    let to_origin = CATransform3D::new_translation(-cx, -cy, 0.0);
    let rot = CATransform3D::new_rotation(radians, 0.0, 0.0, 1.0);
    let back = CATransform3D::new_translation(cx, cy, 0.0);
    to_origin.concat(rot).concat(back)
}

/// Unified Plan A ("Quiet Fluid" / macOS HIG) motion language tokens:
/// every open, close, vanish, suction, landing, and reflow animation across Pano shares
/// ONE critically-damped (`ζ = 1.0`, zero overshoot) physics grammar and ONE easing curve.
pub mod motion {
    /// Critically-damped spring `(stiffness, damping)` for all entrances / expansions (~280ms).
    pub const SPRING_OPEN: (f64, f64) = (300.0, 34.64);
    /// Critically-damped spring `(stiffness, damping)` for all exits / collapses (~220ms).
    pub const SPRING_CLOSE: (f64, f64) = (400.0, 40.0);
    /// Critically-damped spring `(stiffness, damping)` for horizontal page transitions (~290ms).
    pub const SPRING_PAGE: (f64, f64) = (280.0, 33.47);

    /// GPU duration (seconds) for smooth reflow, landing glide, and calm folder absorb settle.
    pub const DUR_REFLOW: f64 = 0.26;
    /// GPU duration (seconds) for restrained shrink-dissolve vanish and folder suction.
    pub const DUR_EXIT: f64 = 0.22;
    /// GPU duration (seconds) for gentle bloom-in of newly unveiled tiles.
    pub const DUR_ENTER: f64 = 0.24;

    /// Unified restrained elevation scale while dragging an icon.
    pub const DRAG_LIFT_SCALE: f64 = 1.08;
    /// Unified target scale for a folder bubble preparing to absorb a dragged app.
    pub const FOLDER_MERGE_SCALE: f64 = 1.06;
    /// Restrained shrink scale when an app vanishes (delete / hide / remove from folder).
    pub const VANISH_SCALE: f64 = 0.65;
    /// Restrained shrink scale when a dragged app smoothly glides into a collapsed folder bubble.
    pub const SUCTION_SCALE: f64 = 0.48;
    /// Gentle starting scale when a newly created/unveiled tile blooms in.
    pub const POP_IN_SCALE: f64 = 0.90;
}

/// Apple's signature fluid ease-out deceleration curve (`cubic-bezier(0.22, 1.0, 0.36, 1.0)`):
/// snappy departure with a silky, cushioned, zero-overshoot landing — matched to `ζ = 1.0` springs.
/// Cached per-thread to avoid repeated ObjC object allocations during 120Hz reflows.
pub fn apple_fluid_timing() -> Retained<CAMediaTimingFunction> {
    FLUID_TIMING_CACHE.with(|slot| {
        if let Some(ref cached) = *slot.borrow() {
            return cached.clone();
        }
        let tf = CAMediaTimingFunction::functionWithControlPoints(0.22, 1.0, 0.36, 1.0);
        *slot.borrow_mut() = Some(tf.clone());
        tf
    })
}

fn cached_shift_key() -> Retained<NSString> {
    SHIFT_KEY_CACHE.with(|slot| {
        if let Some(ref s) = *slot.borrow() {
            return s.clone();
        }
        let s = NSString::from_str("pano.shift");
        *slot.borrow_mut() = Some(s.clone());
        s
    })
}

fn cached_position_keypath() -> Retained<NSString> {
    POS_KEYPATH_CACHE.with(|slot| {
        if let Some(ref s) = *slot.borrow() {
            return s.clone();
        }
        let s = NSString::from_str("position");
        *slot.borrow_mut() = Some(s.clone());
        s
    })
}

/// Smoothly translates a `CALayer` via `position` (decoupled from `transform` so jiggle rotation
/// never multiplies a cross-row translation vector into vertical thrashing!).
fn set_layer_position_animated(layer: &CALayer, target: CGPoint, animated: bool) {
    let key = cached_shift_key();
    let cur = layer.position();
    if (cur.x - target.x).abs() <= 0.1 && (cur.y - target.y).abs() <= 0.1 {
        if !animated {
            layer.removeAnimationForKey(&key);
        }
        return;
    }
    if !animated {
        layer.removeAnimationForKey(&key);
        layer.setPosition(target);
        return;
    }
    let from_pos = unsafe {
        let pres: Option<Retained<CALayer>> = msg_send![layer, presentationLayer];
        pres.map(|pl| pl.position()).unwrap_or(cur)
    };
    layer.setPosition(target);
    let keypath = cached_position_keypath();
    let anim = CABasicAnimation::animationWithKeyPath(Some(&keypath));
    unsafe {
        let v_from = NSValue::valueWithPoint(from_pos);
        let v_to = NSValue::valueWithPoint(target);
        anim.setFromValue(Some(v_from.as_ref()));
        anim.setToValue(Some(v_to.as_ref()));
    }
    anim.setDuration(motion::DUR_REFLOW);
    let timing = apple_fluid_timing();
    anim.setTimingFunction(Some(&timing));
    let base: &CAAnimation = anim.as_ref();
    layer.addAnimation_forKey(base, Some(&key));
}

/// Returns a `CALayer`'s live onscreen `position` (sampling `presentationLayer` if currently animating).
pub fn live_layer_position(layer: &CALayer) -> CGPoint {
    unsafe {
        let pres: Option<Retained<CALayer>> = msg_send![layer, presentationLayer];
        pres.map(|pl| pl.position())
            .unwrap_or_else(|| layer.position())
    }
}

/// Animates a transient ghost `CALayer` smoothly from `(from_pos, from_scale, from_opacity)` to
/// `(to_pos, to_scale, to_opacity)` purely on the GPU using Apple's fluid ease-out curve.
#[allow(clippy::too_many_arguments)]
pub fn animate_ghost_layer(
    layer: &CALayer,
    from_pos: CGPoint,
    to_pos: CGPoint,
    from_scale: f64,
    to_scale: f64,
    from_opacity: f32,
    to_opacity: f32,
    duration: f64,
) {
    let timing = apple_fluid_timing();

    // Commit final model state without implicit actions so there is zero snap-back when animations finish.
    layer.setPosition(to_pos);
    layer.setTransform(CATransform3D::new_scale(to_scale, to_scale, 1.0));
    layer.setOpacity(to_opacity);

    if (from_pos.x - to_pos.x).abs() > 0.25 || (from_pos.y - to_pos.y).abs() > 0.25 {
        let pos_anim =
            CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str("position")));
        unsafe {
            let v_from = NSValue::valueWithPoint(from_pos);
            let v_to = NSValue::valueWithPoint(to_pos);
            pos_anim.setFromValue(Some(v_from.as_ref()));
            pos_anim.setToValue(Some(v_to.as_ref()));
        }
        pos_anim.setDuration(duration);
        pos_anim.setTimingFunction(Some(&timing));
        layer.addAnimation_forKey(
            pos_anim.as_ref(),
            Some(&NSString::from_str("pano.ghost.pos")),
        );
    }

    if (from_scale - to_scale).abs() > 0.005 {
        let scale_anim =
            CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str("transform.scale")));
        let v_from = NSNumber::new_f64(from_scale);
        let v_to = NSNumber::new_f64(to_scale);
        unsafe {
            scale_anim.setFromValue(Some(v_from.as_ref()));
            scale_anim.setToValue(Some(v_to.as_ref()));
        }
        scale_anim.setDuration(duration);
        scale_anim.setTimingFunction(Some(&timing));
        layer.addAnimation_forKey(
            scale_anim.as_ref(),
            Some(&NSString::from_str("pano.ghost.scale")),
        );
    }

    if (from_opacity - to_opacity).abs() > 0.005 {
        let op_anim = CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str("opacity")));
        let v_from = NSNumber::new_f32(from_opacity);
        let v_to = NSNumber::new_f32(to_opacity);
        unsafe {
            op_anim.setFromValue(Some(v_from.as_ref()));
            op_anim.setToValue(Some(v_to.as_ref()));
        }
        op_anim.setDuration(duration * 0.92);
        op_anim.setTimingFunction(Some(&timing));
        layer.addAnimation_forKey(
            op_anim.as_ref(),
            Some(&NSString::from_str("pano.ghost.opacity")),
        );
    }
}

/// The identity used to build a tile is also the only identity it can activate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TileId {
    App(String),
    Folder(String),
}

#[derive(Clone, Copy)]
pub struct TileStyle {
    pub scale: f64,
    pub theme: ResolvedTheme,
}

pub(super) fn foreground(theme: ResolvedTheme, alpha: f64) -> Retained<NSColor> {
    match theme {
        ResolvedTheme::Light => NSColor::colorWithSRGBRed_green_blue_alpha(0.10, 0.11, 0.14, alpha),
        ResolvedTheme::Dark => NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, alpha),
    }
}

pub struct TileLabel {
    pub layer: Retained<CALayer>,
    text: String,
    frame: CGRect,
    font_size: f64,
    weight: LabelWeight,
}

impl TileLabel {
    pub(super) fn new(
        text: String,
        frame: CGRect,
        font_size: f64,
        weight: LabelWeight,
        style: TileStyle,
    ) -> Self {
        let label = Self {
            layer: CALayer::layer(),
            text,
            frame,
            font_size,
            weight,
        };
        label.redraw(style);
        label
    }

    pub(super) fn redraw(&self, style: TileStyle) {
        draw_label(
            &self.layer,
            &self.text,
            self.frame,
            self.font_size,
            self.weight,
            style,
        );
    }
}

/// Holds GPU layer + optional native `NSGlassEffectView` references for a single App or Folder tile.
pub struct TileNode {
    pub id: TileId,
    pub root: Retained<CALayer>,
    pub icon_holder: Retained<CALayer>,
    pub(super) raster_size: f64,
    pub label: TileLabel,
    pub glass_view: Option<Retained<NSView>>,
    pub root_base_pos: CGPoint,
    pub glass_base_pos: Option<CGPoint>,
    pub halo_layer: Retained<CALayer>,
    pub merge_ring: Retained<CALayer>,
    pub delete_badge: Option<Retained<CALayer>>,
    pub delete_badge_rect: Option<CGRect>,
    pub mini_layers: Vec<Retained<CALayer>>,
}

impl TileNode {
    pub(super) fn refresh_style(&self, style: TileStyle) {
        self.label.redraw(style);
        style_merge_ring(&self.merge_ring, style.theme);
    }

    pub fn set_pressed(&self, pressed: bool) {
        // Folder bubbles (`glass_view.is_some()`) should NEVER shrink before expanding —
        // they launch directly into the smooth Hero morph expansion!
        if self.glass_view.is_some() {
            return;
        }
        let s = if pressed { 0.95 } else { 1.0 };
        let t = CATransform3D::new_scale(s, s, 1.0);
        self.icon_holder.setTransform(t);
    }

    pub fn set_selected(&self, selected: bool) {
        self.halo_layer.setOpacity(if selected { 1.0 } else { 0.0 });
        let s = if selected { 1.035 } else { 1.0 };
        let t = CATransform3D::new_scale(s, s, 1.0);
        self.icon_holder.setTransform(t);
        if let Some(ref gv) = self.glass_view
            && let Some(layer) = gv.layer()
        {
            layer.setTransform(centered_layer_scale(&layer, s));
        }
    }

    pub fn set_merge_target(&self, active: bool) {
        self.merge_ring.setOpacity(if active { 1.0 } else { 0.0 });
        let s = if active {
            motion::FOLDER_MERGE_SCALE
        } else {
            1.0
        };
        let t = CATransform3D::new_scale(s, s, 1.0);
        self.icon_holder.setTransform(t);
        if let Some(ref gv) = self.glass_view
            && let Some(layer) = gv.layer()
        {
            layer.setTransform(centered_layer_scale(&layer, s));
        }
    }

    pub fn set_hidden_for_drag(&self, hidden: bool) {
        self.root.setOpacity(if hidden { 0.0 } else { 1.0 });
        if let Some(ref gv) = self.glass_view {
            gv.setHidden(hidden);
        }
    }

    /// Hides or restores a specific mini-icon inside a collapsed 3×3 folder bubble
    /// while that app is being dragged out of the folder (preserves global icon uniqueness).
    pub fn set_mini_icon_hidden(&self, idx: usize, hidden: bool) {
        if let Some(ml) = self.mini_layers.get(idx) {
            ml.setOpacity(if hidden { 0.0 } else { 1.0 });
        }
    }

    /// Smoothly translates this tile (both its CALayer and any native NSGlassEffectView)
    /// via `position` — completely decoupled from `transform` so jiggle rotation stays centered
    /// even when a tile wraps across row boundaries (`dx ≈ ±1800pt`).
    pub fn set_drag_shift(&self, dx: f64, dy: f64, animated: bool) {
        let root_target = CGPoint::new(self.root_base_pos.x + dx, self.root_base_pos.y + dy);
        set_layer_position_animated(&self.root, root_target, animated);
        if let (Some(gv), Some(gb)) = (&self.glass_view, self.glass_base_pos)
            && let Some(layer) = gv.layer()
        {
            let glass_target = CGPoint::new(gb.x + dx, gb.y + dy);
            set_layer_position_animated(&layer, glass_target, animated);
        }
    }

    /// FLIP reflow animation: smoothly glides this freshly built tile from its previous screen
    /// `position` into its new settled slot purely on `position` (100% compatible with jiggle!).
    pub fn animate_flip_from(
        &self,
        old_root_pos: CGPoint,
        old_glass_pos: Option<CGPoint>,
        duration: f64,
    ) {
        let timing = apple_fluid_timing();
        let key = NSString::from_str("pano.flip");

        if (old_root_pos.x - self.root_base_pos.x).abs() > 0.4
            || (old_root_pos.y - self.root_base_pos.y).abs() > 0.4
        {
            let anim =
                CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str("position")));
            unsafe {
                let v_from = NSValue::valueWithPoint(old_root_pos);
                let v_to = NSValue::valueWithPoint(self.root_base_pos);
                anim.setFromValue(Some(v_from.as_ref()));
                anim.setToValue(Some(v_to.as_ref()));
            }
            anim.setDuration(duration);
            anim.setTimingFunction(Some(&timing));
            self.root.addAnimation_forKey(anim.as_ref(), Some(&key));
        }

        if let (Some(gv), Some(new_gb), Some(old_gb)) =
            (&self.glass_view, self.glass_base_pos, old_glass_pos)
            && ((old_gb.x - new_gb.x).abs() > 0.4 || (old_gb.y - new_gb.y).abs() > 0.4)
            && let Some(layer) = gv.layer()
        {
            let anim =
                CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str("position")));
            unsafe {
                let v_from = NSValue::valueWithPoint(old_gb);
                let v_to = NSValue::valueWithPoint(new_gb);
                anim.setFromValue(Some(v_from.as_ref()));
                anim.setToValue(Some(v_to.as_ref()));
            }
            anim.setDuration(duration);
            anim.setTimingFunction(Some(&timing));
            layer.addAnimation_forKey(anim.as_ref(), Some(&key));
        }
    }

    /// Smoothly settles a freshly landed tile's icon from elevated drag scale (`from_scale`, e.g. `1.12`)
    /// down to `1.0`, while keeping `root`'s jiggle rotation completely undisturbed.
    pub fn animate_land_scale(&self, from_scale: f64, duration: f64) {
        let timing = apple_fluid_timing();
        let key = NSString::from_str("pano.land.scale");
        let anim =
            CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str("transform.scale")));
        let v_from = NSNumber::new_f64(from_scale);
        let v_to = NSNumber::new_f64(1.0);
        unsafe {
            anim.setFromValue(Some(v_from.as_ref()));
            anim.setToValue(Some(v_to.as_ref()));
        }
        anim.setDuration(duration);
        anim.setTimingFunction(Some(&timing));
        self.icon_holder
            .addAnimation_forKey(anim.as_ref(), Some(&key));

        if let Some(ref gv) = self.glass_view
            && let Some(layer) = gv.layer()
        {
            let g_anim =
                CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str("transform")));
            let t_from = centered_layer_scale(&layer, from_scale);
            let t_to = CATransform3D::new_scale(1.0, 1.0, 1.0);
            unsafe {
                let v0 = NSValue::valueWithCATransform3D(t_from);
                let v1 = NSValue::valueWithCATransform3D(t_to);
                g_anim.setFromValue(Some(v0.as_ref()));
                g_anim.setToValue(Some(v1.as_ref()));
            }
            g_anim.setDuration(duration);
            g_anim.setTimingFunction(Some(&timing));
            layer.addAnimation_forKey(g_anim.as_ref(), Some(&key));
        }
    }

    /// Gentle bloom-in for newly unveiled tiles (e.g. newly created folder or dissolved folder apps),
    /// matching Plan A's restrained `0.90 -> 1.0` zero-overshoot aesthetic.
    pub fn animate_pop_in(&self) {
        self.animate_land_scale(motion::POP_IN_SCALE, motion::DUR_ENTER);
        let timing = apple_fluid_timing();
        let op_anim = CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str("opacity")));
        let v_from = NSNumber::new_f32(0.0);
        let v_to = NSNumber::new_f32(1.0);
        unsafe {
            op_anim.setFromValue(Some(v_from.as_ref()));
            op_anim.setToValue(Some(v_to.as_ref()));
        }
        op_anim.setDuration(motion::DUR_ENTER);
        op_anim.setTimingFunction(Some(&timing));
        let key = NSString::from_str("pano.pop.opacity");
        self.root.addAnimation_forKey(op_anim.as_ref(), Some(&key));
        if let Some(ref gv) = self.glass_view
            && let Some(layer) = gv.layer()
        {
            layer.addAnimation_forKey(op_anim.as_ref(), Some(&key));
        }
    }

    /// Calm, zero-overshoot Plan A settle played on a collapsed folder bubble right as a dropped
    /// app glides into it (`FOLDER_MERGE_SCALE 1.06 -> 1.0`, matching `set_merge_target` seamlessly).
    pub fn animate_absorb_settle(&self) {
        self.animate_land_scale(motion::FOLDER_MERGE_SCALE, motion::DUR_REFLOW);
    }

    /// Toggles pure-GPU iOS/macOS Launchpad jiggle animation (`0.0%` CPU in WindowServer!)
    /// across the ENTIRE tile (icon, `×` badge, and label together) and reveals uninstall `×` badges.
    pub fn set_jiggle(&self, active: bool, phase_idx: usize) {
        let key = NSString::from_str("pano.jiggle");
        if let Some(ref badge) = self.delete_badge {
            badge.setHidden(!active);
        }
        if !active {
            self.root.removeAnimationForKey(&key);
            if let Some(ref gv) = self.glass_view
                && let Some(layer) = gv.layer()
            {
                layer.removeAnimationForKey(&key);
            }
            return;
        }

        let phase = ((phase_idx * 7 + 3) % 13) as f64 * 0.019;
        let is_folder = self.glass_view.is_some();
        let angle = if is_folder { 0.048 * 0.82 } else { 0.048 };
        let duration = if is_folder { 0.25 } else { 0.23 };

        // Animate `self.root` rotation purely on `transform.rotation.z` (translation lives on `position`!)
        let root_anim = CAKeyframeAnimation::animationWithKeyPath(Some(&NSString::from_str(
            "transform.rotation.z",
        )));
        let root_vals = NSArray::from_retained_slice(&[
            NSNumber::new_f64(-angle),
            NSNumber::new_f64(angle),
            NSNumber::new_f64(-angle),
        ]);
        unsafe {
            let raw: &NSArray<AnyObject> =
                &*(&*root_vals as *const NSArray<NSNumber> as *const NSArray<AnyObject>);
            root_anim.setValues(Some(raw));
        }
        root_anim.setDuration(duration);
        root_anim.setRepeatCount(f32::INFINITY);
        root_anim.setTimeOffset(phase);
        let root_base: &CAAnimation = root_anim.as_ref();
        self.root.addAnimation_forKey(root_base, Some(&key));

        // Folder tiles also own a live sibling `NSGlassEffectView` rotating around its own center
        if let Some(ref gv) = self.glass_view
            && let Some(layer) = gv.layer()
        {
            let anim =
                CAKeyframeAnimation::animationWithKeyPath(Some(&NSString::from_str("transform")));
            let t_neg = centered_layer_rotate(&layer, -angle);
            let t_pos = centered_layer_rotate(&layer, angle);
            let vals = unsafe {
                let v0 = NSValue::valueWithCATransform3D(t_neg);
                let v1 = NSValue::valueWithCATransform3D(t_pos);
                let v2 = NSValue::valueWithCATransform3D(t_neg);
                NSArray::from_retained_slice(&[v0, v1, v2])
            };
            unsafe {
                let raw: &NSArray<AnyObject> =
                    &*(&*vals as *const NSArray<NSValue> as *const NSArray<AnyObject>);
                anim.setValues(Some(raw));
            }
            anim.setDuration(duration);
            anim.setRepeatCount(f32::INFINITY);
            anim.setTimeOffset(phase);
            let base: &CAAnimation = anim.as_ref();
            layer.addAnimation_forKey(base, Some(&key));
        }
    }
}

fn set_layer_cgimage(layer: &CALayer, cg: &Retained<CGImage>) {
    unsafe {
        let raw_ptr = &**cg as *const objc2_core_graphics::CGImage as *const AnyObject;
        let _: () = msg_send![layer, setContents: raw_ptr];
        layer.setMinificationFilter(kCAFilterTrilinear);
        layer.setContentsGravity(kCAGravityResizeAspect);
    }
}

/// Assigns an exact 1:1 pixel-matched `CGImage` to a `CALayer` with `kCAGravityResize` and
/// hardware trilinear mipmapping so text and icons render at crisp native Retina acuity.
pub fn set_layer_cgimage_exact(layer: &CALayer, cg: &Retained<objc2_core_graphics::CGImage>) {
    unsafe {
        let raw_ptr = &**cg as *const objc2_core_graphics::CGImage as *const AnyObject;
        let _: () = msg_send![layer, setContents: raw_ptr];
        layer.setMinificationFilter(kCAFilterTrilinear);
        layer.setContentsGravity(kCAGravityResize);
    }
}

pub fn rgba_cgcolor(r: f64, g: f64, b: f64, a: f64) -> Retained<CGColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, a).CGColor()
}

#[inline]
pub fn rgba_tuple_cgcolor(c: (f64, f64, f64, f64)) -> Retained<CGColor> {
    rgba_cgcolor(c.0, c.1, c.2, c.3)
}

pub(super) fn tile_label_metrics(icon_size: f64) -> (f64, f64, f64) {
    let font_size = (icon_size * 0.125).clamp(11.5, 14.5);
    let label_h = (font_size + 7.5).ceil();
    let label_gap = (icon_size * 0.085).clamp(5.0, 11.0);
    (label_gap, label_h, font_size)
}

/// Shared vertical layout math for both App tiles and Folder tiles so icons, folders, and
/// labels align on the exact same horizontal baselines with zero clipping at any grid density.
pub fn tile_vertical_layout(cell_h: f64, icon_size: f64) -> (f64, f64, f64, f64) {
    let (label_gap, label_h, font_size) = tile_label_metrics(icon_size);
    let total_h = icon_size + label_gap + label_h;
    let icon_y = ((cell_h - total_h) * 0.48).max(2.0);
    let label_y = icon_y + icon_size + label_gap;
    (icon_y, label_y, label_h, font_size)
}

struct TileFrames {
    cell: CGRect,
    icon: CGRect,
    plate: CGRect,
    label: CGRect,
    font_size: f64,
}

impl TileFrames {
    fn new(cell: CGRect, icon_size: f64, scale: f64) -> Self {
        let cell = snap_rect_px(cell, scale);
        let icon_size = icon_size.round();
        let (icon_y, label_y, label_h, font_size) =
            tile_vertical_layout(cell.size.height, icon_size);
        let centered = |top: f64, width: f64, height: f64| {
            CGRect::new(
                CGPoint::new(
                    snap_px((cell.size.width - width) * 0.5, scale),
                    snap_px(top, scale),
                ),
                CGSize::new(width, height),
            )
        };
        let side = snap_px(icon_size * 0.88, scale);
        let label_w = (cell.size.width - 12.0).floor().max(36.0);
        Self {
            cell,
            icon: centered(icon_y, icon_size, icon_size),
            plate: centered(icon_y + (icon_size - side) * 0.5, side, side),
            label: centered(label_y, label_w, label_h),
            font_size,
        }
    }

    fn glass_frame(&self, page_offset: f64) -> CGRect {
        CGRect::new(
            CGPoint::new(
                page_offset + self.cell.origin.x + self.plate.origin.x,
                self.cell.origin.y + self.plate.origin.y,
            ),
            self.plate.size,
        )
    }

    fn badge(&self) -> (CGRect, CGRect) {
        let offset = (self.icon.size.width - self.plate.size.width) * 0.5 - 6.0;
        let local = CGRect::new(CGPoint::new(offset, offset), CGSize::new(24.0, 24.0));
        let mut hit = local;
        hit.origin.x += self.icon.origin.x;
        hit.origin.y += self.icon.origin.y;
        (local, hit)
    }
}

impl TileNode {
    pub(super) fn resize(&mut self, cell: CGRect, page_offset: f64, size: f64, style: TileStyle) {
        let frames = TileFrames::new(cell, size, style.scale);
        let folder = matches!(self.id, TileId::Folder(_));
        let holder = if folder { frames.plate } else { frames.icon };
        self.root.setFrame(frames.cell);
        self.root_base_pos = self.root.position();
        self.icon_holder
            .setBounds(CGRect::new(CGPoint::ZERO, holder.size));
        self.icon_holder.setPosition(CGPoint::new(
            holder.origin.x + holder.size.width * 0.5,
            holder.origin.y + holder.size.height * 0.5,
        ));
        layout_halo(&self.halo_layer, frames.plate);
        layout_ring(&self.merge_ring, holder, 8.0);
        if let Some(badge) = &self.delete_badge {
            let (local, hit) = frames.badge();
            badge.setFrame(local);
            self.delete_badge_rect = Some(hit);
        }
        if let Some(glass) = &self.glass_view {
            let side = frames.plate.size.width;
            glass.setFrame(frames.glass_frame(page_offset));
            glass::set_glass_corner_radius(glass, side * 0.225);
            self.glass_base_pos = glass.layer().map(|layer| layer.position());
            layout_mini_icons(&self.mini_layers, side, style.scale);
            self.set_selected(self.halo_layer.opacity() > 0.0);
        } else if folder
            && let Some(plate) =
                unsafe { self.icon_holder.sublayers() }.and_then(|layers| layers.firstObject())
        {
            let side = frames.plate.size.width;
            let ratio = side / plate.bounds().size.width;
            plate.setPosition(CGPoint::new(side * 0.5, side * 0.5));
            plate.setTransform(CATransform3D::new_scale(ratio, ratio, 1.0));
        }
        self.label.frame = frames.label;
        self.label.font_size = frames.font_size;
        self.label.redraw(style);
    }
}

/// Builds a GPU-backed App tile layer using a pre-cached `CGImage` icon + subtle drop shadow
/// + cached Retina label + optional hidden iOS-style uninstall `×` badge for jiggle mode.
pub fn build_app_tile_cg(
    path: &str,
    cell: CGRect,
    icon_size: f64,
    icon_cg: Option<&Retained<CGImage>>,
    label: String,
    uninstallable: bool,
    style: TileStyle,
) -> TileNode {
    let scale = style.scale;
    let frames = TileFrames::new(cell, icon_size, scale);
    let root = CALayer::layer();
    root.setFrame(frames.cell);

    let halo_layer = make_selection_halo(frames.plate);
    root.addSublayer(&halo_layer);

    let merge_ring = make_merge_ring(frames.icon, style.theme);
    root.addSublayer(&merge_ring);

    let icon_holder = CALayer::layer();
    icon_holder.setFrame(frames.icon);
    icon_holder.setShadowColor(Some(&rgba_cgcolor(0.0, 0.0, 0.0, 0.34)));
    icon_holder.setShadowOpacity(1.0);
    icon_holder.setShadowOffset(CGSize::new(0.0, 4.0));
    icon_holder.setShadowRadius(7.0);

    icon_holder.setContentsScale(scale);
    if let Some(cg) = icon_cg {
        set_layer_cgimage_exact(&icon_holder, cg);
    }

    let (delete_badge, delete_badge_rect) = if uninstallable {
        let (local, hit) = frames.badge();
        let badge = make_delete_badge_layer(local, scale);
        badge.setHidden(true);
        icon_holder.addSublayer(&badge);
        (Some(badge), Some(hit))
    } else {
        (None, None)
    };

    root.addSublayer(&icon_holder);

    let label = TileLabel::new(
        label,
        frames.label,
        frames.font_size,
        LabelWeight::Semibold,
        style,
    );
    root.addSublayer(&label.layer);

    let root_base_pos = root.position();
    TileNode {
        id: TileId::App(path.to_owned()),
        raster_size: icon_size,
        root,
        icon_holder,
        label,
        glass_view: None,
        root_base_pos,
        glass_base_pos: None,
        halo_layer,
        merge_ring,
        delete_badge,
        delete_badge_rect,
        mini_layers: Vec::new(),
    }
}

/// Builds an authentic macOS 26/27 Liquid Glass 3×3 Folder tile:
/// uses Apple's genuine hardware `NSGlassEffectView` (Clear style) when available,
/// falling back gracefully to our `CALayer` Liquid Glass squircle on older macOS.
#[allow(clippy::too_many_arguments)]
pub fn build_folder_tile(
    cell: CGRect,
    page_offset_x: f64,
    icon_size: f64,
    mini_icons: &[Retained<CGImage>],
    folder: &crate::core::model::FolderItem,
    style: TileStyle,
    host_view: Option<&NSView>,
    mtm: MainThreadMarker,
) -> TileNode {
    let scale = style.scale;
    let frames = TileFrames::new(cell, icon_size, scale);
    let root = CALayer::layer();
    root.setFrame(frames.cell);
    let plate_rect = frames.plate;
    let plate_size = plate_rect.size.width;

    let halo_layer = make_selection_halo(plate_rect);
    root.addSublayer(&halo_layer);

    let merge_ring = make_merge_ring(plate_rect, style.theme);
    root.addSublayer(&merge_ring);

    let icon_holder = CALayer::layer();
    icon_holder.setFrame(plate_rect);

    let mut glass_view_out: Option<Retained<NSView>> = None;
    let mut mini_layers: Vec<Retained<CALayer>> = Vec::new();

    // Try native macOS 26/27 NSGlassEffectView (genuine Apple Liquid Glass!)
    if let Some(host) = host_view {
        let view_frame = frames.glass_frame(page_offset_x);
        if let Some(gv) =
            glass::create_glass_effect_view(view_frame, plate_size * 0.225, GlassStyle::Clear, mtm)
        {
            let content = PassThroughView::new(
                CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(plate_size, plate_size)),
                mtm,
            );
            content.setAutoresizingMask(
                objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable
                    | objc2_app_kit::NSAutoresizingMaskOptions::ViewHeightSizable,
            );
            if let Some(content_layer) = content.layer() {
                mini_layers =
                    add_mini_icons_to_layer(&content_layer, plate_size, mini_icons, scale);
            }
            glass::set_glass_content_view(&gv, &content);
            host.addSubview(&gv);
            glass_view_out = Some(gv);
        }
    }

    // Fallback for macOS < 26
    if glass_view_out.is_none() {
        icon_holder.setShadowColor(Some(&rgba_cgcolor(0.0, 0.0, 0.0, 0.20)));
        icon_holder.setShadowOpacity(1.0);
        icon_holder.setShadowOffset(CGSize::new(0.0, 4.0));
        icon_holder.setShadowRadius(10.0);

        let plate = build_liquid_glass_plate(
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(plate_size, plate_size)),
            plate_size * 0.225,
            0.08,
            0.08,
            scale,
        );
        mini_layers = add_mini_icons_to_layer(&plate, plate_size, mini_icons, scale);
        icon_holder.addSublayer(&plate);
    }

    root.addSublayer(&icon_holder);

    let label = TileLabel::new(
        folder.name.clone(),
        frames.label,
        frames.font_size,
        LabelWeight::Semibold,
        style,
    );
    root.addSublayer(&label.layer);

    let root_base_pos = root.position();
    let glass_base_pos = glass_view_out
        .as_ref()
        .and_then(|gv| gv.layer())
        .map(|l| l.position());
    TileNode {
        id: TileId::Folder(folder.id.clone()),
        raster_size: 0.0,
        root,
        icon_holder,
        label,
        glass_view: glass_view_out,
        root_base_pos,
        glass_base_pos,
        halo_layer,
        merge_ring,
        delete_badge: None,
        delete_badge_rect: None,
        mini_layers,
    }
}

fn add_mini_icons_to_layer(
    parent: &CALayer,
    plate_size: f64,
    mini_icons: &[Retained<CGImage>],
    scale: f64,
) -> Vec<Retained<CALayer>> {
    let mut out = Vec::with_capacity(mini_icons.len().min(9));
    for image in mini_icons.iter().take(9) {
        let layer = CALayer::layer();
        layer.setContentsScale(scale);
        set_layer_cgimage_exact(&layer, image);
        parent.addSublayer(&layer);
        out.push(layer);
    }
    layout_mini_icons(&out, plate_size, scale);
    out
}

fn layout_mini_icons(layers: &[Retained<CALayer>], plate_size: f64, scale: f64) {
    let pad = snap_px(plate_size * 0.12, scale);
    let gap = snap_px(plate_size * 0.062, scale);
    let inner = plate_size - pad * 2.0;
    let mini_s = snap_px((inner - gap * 2.0) / 3.0, scale);
    for (idx, layer) in layers.iter().enumerate() {
        let col = idx % 3;
        let row = idx / 3;
        layer.setFrame(CGRect::new(
            CGPoint::new(
                snap_px(pad + col as f64 * (mini_s + gap), scale),
                snap_px(pad + row as f64 * (mini_s + gap), scale),
            ),
            CGSize::new(mini_s, mini_s),
        ));
    }
}

/// Creates a macOS Liquid Glass continuous-squircle layer with translucent glass body
/// and signature luminous top & bottom specular rim highlights.
pub fn build_liquid_glass_plate(
    bounds: CGRect,
    corner_radius: f64,
    light_alpha: f64,
    dark_alpha: f64,
    scale: f64,
) -> Retained<CALayer> {
    let plate = CALayer::layer();
    plate.setFrame(bounds);
    plate.setCornerRadius(corner_radius);
    plate.setCornerCurve(unsafe { kCACornerCurveContinuous });
    plate.setMasksToBounds(true);
    plate.setContentsScale(scale);

    let grad = CAGradientLayer::layer();
    grad.setFrame(CGRect::new(CGPoint::new(0.0, 0.0), bounds.size));
    let c_top = rgba_cgcolor(1.0, 1.0, 1.0, light_alpha);
    let c_mid = rgba_cgcolor(0.05, 0.07, 0.12, dark_alpha);
    let c_bot = rgba_cgcolor(1.0, 1.0, 1.0, light_alpha * 0.7);
    unsafe {
        let arr = NSArray::from_slice(&[
            &*(&*c_top as *const CGColor as *const AnyObject),
            &*(&*c_mid as *const CGColor as *const AnyObject),
            &*(&*c_bot as *const CGColor as *const AnyObject),
        ]);
        grad.setColors(Some(&arr));
    }
    grad.setStartPoint(CGPoint::new(0.5, 0.0));
    grad.setEndPoint(CGPoint::new(0.5, 1.0));
    plate.addSublayer(&grad);

    // Subtle full perimeter glass rim
    plate.setBorderWidth(0.75);
    plate.setBorderColor(Some(&rgba_cgcolor(1.0, 1.0, 1.0, 0.24)));

    // Signature Liquid Glass top & bottom luminous specular shimmer bars
    let shimmer_h = (bounds.size.height * 0.022).clamp(1.2, 2.0);
    let inset_x = corner_radius * 0.72;
    let shimmer_w = (bounds.size.width - inset_x * 2.0).max(8.0);

    for (y, peak) in [(0.5, 0.72), (bounds.size.height - shimmer_h - 0.5, 0.58)] {
        let rim = CAGradientLayer::layer();
        rim.setFrame(CGRect::new(
            CGPoint::new(inset_x, y),
            CGSize::new(shimmer_w, shimmer_h),
        ));
        let c0 = rgba_cgcolor(1.0, 1.0, 1.0, 0.0);
        let c1 = rgba_cgcolor(1.0, 1.0, 1.0, peak);
        let c2 = rgba_cgcolor(1.0, 1.0, 1.0, 0.0);
        unsafe {
            let arr = NSArray::from_slice(&[
                &*(&*c0 as *const CGColor as *const AnyObject),
                &*(&*c1 as *const CGColor as *const AnyObject),
                &*(&*c2 as *const CGColor as *const AnyObject),
            ]);
            rim.setColors(Some(&arr));
        }
        rim.setStartPoint(CGPoint::new(0.0, 0.5));
        rim.setEndPoint(CGPoint::new(1.0, 0.5));
        let locs = NSArray::from_retained_slice(&[
            NSNumber::new_f64(0.0),
            NSNumber::new_f64(0.5),
            NSNumber::new_f64(1.0),
        ]);
        rim.setLocations(Some(&locs));
        plate.addSublayer(&rim);
    }

    plate
}

/// Builds a floating dragged tile `CALayer` (either App or Folder) for 120Hz cursor tracking.
pub fn build_drag_preview_layer(
    size: f64,
    app_icon: Option<&Retained<CGImage>>,
    folder_icons: Option<&[Retained<CGImage>]>,
    scale: f64,
) -> Retained<CALayer> {
    let holder = CALayer::layer();
    holder.setBounds(CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(size, size)));
    holder.setShadowColor(Some(&rgba_cgcolor(0.0, 0.0, 0.0, 0.42)));
    holder.setShadowOpacity(1.0);
    holder.setShadowOffset(CGSize::new(0.0, 10.0));
    holder.setShadowRadius(18.0);

    if let Some(cg) = app_icon {
        let img = CALayer::layer();
        img.setFrame(CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(size, size)));
        img.setContentsScale(scale);
        set_layer_cgimage(&img, cg);
        holder.addSublayer(&img);
    } else if let Some(minis) = folder_icons {
        let plate = build_liquid_glass_plate(
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(size, size)),
            size * 0.225,
            0.12,
            0.08,
            scale,
        );
        let pad = size * 0.125;
        let gap = size * 0.055;
        let mini_s = (size - pad * 2.0 - gap * 2.0) / 3.0;
        for (idx, cg) in minis.iter().take(9).enumerate() {
            let ml = CALayer::layer();
            ml.setFrame(CGRect::new(
                CGPoint::new(
                    pad + (idx % 3) as f64 * (mini_s + gap),
                    pad + (idx / 3) as f64 * (mini_s + gap),
                ),
                CGSize::new(mini_s, mini_s),
            ));
            ml.setContentsScale(scale);
            set_layer_cgimage(&ml, cg);
            plate.addSublayer(&ml);
        }
        holder.addSublayer(&plate);
    }

    holder
}

/// Measures exact single-line width and glyph line height for adaptive inline rename pills.
pub fn measure_text_size(text: &str, font: &NSFont) -> CGSize {
    let keys: [&NSString; 1] = unsafe { [NSFontAttributeName] };
    let values: [&AnyObject; 1] = [font.as_ref()];
    let attrs = NSDictionary::from_slices(&keys, &values);
    let sample = if text.is_empty() { "测" } else { text };
    let ns_text = NSString::from_str(sample);
    let measured =
        unsafe { objc2_app_kit::NSStringDrawing::sizeWithAttributes(&*ns_text, Some(&attrs)) };
    let ref_ns = NSString::from_str("测Ag");
    let line_h = unsafe {
        objc2_app_kit::NSStringDrawing::sizeWithAttributes(&*ref_ns, Some(&attrs)).height
    };
    CGSize::new(
        if text.is_empty() { 0.0 } else { measured.width },
        line_h.max(measured.height),
    )
}

#[derive(Clone, Copy)]
pub enum LabelWeight {
    Regular,
    Medium,
    Semibold,
}

/// Renders a crisp, Retina-sharp, shadow-backed SF Pro label into a tight 8-bit sRGB `CALayer`
/// texture, reusing `LABEL_CACHE` so opening/switching folders does zero CoreText rasterization.
fn draw_label(
    layer: &CALayer,
    text: &str,
    frame: CGRect,
    font_size: f64,
    weight: LabelWeight,
    style: TileStyle,
) {
    let s = style.scale.max(1.0);
    let max_w = frame.size.width.ceil().max(4.0);
    let h = frame.size.height.ceil().max(4.0);
    let weight_id: u8 = match weight {
        LabelWeight::Regular => 0,
        LabelWeight::Medium => 1,
        LabelWeight::Semibold => 2,
    };
    let style_key: LabelStyleKey = (
        (font_size * 10.0).round() as u16,
        weight_id,
        max_w as u16,
        (s * 10.0).round() as u16,
        style.theme,
    );

    if let Some((cg, cached_w)) = LABEL_CACHE.with(|c| c.borrow().get(text, style_key)) {
        let tight_frame = CGRect::new(
            CGPoint::new(
                snap_px(frame.origin.x + (frame.size.width - cached_w) * 0.5, s),
                snap_px(frame.origin.y, s),
            ),
            CGSize::new(cached_w, h),
        );
        layer.setFrame(tight_frame);
        layer.setContentsScale(s);
        set_layer_cgimage_exact(layer, &cg);
        return;
    }

    let font = match weight {
        LabelWeight::Regular => {
            NSFont::systemFontOfSize_weight(font_size, unsafe { NSFontWeightRegular })
        }
        LabelWeight::Medium => {
            NSFont::systemFontOfSize_weight(font_size, unsafe { NSFontWeightMedium })
        }
        LabelWeight::Semibold => {
            NSFont::systemFontOfSize_weight(font_size, unsafe { NSFontWeightSemibold })
        }
    };
    let color = NSColor::whiteColor();
    let para = NSMutableParagraphStyle::new();
    para.setAlignment(NSTextAlignment::Center);
    para.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);

    // Tight, crisp macOS Launchpad text shadow (preserves razor-sharp CJK strokes with zero dark smudge)
    let (offset, blur, opacity) = match style.theme {
        ResolvedTheme::Light => (-0.5, 1.4, 0.72),
        ResolvedTheme::Dark => (-0.75, 1.6, 0.48),
    };
    let shadow = NSShadow::new();
    shadow.setShadowOffset(CGSize::new(0.0, offset));
    shadow.setShadowBlurRadius(blur);
    let shadow_color = NSColor::blackColor().colorWithAlphaComponent(opacity);
    shadow.setShadowColor(Some(&shadow_color));

    let keys: [&NSString; 4] = unsafe {
        [
            NSFontAttributeName,
            NSForegroundColorAttributeName,
            NSParagraphStyleAttributeName,
            NSShadowAttributeName,
        ]
    };
    let values: [&AnyObject; 4] = [
        font.as_ref(),
        color.as_ref(),
        para.as_ref(),
        shadow.as_ref(),
    ];
    let attrs = NSDictionary::from_slices(&keys, &values);
    let ns_text = NSString::from_str(text);

    // Crop texture width tightly to measured text width (+ shadow margin) on exact integer points.
    let measured =
        unsafe { objc2_app_kit::NSStringDrawing::sizeWithAttributes(&*ns_text, Some(&attrs)) };
    let w = (measured.width.ceil() + 12.0).clamp(24.0, max_w).ceil();
    let tight_frame = CGRect::new(
        CGPoint::new(
            snap_px(frame.origin.x + (frame.size.width - w) * 0.5, s),
            snap_px(frame.origin.y, s),
        ),
        CGSize::new(w, h),
    );

    layer.setFrame(tight_frame);
    layer.setContentsScale(s);

    if let Some(cg) = render_srgb_bitmap(CGSize::new(w, h), s, || {
        let draw_rect = CGRect::new(CGPoint::new(0.0, 1.0), CGSize::new(w, h - 1.0));
        unsafe {
            objc2_app_kit::NSStringDrawing::drawInRect_withAttributes(
                &*ns_text,
                draw_rect,
                Some(&attrs),
            );
        }
    }) {
        set_layer_cgimage_exact(layer, &cg);
        LABEL_CACHE.with(|c| {
            c.borrow_mut().insert(text, style_key, cg, w);
        });
    }
}

/// Renders drawing commands into a compact 8-bit sRGB `CGImage` at Retina `scale`, avoiding
/// deprecated `NSImage::lockFocus()` and 16-bit Display P3 floating-point buffers.
fn render_srgb_bitmap(
    pt_size: CGSize,
    scale: f64,
    draw: impl FnOnce(),
) -> Option<Retained<objc2_core_graphics::CGImage>> {
    autoreleasepool(|_| {
        let s = scale.max(1.0);
        let px_w = (pt_size.width * s).ceil().max(1.0) as isize;
        let px_h = (pt_size.height * s).ceil().max(1.0) as isize;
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
                NSCalibratedRGBColorSpace,
                0,
                0,
            )
        }?;
        rep.setSize(pt_size);
        let ctx = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep)?;
        let prev = NSGraphicsContext::currentContext();
        NSGraphicsContext::setCurrentContext(Some(&ctx));
        ctx.setShouldAntialias(true);
        ctx.setImageInterpolation(NSImageInterpolation::High);
        let cg_ctx = ctx.CGContext();
        CGContext::set_allows_antialiasing(Some(&cg_ctx), true);
        CGContext::set_should_antialias(Some(&cg_ctx), true);
        CGContext::set_allows_font_smoothing(Some(&cg_ctx), true);
        CGContext::set_should_smooth_fonts(Some(&cg_ctx), true);
        CGContext::set_allows_font_subpixel_positioning(Some(&cg_ctx), true);
        CGContext::set_should_subpixel_position_fonts(Some(&cg_ctx), true);
        CGContext::set_allows_font_subpixel_quantization(Some(&cg_ctx), true);
        CGContext::set_should_subpixel_quantize_fonts(Some(&cg_ctx), true);
        draw();
        ctx.flushGraphics();
        NSGraphicsContext::setCurrentContext(prev.as_deref());
        rep.CGImage()
    })
}

/// Renders a crisp Retina glyph (magnifying glass, settings gear, or clear ×) into a `CALayer`.
pub(super) fn draw_search_glyph(layer: &CALayer, kind: SearchGlyph, scale: f64) {
    let edge = match kind {
        SearchGlyph::Magnifier => 16.0,
        SearchGlyph::Settings | SearchGlyph::Clear => 18.0,
    };
    let size = CGSize::new(edge, edge);
    layer.setBounds(CGRect::new(CGPoint::new(0.0, 0.0), size));
    layer.setContentsScale(scale);

    if let Some(cg) = render_srgb_bitmap(size, scale, || {
        let cx = size.width * 0.5;
        let cy = size.height * 0.5;
        let white = NSColor::whiteColor();
        white.setStroke();
        match kind {
            SearchGlyph::Magnifier => {
                let r = 4.4;
                let lens = NSBezierPath::bezierPathWithOvalInRect(CGRect::new(
                    CGPoint::new(cx - r - 1.0, cy - r + 1.0),
                    CGSize::new(r * 2.0, r * 2.0),
                ));
                lens.setLineWidth(1.4);
                lens.stroke();
                let handle = NSBezierPath::bezierPath();
                handle.moveToPoint(CGPoint::new(cx + 2.2, cy - 2.2));
                handle.lineToPoint(CGPoint::new(cx + 5.6, cy - 5.6));
                handle.setLineWidth(1.5);
                handle.stroke();
            }
            SearchGlyph::Settings => {
                let outer = NSBezierPath::bezierPathWithOvalInRect(CGRect::new(
                    CGPoint::new(cx - 6.0, cy - 6.0),
                    CGSize::new(12.0, 12.0),
                ));
                outer.setLineWidth(1.25);
                outer.stroke();

                let inner = NSBezierPath::bezierPathWithOvalInRect(CGRect::new(
                    CGPoint::new(cx - 2.3, cy - 2.3),
                    CGSize::new(4.6, 4.6),
                ));
                inner.setLineWidth(1.25);
                inner.stroke();

                for i in 0..6 {
                    let ang = (i as f64) * std::f64::consts::PI / 3.0;
                    let p = NSBezierPath::bezierPath();
                    p.moveToPoint(CGPoint::new(cx + ang.cos() * 4.0, cy + ang.sin() * 4.0));
                    p.lineToPoint(CGPoint::new(cx + ang.cos() * 6.0, cy + ang.sin() * 6.0));
                    p.setLineWidth(1.15);
                    p.stroke();
                }
            }
            SearchGlyph::Clear => {
                white.colorWithAlphaComponent(0.24).setFill();
                let bg = NSBezierPath::bezierPathWithOvalInRect(CGRect::new(
                    CGPoint::new(cx - 7.0, cy - 7.0),
                    CGSize::new(14.0, 14.0),
                ));
                bg.fill();
                let cross = NSBezierPath::bezierPath();
                cross.moveToPoint(CGPoint::new(cx - 3.0, cy - 3.0));
                cross.lineToPoint(CGPoint::new(cx + 3.0, cy + 3.0));
                cross.moveToPoint(CGPoint::new(cx + 3.0, cy - 3.0));
                cross.lineToPoint(CGPoint::new(cx - 3.0, cy + 3.0));
                cross.setLineWidth(1.3);
                cross.stroke();
            }
        }
    }) {
        set_layer_cgimage(layer, &cg);
    }
}

#[derive(Clone, Copy)]
pub enum SearchGlyph {
    Magnifier,
    Settings,
    Clear,
}

/// Tight, concentric macOS squircle selection cushion hugging only the icon plate
/// (matching native Launchpad / LaunchOS focus style instead of a bulky full-cell box).
fn make_selection_halo(plate_rect: CGRect) -> Retained<CALayer> {
    let halo = CALayer::layer();
    layout_halo(&halo, plate_rect);
    halo.setCornerCurve(unsafe { kCACornerCurveContinuous });
    halo.setBackgroundColor(Some(&rgba_cgcolor(0.0, 0.0, 0.0, 0.26)));
    halo.setBorderWidth(1.0);
    halo.setBorderColor(Some(&rgba_cgcolor(1.0, 1.0, 1.0, 0.16)));
    halo.setOpacity(0.0);
    halo
}

fn make_delete_badge_layer(frame: CGRect, scale: f64) -> Retained<CALayer> {
    let badge = CALayer::layer();
    badge.setFrame(frame);
    badge.setCornerRadius(frame.size.width * 0.5);
    badge.setBackgroundColor(Some(&rgba_cgcolor(0.16, 0.17, 0.22, 0.88)));
    badge.setBorderWidth(1.0);
    badge.setBorderColor(Some(&rgba_cgcolor(1.0, 1.0, 1.0, 0.42)));
    badge.setShadowColor(Some(&rgba_cgcolor(0.0, 0.0, 0.0, 0.42)));
    badge.setShadowOpacity(1.0);
    badge.setShadowOffset(CGSize::new(0.0, 1.5));
    badge.setShadowRadius(3.5);
    badge.setContentsScale(scale);

    let glyph = DELETE_BADGE_GLYPH.with(|slot| {
        if let Some(ref cg) = *slot.borrow() {
            return Some(cg.clone());
        }
        let s = CGSize::new(24.0, 24.0);
        let created = render_srgb_bitmap(s, scale, || {
            let cx = 12.0;
            let cy = 12.0;
            NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.96).setStroke();
            let cross = NSBezierPath::bezierPath();
            cross.moveToPoint(CGPoint::new(cx - 4.2, cy - 4.2));
            cross.lineToPoint(CGPoint::new(cx + 4.2, cy + 4.2));
            cross.moveToPoint(CGPoint::new(cx + 4.2, cy - 4.2));
            cross.lineToPoint(CGPoint::new(cx - 4.2, cy + 4.2));
            cross.setLineWidth(1.9);
            cross.stroke();
        });
        if let Some(ref cg) = created {
            *slot.borrow_mut() = Some(cg.clone());
        }
        created
    });
    if let Some(cg) = glyph {
        set_layer_cgimage(&badge, &cg);
    }
    badge
}

fn layout_halo(halo: &CALayer, plate: CGRect) {
    layout_ring(halo, plate, (plate.size.width * 0.11).clamp(8.0, 12.0));
}

fn layout_ring(ring: &CALayer, icon_rect: CGRect, pad: f64) {
    let frame = CGRect::new(
        CGPoint::new(icon_rect.origin.x - pad, icon_rect.origin.y - pad),
        CGSize::new(
            icon_rect.size.width + pad * 2.0,
            icon_rect.size.height + pad * 2.0,
        ),
    );
    ring.setFrame(frame);
    ring.setCornerRadius(frame.size.width * 0.24);
}

fn make_merge_ring(icon_rect: CGRect, theme: ResolvedTheme) -> Retained<CALayer> {
    let ring = CALayer::layer();
    layout_ring(&ring, icon_rect, 8.0);
    ring.setCornerCurve(unsafe { kCACornerCurveContinuous });
    style_merge_ring(&ring, theme);
    ring.setBorderWidth(1.8);
    ring.setOpacity(0.0);
    ring
}

fn style_merge_ring(ring: &CALayer, theme: ResolvedTheme) {
    ring.setBackgroundColor(Some(&foreground(theme, 0.18).CGColor()));
    ring.setBorderColor(Some(&foreground(theme, 0.68).CGColor()));
}
