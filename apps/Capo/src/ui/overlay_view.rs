//! Fullscreen per-display capture overlay view:
//! - Strict Velo-style Layer-Hosting Separation (`backdrop_host_view` hosts the frozen `CGImage`
//!   via `CALayer` with `CATransaction::setDisableActions(true)`)
//! - EvenOdd dim mask, smart Z-order window snap preview, 8 resize handles, 1px/10px keyboard nudging
//! - Sharp 15x15 pixel Color Loupe with `C` copy & `Shift` format cycle (HEX/RGB/P3/HSL)
//! - Vector annotations, redaction, spotlight and local Vision text selection with undo/redo for edits
//! - Embedded native `NSTextView` with full Chinese IME (`hasMarkedText()`) protection

mod keyboard;
mod pointer;
mod review;
use review::Review;
mod toolbar;

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;

use block2::RcBlock;
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{
    AnyThread, DeclaredClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send,
};
use objc2_app_kit::{
    NSBezierPath, NSColor, NSCursor, NSEvent, NSEventModifierFlags, NSFont, NSGraphicsContext,
    NSStringDrawing, NSStringNSExtendedStringDrawing, NSTextDelegate, NSTextView,
    NSTextViewDelegate, NSTrackingArea, NSTrackingAreaOptions, NSView,
};
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGContext, CGDirectDisplayID, CGImage, CGInterpolationQuality, CGLineCap, CGLineJoin,
    CGWindowID,
};
use objc2_foundation::{
    NSDictionary, NSNotification, NSObject, NSObjectProtocol, NSString, NSTimer,
};
use objc2_quartz_core::{CALayer, CATransaction, kCAGravityResize};

use crate::core::annotation::{
    AnnotationDocument, AnnotationItem, AnnotationKind, AnnotationTool, RedactMode, RedactStyle,
    RgbaColor, SpotlightShape, constrain_square,
};
use crate::core::geometry::{
    Point, Rect, ResizeHandle, Size, apply_resize_handle, display_flipped_rect_to_global_appkit,
    global_appkit_point_to_display_flipped, hit_test_resize_handle, nudge_rect, place_loupe_rect,
    place_toolbar_rect,
};
use crate::core::pixel_ops::{ColorFormat, Rgb8, RgbaBuffer};
use crate::core::settings::current_lang;
use crate::platform::capture::DisplayCapture;
use crate::platform::ocr::{
    OcrResult, OcrSelection, point_hits_ocr_text, select_all_ocr, select_ocr_by_drag,
    select_ocr_line_at, start_ocr,
};
use crate::platform::pasteboard::{
    ANNOTATION_LINE_PADDING, ANNOTATION_VERTICAL_INSET, draw_spotlight_veil,
    draw_vector_annotation, loupe_color_space, render_annotated_crop, render_crop_with_draft,
    render_live_redact_preview, rgba_to_cgimage, sample_loupe_in_space,
};
use crate::platform::window_snap::{SnapCandidate, pick_snap_rect};
use crate::ui::configure_hdr_preview_layer;
use crate::ui::toolbar::{CapoToolbarView, ToolbarEvent};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayInitialMode {
    Snapshot,
    ScrollPick,
    RecordPick,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum OverlayFocus {
    Other,
    Hover,
    Selection,
    KeySelection,
}

pub enum OverlayAction {
    Copy(CFRetained<CGImage>),
    Save(CFRetained<CGImage>),
    CopyText(String),
    OpenOcrPanel(OcrResult),
    Pin {
        image: CFRetained<CGImage>,
        global_appkit_rect: Rect,
        backing_scale: f64,
    },
    CopyColor(String),
    /// Resolve keyboard focus after hovering or clearing a selection on this display.
    HoverDisplay(CGDirectDisplayID),
    CancelFromEmptyDisplay(CGDirectDisplayID),
    ExportFailed,
    StartScrollCapture {
        display_id: CGDirectDisplayID,
        local_rect: Rect,
        global_appkit_rect: Rect,
        backing_scale: f64,
    },
    StartRecording {
        display_id: CGDirectDisplayID,
        local_rect: Rect,
        global_appkit_rect: Rect,
        backing_scale: f64,
    },
    Cancel,
}

#[derive(Debug, Clone)]
enum DragOperation {
    None,
    Selecting {
        origin: Point,
        moved: bool,
    },
    MovingSelection {
        start_cursor: Point,
        initial_rect: Rect,
    },
    ResizingSelection {
        handle: ResizeHandle,
        initial_rect: Rect,
    },
    DrawingAnnotation {
        start_rel: Point,
        current_rel: Point,
        constrain_shape: bool,
        // A nonempty path preserves a pen or freehand redaction gesture through mouse-up.
        freehand_rel: Vec<Point>,
    },
    MovingAnnotation {
        id: u64,
        start_rel: Point,
        before: AnnotationItem,
    },
    SelectingOcrText {
        start: Point,
        current: Point,
        moved: bool,
    },
}

const CLICK_DRAG_THRESHOLD: f64 = 6.0;

struct SharedOverlayState {
    display_id: CGDirectDisplayID,
    screen_appkit_frame: Rect,
    display_local_bounds: Rect,
    backing_scale: f64,
    mode: OverlayInitialMode,
    double_click_copies: bool,
    review: Option<Review>,

    source_image: CFRetained<CGImage>,
    source_is_hdr: bool,

    snap_candidates: Vec<SnapCandidate>,
    snap_cycle_index: usize,
    last_top_snap_window_id: Option<CGWindowID>,
    snap_match_count: usize,
    hovered_snap: Option<(Rect, Option<String>)>,

    selection: Option<Rect>,
    cursor: Point,
    mouse_inside: bool,
    color_format: ColorFormat,

    active_tool: AnnotationTool,
    active_color: RgbaColor,
    active_stroke_width: f64,
    active_redact_mode: RedactMode,
    active_spotlight_shape: SpotlightShape,
    doc: AnnotationDocument,
    drag: DragOperation,

    /// Complete committed composition for HDR or for filters sampling earlier marks.
    cached_annotated_preview: Option<(Rect, CFRetained<CGImage>)>,
    /// Pre-filtered full-selection mosaic/blur image generated once on `mouseDown` for 120fps live redaction dragging.
    draft_filtered_preview: Option<(Rect, CFRetained<CGImage>)>,
    preview_dirty: bool,

    /// In-screenshot Live-Text OCR state.
    ocr_active: bool,
    ocr_loading: bool,
    ocr_result: Option<OcrResult>,
    ocr_result_rect: Option<Rect>,
    ocr_selection: OcrSelection,
    ocr_status_hint: Option<String>,

    /// Active text edit anchor in selection-relative logical points.
    active_text_origin_rel: Option<Point>,
}

impl SharedOverlayState {
    fn new(
        capture: &DisplayCapture,
        screen_appkit_frame: Rect,
        snap_candidates: Vec<SnapCandidate>,
        mode: OverlayInitialMode,
        double_click_copies: bool,
    ) -> Self {
        let bounds = Rect::new(
            0.0,
            0.0,
            screen_appkit_frame.width,
            screen_appkit_frame.height,
        );
        Self {
            display_id: capture.display_id,
            screen_appkit_frame,
            display_local_bounds: bounds,
            backing_scale: capture.backing_scale,
            mode,
            double_click_copies,
            review: None,
            source_image: capture.image.clone(),
            source_is_hdr: crate::platform::pasteboard::is_hdr_image(&capture.image),
            snap_candidates,
            snap_cycle_index: 0,
            last_top_snap_window_id: None,
            snap_match_count: 0,
            hovered_snap: None,
            selection: None,
            cursor: Point::new(bounds.mid_x(), bounds.mid_y()),
            mouse_inside: false,
            color_format: ColorFormat::Hex,
            active_tool: AnnotationTool::Select,
            active_color: RgbaColor::RED,
            active_stroke_width: 3.5,
            active_redact_mode: RedactMode::Brush,
            active_spotlight_shape: SpotlightShape::Rect,
            doc: AnnotationDocument::new(),
            drag: DragOperation::None,
            cached_annotated_preview: None,
            draft_filtered_preview: None,
            preview_dirty: false,
            ocr_active: false,
            ocr_loading: false,
            ocr_result: None,
            ocr_result_rect: None,
            ocr_selection: OcrSelection::default(),
            ocr_status_hint: None,
            active_text_origin_rel: None,
        }
    }

    fn initialize_cursor(&mut self, global: Point) -> bool {
        self.update_pointer(global_appkit_point_to_display_flipped(
            global,
            self.screen_appkit_frame,
        ))
    }

    fn update_pointer(&mut self, local: Point) -> bool {
        let bounds = self.display_local_bounds;
        self.mouse_inside =
            local.x >= 0.0 && local.x < bounds.width && local.y >= 0.0 && local.y < bounds.height;
        if self.mouse_inside {
            self.cursor = local;
        }
        if self.selection.is_none() && matches!(self.drag, DragOperation::None) {
            if self.mouse_inside {
                self.update_hover_snap();
            } else {
                self.hovered_snap = None;
                self.last_top_snap_window_id = None;
                self.snap_cycle_index = 0;
                self.snap_match_count = 0;
            }
        }
        self.mouse_inside
    }

    fn update_hover_snap(&mut self) {
        let top_id = self
            .snap_candidates
            .iter()
            .find(|c| c.contains(self.cursor))
            .map(|c| c.window_id);
        let slot = if top_id == self.last_top_snap_window_id {
            self.snap_cycle_index
        } else {
            0
        };
        self.last_top_snap_window_id = top_id;
        self.set_hover_slot(slot);
    }

    fn cycle_hover_snap(&mut self) {
        self.set_hover_slot(self.snap_cycle_index + 1);
    }

    fn set_hover_slot(&mut self, slot: usize) {
        let (rect, candidate, count) = pick_snap_rect(
            &self.snap_candidates,
            self.cursor,
            self.display_local_bounds,
            slot,
        );
        self.snap_cycle_index = slot % (count + 1);
        self.snap_match_count = count;
        self.hovered_snap = Some((rect, candidate.map(|c| c.label.clone())));
    }

    fn replace_snap_candidates(&mut self, candidates: Vec<SnapCandidate>) -> bool {
        let previous = std::mem::replace(&mut self.snap_candidates, candidates);
        if !self.mouse_inside
            || self.selection.is_some()
            || !matches!(self.drag, DragOperation::None)
        {
            return false;
        }
        let hits = self
            .snap_candidates
            .iter()
            .filter(|c| c.contains(self.cursor));
        self.last_top_snap_window_id = hits.clone().next().map(|c| c.window_id);
        // Follow the new front window unless Tab explicitly picked a deeper window or the display.
        let slot = if self.snap_cycle_index == 0 {
            0
        } else {
            let (_, chosen, _) = pick_snap_rect(
                &previous,
                self.cursor,
                self.display_local_bounds,
                self.snap_cycle_index,
            );
            match chosen {
                Some(chosen) => hits
                    .clone()
                    .position(|c| c.window_id == chosen.window_id)
                    .unwrap_or(0),
                None => hits.count(),
            }
        };
        self.set_hover_slot(slot);
        true
    }

    fn resize_selection(&mut self, rect: Rect) {
        if let Some(previous) = self.selection.replace(rect) {
            self.doc.rebase_crop(previous, rect);
        }
        self.invalidate_preview();
    }

    fn keyboard_focus(&self, is_key: bool, pointer_display: CGDirectDisplayID) -> OverlayFocus {
        // A click makes a different selection key. Hover alone only owns input in a fresh picker.
        if self.selection.is_some() || !matches!(self.drag, DragOperation::None) {
            if is_key {
                OverlayFocus::KeySelection
            } else {
                OverlayFocus::Selection
            }
        } else if self.display_id == pointer_display {
            OverlayFocus::Hover
        } else {
            OverlayFocus::Other
        }
    }

    fn needs_discard_confirmation(&self, replacing_picker: bool) -> bool {
        (replacing_picker && self.review.is_none() && self.selection.is_some())
            || self.active_text_origin_rel.is_some()
            || !self.doc.is_empty()
            || self.doc.can_undo()
            || self.doc.can_redo()
    }

    fn highlighted_rect(&self) -> Option<Rect> {
        self.selection
            .or_else(|| self.hovered_snap.as_ref().map(|(r, _)| *r))
    }

    fn capture_rect(&self) -> Rect {
        self.highlighted_rect().unwrap_or(self.display_local_bounds)
    }

    fn render_crop(&self, rect: Rect) -> Option<CFRetained<CGImage>> {
        render_annotated_crop(
            &self.source_image,
            rect,
            self.backing_scale,
            self.doc.items(),
        )
    }

    fn export_action(&self, verb: ExportVerb) -> OverlayAction {
        let rect = self.capture_rect();
        let Some(image) = self.render_crop(rect) else {
            return OverlayAction::ExportFailed;
        };
        match verb {
            ExportVerb::Copy => OverlayAction::Copy(image),
            ExportVerb::Save => OverlayAction::Save(image),
            ExportVerb::Pin => OverlayAction::Pin {
                image: if self.doc.items().is_empty()
                    && (CGImage::width(Some(&image)) < CGImage::width(Some(&self.source_image))
                        || CGImage::height(Some(&image))
                            < CGImage::height(Some(&self.source_image)))
                {
                    let Some(pin) = crate::platform::pasteboard::detached_pin(&image) else {
                        return OverlayAction::ExportFailed;
                    };
                    pin
                } else {
                    image
                },
                global_appkit_rect: self.review.map_or_else(
                    || display_flipped_rect_to_global_appkit(rect, self.screen_appkit_frame),
                    |r| r.pin_rect,
                ),
                backing_scale: self.review.map_or(self.backing_scale, |r| r.native_scale),
            },
        }
    }

    fn mode_handoff(&self, is_scroll: bool) -> OverlayAction {
        let local_rect = self.capture_rect();
        // Match the outline exactly. A fractional physical origin would filter every frame.
        let local_rect = if is_scroll {
            local_rect.rounded_to_pixel_grid(self.backing_scale)
        } else {
            local_rect
        };
        let global_appkit_rect =
            display_flipped_rect_to_global_appkit(local_rect, self.screen_appkit_frame);
        let display_id = self.display_id;
        let backing_scale = self.backing_scale;
        if is_scroll {
            OverlayAction::StartScrollCapture {
                display_id,
                local_rect,
                global_appkit_rect,
                backing_scale,
            }
        } else {
            OverlayAction::StartRecording {
                display_id,
                local_rect,
                global_appkit_rect,
                backing_scale,
            }
        }
    }

    fn invalidate_preview(&mut self) {
        self.preview_dirty = true;
        // Character positions and recognized text both belong to the rendered pixels,
        // including any redactions. An edit invalidates even a result for the same rect.
        self.ocr_result = None;
        self.ocr_result_rect = None;
    }

    fn needs_composited_preview(&self) -> bool {
        !self.doc.is_empty()
            && (self.source_is_hdr
                || self
                    .doc
                    .items()
                    .iter()
                    .any(|item| matches!(item.kind, AnnotationKind::Redact { .. })))
    }

    fn preview_rect(&self, selection: Rect) -> Rect {
        self.review.map_or(selection, |r| r.slice)
    }

    fn refresh_preview_if_needed(&mut self) {
        let Some(sel) = self.selection else {
            self.cached_annotated_preview = None;
            self.preview_dirty = false;
            return;
        };
        if !self.needs_composited_preview() {
            self.cached_annotated_preview = None;
            self.preview_dirty = false;
            return;
        }
        let visible = self.preview_rect(sel);
        if !self.preview_dirty
            && self
                .cached_annotated_preview
                .as_ref()
                .is_some_and(|(r, _)| *r == visible)
        {
            return;
        }
        self.cached_annotated_preview = render_crop_with_draft(
            &self.source_image,
            sel,
            visible,
            self.backing_scale,
            self.doc.items(),
            None,
        )
        .map(|img| (visible, img));
        self.preview_dirty = false;
    }

    fn clear_ocr_state(&mut self) {
        if matches!(self.drag, DragOperation::SelectingOcrText { .. }) {
            self.drag = DragOperation::None;
        }
        self.ocr_active = false;
        self.ocr_loading = false;
        self.ocr_selection = OcrSelection::default();
        self.ocr_status_hint = None;
    }

    fn spotlight_dim_opacity(&self) -> f64 {
        if self.active_stroke_width <= 2.5 {
            0.36
        } else if self.active_stroke_width <= 4.5 {
            0.54
        } else {
            0.72
        }
    }

    fn redact_params(&self, tool: AnnotationTool) -> (f64, u32) {
        let w = self.active_stroke_width;
        let tier = if w <= 2.5 {
            0
        } else if w <= 4.5 {
            1
        } else {
            2
        };
        let brush_radius = [12.0, 20.0, 32.0][tier];
        let intensity = match tool {
            AnnotationTool::Blur => [6, 12, 20][tier],
            _ => [8, 14, 22][tier],
        };
        (brush_radius, intensity)
    }

    fn build_draft_annotation(&self) -> Option<AnnotationItem> {
        let DragOperation::DrawingAnnotation {
            start_rel,
            current_rel,
            constrain_shape,
            freehand_rel,
        } = &self.drag
        else {
            return None;
        };
        let end = if *constrain_shape
            && matches!(
                self.active_tool,
                AnnotationTool::Rect | AnnotationTool::Ellipse | AnnotationTool::Spotlight
            ) {
            constrain_square(*start_rel, *current_rel)
        } else {
            *current_rel
        };
        let rect = Rect::from_points(*start_rel, end);

        let kind = match self.active_tool {
            AnnotationTool::Rect => AnnotationKind::Rect {
                rect,
                corner_radius: 4.0,
            },
            AnnotationTool::Ellipse => AnnotationKind::Ellipse { rect },
            AnnotationTool::Arrow => AnnotationKind::Arrow {
                start: *start_rel,
                end,
            },
            AnnotationTool::Pen => AnnotationKind::Freehand {
                points: if freehand_rel.is_empty() {
                    vec![*start_rel, end]
                } else {
                    freehand_rel.clone()
                },
            },
            AnnotationTool::Mosaic => {
                let (brush_radius, intensity) = self.redact_params(AnnotationTool::Mosaic);
                AnnotationKind::Redact {
                    style: RedactStyle::Mosaic,
                    points: freehand_rel.clone(),
                    bounds: rect,
                    brush_radius,
                    intensity,
                }
            }
            AnnotationTool::Blur => {
                let (brush_radius, intensity) = self.redact_params(AnnotationTool::Blur);
                AnnotationKind::Redact {
                    style: RedactStyle::Blur,
                    points: freehand_rel.clone(),
                    bounds: rect,
                    brush_radius,
                    intensity,
                }
            }
            AnnotationTool::Spotlight => AnnotationKind::Spotlight {
                shape: self.active_spotlight_shape,
                rect,
                dim_opacity: self.spotlight_dim_opacity(),
            },
            _ => return None,
        };

        Some(AnnotationItem {
            id: 0,
            color: self.active_color,
            stroke_width: self.active_stroke_width,
            kind,
        })
    }

    /// Zero-full-copy 15x15 loupe sampler: reads ONLY a 900-byte sub-crop from `source_image`
    /// instead of decoding a 59 MB 5K full-display RGBA buffer!
    fn sample_cursor_color(&self) -> Option<(i32, i32, Rgb8, Vec<u8>)> {
        let px_x = ((self.cursor.x * self.backing_scale).floor() as i32)
            .clamp(0, CGImage::width(Some(&self.source_image)) as i32 - 1);
        let px_y = ((self.cursor.y * self.backing_scale).floor() as i32)
            .clamp(0, CGImage::height(Some(&self.source_image)) as i32 - 1);
        let cs = loupe_color_space(self.color_format)?;
        let (rgb, patch) = sample_loupe_in_space(&self.source_image, px_x, px_y, 15, &cs)?;
        Some((px_x, px_y, rgb, patch))
    }
}

// Passive layer-hosting view for the frozen display backdrop `CGImage`.
// Returns `None` from `hitTest:` so `CapoOverlayView` handles `acceptsFirstMouse:` and all
// mouse events directly across multi-monitor setups while keeping strict layer-hosting separation.
define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ()]
    struct BackdropHostView;

    unsafe impl NSObjectProtocol for BackdropHostView {}

    impl BackdropHostView {
        #[unsafe(method_id(hitTest:))]
        fn hit_test(&self, _pt: CGPoint) -> Option<Retained<NSView>> {
            None
        }
    }
);

impl BackdropHostView {
    fn new(frame: CGRect, mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(());
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }
}

/// Transparent flipped canvas drawing dim mask, selection border, handles, annotations, and loupe.
/// Separated from `backdrop_host_view` to preserve strict Velo layer-hosting separation.
pub struct ChromeCanvasIvars {
    state: Rc<RefCell<SharedOverlayState>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ChromeCanvasIvars]
    struct ChromeCanvasView;

    unsafe impl NSObjectProtocol for ChromeCanvasView {}

    impl ChromeCanvasView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method_id(hitTest:))]
        fn hit_test(&self, _pt: CGPoint) -> Option<Retained<NSView>> {
            None
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: CGRect) {
            let Some(ns_ctx) = NSGraphicsContext::currentContext() else {
                return;
            };
            let cg_ctx = ns_ctx.CGContext();
            let mut st = self.ivars().state.borrow_mut();
            st.refresh_preview_if_needed();
            draw_overlay_chrome(&cg_ctx, &mut st);
        }
    }
);

impl ChromeCanvasView {
    fn new(
        frame: CGRect,
        state: Rc<RefCell<SharedOverlayState>>,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(ChromeCanvasIvars { state });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view
    }
}

/// Delegate for embedded `NSTextView` protecting Chinese IME composition (`hasMarkedText()`).
pub struct TextEditorDelegateIvars {
    on_change: RefCell<Option<Box<dyn Fn()>>>,
    on_commit: RefCell<Option<Box<dyn Fn()>>>,
    on_cancel: RefCell<Option<Box<dyn Fn()>>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = TextEditorDelegateIvars]
    struct TextEditorDelegate;

    unsafe impl NSObjectProtocol for TextEditorDelegate {}

    unsafe impl NSTextDelegate for TextEditorDelegate {
        #[unsafe(method(textDidChange:))]
        fn text_did_change(&self, _notification: &NSNotification) {
            if let Some(ref cb) = *self.ivars().on_change.borrow() {
                cb();
            }
        }
    }

    unsafe impl NSTextViewDelegate for TextEditorDelegate {
        #[unsafe(method(textView:doCommandBySelector:))]
        fn text_view_do_command_by_selector(
            &self,
            text_view: &NSTextView,
            command_selector: Sel,
        ) -> objc2::runtime::Bool {
            // CRITICAL: While Chinese/Japanese/Korean IME is composing (pinyin underlined),
            // let the IME handle Enter / Escape / Backspace completely!
            let has_marked: bool = unsafe { msg_send![text_view, hasMarkedText] };
            if has_marked {
                return objc2::runtime::Bool::NO;
            }

            // Closing the editor releases its delegate synchronously inside either callback.
            let _during_command = self.retain();
            if command_selector == objc2::sel!(cancelOperation:) {
                if let Some(ref cb) = *self.ivars().on_cancel.borrow() {
                    cb();
                }
                return objc2::runtime::Bool::YES;
            }
            if command_selector == objc2::sel!(insertNewline:) {
                let mods = NSEvent::modifierFlags_class();
                // Shift+Enter or Option+Enter inserts a newline; plain Enter or Cmd+Enter commits.
                if mods.contains(NSEventModifierFlags::Shift)
                    || mods.contains(NSEventModifierFlags::Option)
                {
                    return objc2::runtime::Bool::NO;
                }
                if let Some(ref cb) = *self.ivars().on_commit.borrow() {
                    cb();
                }
                return objc2::runtime::Bool::YES;
            }
            objc2::runtime::Bool::NO
        }
    }
);

impl TextEditorDelegate {
    fn new(
        on_change: impl Fn() + 'static,
        on_commit: impl Fn() + 'static,
        on_cancel: impl Fn() + 'static,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(TextEditorDelegateIvars {
            on_change: RefCell::new(Some(Box::new(on_change))),
            on_commit: RefCell::new(Some(Box::new(on_commit))),
            on_cancel: RefCell::new(Some(Box::new(on_cancel))),
        });
        unsafe { msg_send![super(this), init] }
    }
}

pub type OverlayActionCallback = Rc<RefCell<Option<Box<dyn Fn(OverlayAction)>>>>;

pub struct OverlayViewIvars {
    state: Rc<RefCell<SharedOverlayState>>,
    on_action: OverlayActionCallback,
    backdrop_host_view: Retained<BackdropHostView>,
    chrome_view: Retained<ChromeCanvasView>,
    toolbar_view: OnceCell<Retained<CapoToolbarView>>,
    text_view: RefCell<Option<Retained<NSTextView>>>,
    text_delegate: RefCell<Option<Retained<TextEditorDelegate>>>,
    ocr_poll_timer: RefCell<Option<Retained<NSTimer>>>,
    mtm: MainThreadMarker,
    has_tracking: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = OverlayViewIvars]
    pub struct CapoOverlayView;

    unsafe impl NSObjectProtocol for CapoOverlayView {}

    impl CapoOverlayView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(viewDidMoveToWindow))]
        fn view_did_move_to_window(&self) {
            let _: () = unsafe { msg_send![super(self), viewDidMoveToWindow] };
            if self.is_review() {
                self.observe_review_viewport();
            }
            if self.window().is_none() {
                self.cancel_ocr_timer();
            }
        }

        #[unsafe(method(actualPixels:))]
        fn show_actual_pixels(&self, _sender: &AnyObject) {
            self.zoom_review(true);
        }

        #[unsafe(method(fitReview:))]
        fn fit_review(&self, _sender: &AnyObject) {
            self.zoom_review(false);
        }

        #[unsafe(method(reviewViewportChanged:))]
        fn review_viewport_changed(&self,_notification:&NSNotification) {
            self.sync_review_viewport();
        }

        #[unsafe(method(updateTrackingAreas))]
        fn update_tracking_areas(&self) {
            let _: () = unsafe { msg_send![super(self), updateTrackingAreas] };
            if !self.ivars().has_tracking.get() {
                let opts = NSTrackingAreaOptions::MouseMoved
                    | NSTrackingAreaOptions::MouseEnteredAndExited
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
            // AppKit may queue tracking events while the per-display windows change order.
            let global = NSEvent::mouseLocation();
            if self.sync_pointer(Point::new(global.x, global.y)) {
                self.emit_action(OverlayAction::HoverDisplay(self.display_id()));
            }
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            let global = NSEvent::mouseLocation();
            self.sync_pointer(Point::new(global.x, global.y));
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            let pt = self.local_point_from_event(event);
            let (cursor_kind, entered) = {
                let mut st = self.ivars().state.borrow_mut();
                let was_inside = st.mouse_inside;
                let inside = st.update_pointer(pt);
                (inside.then(|| self.desired_cursor_kind(&st, pt)), inside && !was_inside)
            };
            if let Some(kind) = cursor_kind { apply_cursor(kind); }
            if entered { self.emit_action(OverlayAction::HoverDisplay(self.display_id())); }
            self.redraw_chrome();
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            self.handle_mouse_down(event);
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            self.handle_mouse_dragged(event);
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            self.handle_mouse_up(event);
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, event: &NSEvent) {
            self.handle_right_mouse_down(event);
        }

        #[unsafe(method(flagsChanged:))]
        fn flags_changed(&self, event: &NSEvent) {
            // Pressing Shift while no selection is locked cycles the color loupe format (HEX/RGB/P3/HSL)
            let mods = event.modifierFlags();
            if event.keyCode() == 56 || event.keyCode() == 60 {
                let mut st = self.ivars().state.borrow_mut();
                let shift = mods.contains(NSEventModifierFlags::Shift);
                if let DragOperation::DrawingAnnotation { constrain_shape, .. } = &mut st.drag {
                    *constrain_shape = shift;
                } else if st.selection.is_none() && shift {
                    st.color_format = st.color_format.next();
                }
                drop(st);
                self.redraw_chrome();
            }
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            self.handle_key_down(event);
        }
    }
);

#[derive(Clone, Copy)]
enum ExportVerb {
    Copy,
    Save,
    Pin,
}

#[derive(Clone, Copy)]
enum CursorKind {
    Crosshair,
    Arrow,
    OpenHand,
    IBeam,
}

fn apply_cursor(kind: CursorKind) {
    match kind {
        CursorKind::Crosshair => NSCursor::crosshairCursor().set(),
        CursorKind::Arrow => NSCursor::arrowCursor().set(),
        CursorKind::OpenHand => NSCursor::openHandCursor().set(),
        CursorKind::IBeam => NSCursor::IBeamCursor().set(),
    }
}

mod recognition;
mod text_input;

impl CapoOverlayView {
    pub fn new(
        capture: &DisplayCapture,
        screen_appkit_frame: Rect,
        snap_candidates: Vec<SnapCandidate>,
        mode: OverlayInitialMode,
        double_click_copies: bool,
        on_action: OverlayActionCallback,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let state = SharedOverlayState::new(
            capture,
            screen_appkit_frame,
            snap_candidates,
            mode,
            double_click_copies,
        );
        Self::from_state(state, on_action, mtm)
    }

    fn from_state(
        state: SharedOverlayState,
        on_action: OverlayActionCallback,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let bounds = state.display_local_bounds;
        let frame = CGRect::new(CGPoint::ZERO, CGSize::new(bounds.width, bounds.height));
        let surface = if state.review.is_some() {
            CGRect::ZERO
        } else {
            frame
        };
        // 1. Strict Velo Layer-Hosting Separation for frozen screen image
        let backdrop_host_view = BackdropHostView::new(surface, mtm);
        let backdrop_layer = CALayer::layer();
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        backdrop_layer.setFrame(surface);
        backdrop_layer.setContentsScale(state.backing_scale);
        let hdr = state.source_is_hdr;
        if hdr {
            configure_hdr_preview_layer(&backdrop_layer);
        }
        backdrop_layer.setContentsGravity(unsafe { kCAGravityResize });
        if state.review.is_none() {
            Self::set_backdrop(&backdrop_layer, &state.source_image);
        }
        CATransaction::commit();
        // Set layer BEFORE setWantsLayer(true) (Velo invariant)
        backdrop_host_view.setLayer(Some(&backdrop_layer));
        backdrop_host_view.setWantsLayer(true);

        let shared = Rc::new(RefCell::new(state));

        // Both siblings must participate in the same layer tree. Otherwise the hosted
        // frozen image can cover drawing performed directly into the SDR window backing.
        let chrome_view = ChromeCanvasView::new(surface, Rc::clone(&shared), mtm);
        chrome_view.setWantsLayer(true);
        if hdr && let Some(layer) = chrome_view.layer() {
            configure_hdr_preview_layer(&layer);
        }

        let this = mtm.alloc::<Self>().set_ivars(OverlayViewIvars {
            state: shared,
            on_action,
            backdrop_host_view,
            chrome_view,
            toolbar_view: OnceCell::new(),
            text_view: RefCell::new(None),
            text_delegate: RefCell::new(None),
            ocr_poll_timer: RefCell::new(None),
            mtm,
            has_tracking: Cell::new(false),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };

        view.setWantsLayer(true);
        view.addSubview(&view.ivars().backdrop_host_view);
        view.addSubview(&view.ivars().chrome_view);

        view
    }

    fn set_backdrop(layer: &CALayer, image: &CGImage) {
        // SAFETY: CALayer retains its immutable CGImage contents.
        unsafe { layer.setContents(Some(&*(image as *const CGImage as *const AnyObject))) };
    }

    /// Select the complete source without trimming or resampling it.
    pub fn set_initial_full_selection(&self) {
        {
            let mut st = self.ivars().state.borrow_mut();
            st.selection = Some(st.display_local_bounds);
        }
        self.layout_toolbar();
        self.redraw_chrome();
    }

    /// Use the same global pointer sample for focus and the first frame on every display.
    pub fn sync_pointer(&self, global: Point) -> bool {
        if self.window().is_none() {
            return false;
        }
        let inside = self.ivars().state.borrow_mut().initialize_cursor(global);
        self.redraw_chrome();
        inside
    }

    pub(super) fn replace_snap_candidates(&self, candidates: Vec<SnapCandidate>) {
        if self.window().is_some()
            && self
                .ivars()
                .state
                .borrow_mut()
                .replace_snap_candidates(candidates)
        {
            self.redraw_chrome();
        }
    }

    pub(super) fn display_id(&self) -> CGDirectDisplayID {
        self.ivars().state.borrow().display_id
    }

    pub(super) fn has_selection(&self) -> bool {
        self.ivars().state.borrow().selection.is_some()
    }

    pub(super) fn keyboard_focus(
        &self,
        is_key: bool,
        pointer_display: CGDirectDisplayID,
    ) -> OverlayFocus {
        self.ivars()
            .state
            .borrow()
            .keyboard_focus(is_key, pointer_display)
    }

    pub(super) fn needs_discard_confirmation(&self, replacing_picker: bool) -> bool {
        self.ivars()
            .state
            .borrow()
            .needs_discard_confirmation(replacing_picker)
    }

    pub(super) fn is_dragging(&self) -> bool {
        !matches!(self.ivars().state.borrow().drag, DragOperation::None)
    }

    pub(super) fn focus_for_input(&self) {
        if let Some(window) = self.window() {
            if !window.isKeyWindow() {
                window.makeKeyAndOrderFront(None);
            }
            if let Some(editor) = self.ivars().text_view.borrow().as_deref() {
                window.makeFirstResponder(Some(editor));
            } else {
                window.makeFirstResponder(Some(self));
            }
        }
    }

    fn local_point_from_event(&self, event: &NSEvent) -> Point {
        let win_pt = event.locationInWindow();
        let local = self.convertPoint_fromView(win_pt, None);
        Point::new(local.x, local.y)
    }

    fn desired_cursor_kind(&self, st: &SharedOverlayState, pt: Point) -> CursorKind {
        if let Some(sel) = st.selection {
            if st.ocr_active {
                if let Some(ref ocr) = st.ocr_result
                    && point_hits_ocr_text(&ocr.lines, sel, pt)
                {
                    return CursorKind::IBeam;
                }
                return CursorKind::Crosshair;
            }
            if st.active_tool == AnnotationTool::Text && sel.contains(pt) {
                return CursorKind::IBeam;
            }
            if st.active_tool != AnnotationTool::Select && sel.contains(pt) {
                return CursorKind::Crosshair;
            }
            if st.review.is_none() && hit_test_resize_handle(sel, pt, 8.0).is_some() {
                return CursorKind::Crosshair;
            }
            if sel.contains(pt)
                && (st.review.is_none()
                    || st
                        .doc
                        .hit_test_topmost(Point::new(pt.x - sel.x, pt.y - sel.y))
                        .is_some())
            {
                return CursorKind::OpenHand;
            }
            return CursorKind::Arrow;
        }
        CursorKind::Crosshair
    }
}

/// Renders all overlay chrome (EvenOdd dim mask, selection border/handles, cached redactions,
/// live vector annotations, dimension pill, mode banner, and 15x15 pixel Color Loupe).
mod drawing;
use drawing::draw_overlay_chrome;
#[cfg(test)]
use drawing::draw_selection_annotations;
#[cfg(test)]
mod compositing_tests;
#[cfg(test)]
mod hover_tests;
#[cfg(test)]
mod session_tests;
#[cfg(test)]
mod tests;
