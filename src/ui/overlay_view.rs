//! Fullscreen per-display capture overlay view:
//! - Strict Velo-style Layer-Hosting Separation (`backdrop_host_view` hosts the frozen `CGImage`
//!   via `CALayer` with `CATransaction::setDisableActions(true)`)
//! - EvenOdd dim mask, smart Z-order window snap preview, 8 resize handles, 1px/10px keyboard nudging
//! - Sharp 15x15 pixel Color Loupe with `C` copy & `Shift` format cycle (HEX/RGB/P3/HSL)
//! - Vector annotations, redaction, spotlight and local Vision text selection with undo/redo for edits
//! - Embedded native `NSTextView` with full Chinese IME (`hasMarkedText()`) protection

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
        (replacing_picker && self.selection.is_some())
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
                image,
                global_appkit_rect: display_flipped_rect_to_global_appkit(
                    rect,
                    self.screen_appkit_frame,
                ),
                backing_scale: self.backing_scale,
            },
        }
    }

    fn mode_handoff(&self, is_scroll: bool) -> OverlayAction {
        let local_rect = self.capture_rect();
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
        if !self.preview_dirty
            && self
                .cached_annotated_preview
                .as_ref()
                .is_some_and(|(r, _)| *r == sel)
        {
            return;
        }
        self.cached_annotated_preview = self.render_crop(sel).map(|img| (sel, img));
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
            if self.window().is_none() {
                self.cancel_ocr_timer();
            }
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
            self.focus_for_input();
            let pt = self.local_point_from_event(event);

            // If a text editor is open and user clicked outside it, commit the text first.
            // If still in Text mode and clicking a new spot inside selection, immediately open a new text box there!
            if self.ivars().text_view.borrow().is_some() {
                let old_frame = self.ivars().text_view.borrow().as_ref().map(|tv| tv.frame());
                self.commit_active_text_editor();
                let (sel_opt, tool) = {
                    let st = self.ivars().state.borrow();
                    (st.selection, st.active_tool)
                };
                if tool == AnnotationTool::Text
                    && let Some(sel) = sel_opt
                    && sel.contains(pt)
                {
                    let clicked_near_old = old_frame.is_some_and(|f| {
                        pt.x >= f.origin.x - 8.0
                            && pt.x <= f.origin.x + f.size.width + 8.0
                            && pt.y >= f.origin.y - 8.0
                            && pt.y <= f.origin.y + f.size.height + 8.0
                    });
                    if !clicked_near_old {
                        let rel = Point::new(pt.x - sel.x, pt.y - sel.y);
                        self.begin_text_editor(rel, sel);
                    }
                }
                self.redraw_chrome();
                return;
            }

            // Double-click inside selection -> OCR selects all text; otherwise execute configured quick action
            if event.clickCount() == 2 {
                let (sel_opt, tool, dc_copies, ocr_active) = {
                    let st = self.ivars().state.borrow();
                    (st.selection, st.active_tool, st.double_click_copies, st.ocr_active)
                };
                if ocr_active
                    && let Some(sel) = sel_opt
                    && sel.contains(pt)
                {
                    self.select_all_recognized_text();
                    return;
                }
                if tool == AnnotationTool::Select
                    && !ocr_active
                    && let Some(sel) = sel_opt
                    && sel.contains(pt)
                {
                    if dc_copies {
                        self.trigger_export_action(ExportVerb::Copy);
                    } else {
                        self.trigger_export_action(ExportVerb::Pin);
                    }
                    return;
                }
            }

            let mut open_text_at: Option<(Point, Rect)> = None;
            {
                let mut st = self.ivars().state.borrow_mut();
                st.cursor = pt;

                if let Some(sel) = st.selection {
                    if st.ocr_active {
                        if sel.contains(pt) && st.ocr_result.is_some() {
                            st.drag = DragOperation::SelectingOcrText {
                                start: pt,
                                current: pt,
                                moved: false,
                            };
                        }
                        drop(st);
                        self.redraw_chrome();
                        return;
                    }

                    let rel = Point::new(pt.x - sel.x, pt.y - sel.y);

                    // 1. Check resize handles first (when not mid-drawing)
                    if st.active_tool == AnnotationTool::Select
                        && let Some(handle) = hit_test_resize_handle(sel, pt, 8.0)
                    {
                        st.drag = DragOperation::ResizingSelection {
                            handle,
                            initial_rect: sel,
                        };
                        self.hide_toolbar();
                        self.redraw_chrome();
                        return;
                    }

                    // 2. If inside selection: handle annotation tools or moving existing annotations / selection
                    if sel.contains(pt) {
                        match st.active_tool {
                            AnnotationTool::Select => {
                                if let Some(hit_id) = st.doc.hit_test_topmost(rel) {
                                    st.doc.selected_id = Some(hit_id);
                                    if let Some(before) = st.doc.get_by_id(hit_id).cloned() {
                                        st.drag = DragOperation::MovingAnnotation {
                                            id: hit_id,
                                            start_rel: rel,
                                            before,
                                        };
                                    }
                                } else {
                                    st.doc.selected_id = None;
                                    st.drag = DragOperation::MovingSelection {
                                        start_cursor: pt,
                                        initial_rect: sel,
                                    };
                                    self.hide_toolbar();
                                }
                            }
                            AnnotationTool::StepCounter => {
                                let num = st.doc.next_step_number();
                                let color = st.active_color;
                                let sw = st.active_stroke_width;
                                st.doc.push(AnnotationItem {
                                    id: 0,
                                    color,
                                    stroke_width: sw,
                                    kind: AnnotationKind::StepCounter {
                                        center: rel,
                                        number: num,
                                        radius: (11.0 + sw * 0.8).clamp(11.0, 17.0),
                                    },
                                });
                                st.doc.selected_id = None;
                                st.invalidate_preview();
                            }
                            AnnotationTool::Text => {
                                open_text_at = Some((rel, sel));
                            }
                            AnnotationTool::Rect
                            | AnnotationTool::Ellipse
                            | AnnotationTool::Arrow
                            | AnnotationTool::Pen
                            | AnnotationTool::Mosaic
                            | AnnotationTool::Blur
                            | AnnotationTool::Spotlight => {
                                let tool = st.active_tool;
                                let is_redact =
                                    matches!(tool, AnnotationTool::Mosaic | AnnotationTool::Blur);
                                let shift_held =
                                    event.modifierFlags().contains(NSEventModifierFlags::Shift);
                                let use_brush = if tool == AnnotationTool::Pen {
                                    true
                                } else if is_redact {
                                    match st.active_redact_mode {
                                        RedactMode::Brush => !shift_held,
                                        RedactMode::Rect => shift_held,
                                    }
                                } else {
                                    false
                                };

                                if is_redact {
                                    let style = if tool == AnnotationTool::Blur {
                                        RedactStyle::Blur
                                    } else {
                                        RedactStyle::Mosaic
                                    };
                                    let (_, intensity) = st.redact_params(tool);
                                    st.draft_filtered_preview = render_live_redact_preview(
                                        &st.source_image,
                                        sel,
                                        st.backing_scale,
                                        st.doc.items(),
                                        style,
                                        intensity,
                                    )
                                    .map(|img| (sel, img));
                                } else {
                                    st.draft_filtered_preview = None;
                                }

                                st.drag = DragOperation::DrawingAnnotation {
                                    start_rel: rel,
                                    current_rel: rel,
                                    constrain_shape: shift_held,
                                    freehand_rel: if use_brush { vec![rel] } else { Vec::new() },
                                };
                            }
                        }
                    } else if st.active_tool == AnnotationTool::Select {
                        if st.doc.is_empty() {
                            // Clicking outside selection starts a brand-new window click or drag selection
                            st.selection = None;
                            st.snap_cycle_index = 0;
                            st.update_hover_snap();
                            st.invalidate_preview();
                            st.drag = DragOperation::Selecting {
                                origin: pt,
                                moved: false,
                            };
                            self.hide_toolbar();
                        } else {
                            // Preserve existing annotations instead of accidentally wiping them!
                            st.doc.selected_id = None;
                        }
                    }
                } else {
                    st.mouse_inside = true;
                    st.update_hover_snap();
                    st.drag = DragOperation::Selecting {
                        origin: pt,
                        moved: false,
                    };
                }
            }

            if let Some((rel, sel)) = open_text_at {
                self.begin_text_editor(rel, sel);
            }
            self.sync_toolbar_undo_redo();
            self.redraw_chrome();
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            let pt = self.local_point_from_event(event);
            {
                let mut st = self.ivars().state.borrow_mut();
                st.cursor = pt;
                let bounds = st.display_local_bounds;

                match st.drag.clone() {
                    DragOperation::Selecting {
                        origin,
                        moved: prev_moved,
                    } => {
                        let dist = (pt.x - origin.x).hypot(pt.y - origin.y);
                        let moved = prev_moved || dist >= CLICK_DRAG_THRESHOLD;
                        st.drag = DragOperation::Selecting { origin, moved };
                        if moved {
                            let r = Rect::from_points(origin, pt).clamp_within(bounds);
                            st.selection = Some(r);
                        }
                    }
                    DragOperation::MovingSelection {
                        start_cursor,
                        initial_rect,
                    } => {
                        let dx = pt.x - start_cursor.x;
                        let dy = pt.y - start_cursor.y;
                        st.selection = Some(nudge_rect(initial_rect, dx, dy, bounds));
                        st.invalidate_preview();
                    }
                    DragOperation::ResizingSelection {
                        handle,
                        initial_rect,
                    } => {
                        let resized = apply_resize_handle(initial_rect, handle, pt, bounds, 8.0);
                        st.resize_selection(resized);
                    }
                    DragOperation::DrawingAnnotation {
                        start_rel,
                        mut freehand_rel,
                        ..
                    } => {
                        if let Some(sel) = st.selection {
                            let rel = Point::new(
                                (pt.x - sel.x).clamp(0.0, sel.width),
                                (pt.y - sel.y).clamp(0.0, sel.height),
                            );
                            if freehand_rel
                                .last()
                                .is_some_and(|last| (last.x - rel.x).hypot(last.y - rel.y) >= 2.0)
                            {
                                freehand_rel.push(rel);
                            }
                            st.drag = DragOperation::DrawingAnnotation {
                                start_rel,
                                current_rel: rel,
                                constrain_shape: event.modifierFlags().contains(NSEventModifierFlags::Shift),
                                freehand_rel,
                            };
                        }
                    }
                    DragOperation::MovingAnnotation {
                        id,
                        start_rel,
                        before,
                    } => {
                        if let Some(sel) = st.selection {
                            let rel = Point::new(pt.x - sel.x, pt.y - sel.y);
                            let dx = rel.x - start_rel.x;
                            let dy = rel.y - start_rel.y;
                            if let Some(item) = st.doc.get_by_id_mut(id) {
                                *item = before.clone();
                                item.translate(dx, dy);
                                st.invalidate_preview();
                            }
                        }
                    }
                    DragOperation::SelectingOcrText {
                        start,
                        moved: prev_moved,
                        ..
                    } => {
                        let moved = prev_moved || (pt.x - start.x).hypot(pt.y - start.y) >= 3.0;
                        st.drag = DragOperation::SelectingOcrText {
                            start,
                            current: pt,
                            moved,
                        };
                        if moved
                            && let Some(sel) = st.selection
                            && let Some(ref ocr) = st.ocr_result
                        {
                            st.ocr_selection = select_ocr_by_drag(&ocr.lines, sel, start, pt);
                        }
                    }
                    DragOperation::None => {}
                }
            }
            if self.ivars().state.borrow().ocr_active {
                self.sync_ocr_controls();
            }
            self.redraw_chrome();
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            let pt = self.local_point_from_event(event);
            let mut auto_launch: Option<OverlayInitialMode> = None;

            {
                let mut st = self.ivars().state.borrow_mut();
                st.cursor = pt;
                let drag = std::mem::replace(&mut st.drag, DragOperation::None);

                match drag {
                    DragOperation::Selecting { moved, .. } => {
                        if !moved {
                            // Single click: lock directly onto the snapped window under cursor.
                            if st.hovered_snap.is_none() {
                                st.update_hover_snap();
                            }
                            if let Some((snap_rect, _)) = st.hovered_snap.clone() {
                                st.selection = Some(snap_rect);
                            }
                        } else if let Some(sel) = st.selection
                            && (sel.width < CLICK_DRAG_THRESHOLD || sel.height < CLICK_DRAG_THRESHOLD)
                        {
                            st.selection = None;
                            st.update_hover_snap();
                        }
                        if st.selection.is_some()
                            && matches!(
                                st.mode,
                                OverlayInitialMode::ScrollPick | OverlayInitialMode::RecordPick
                            )
                        {
                            auto_launch = Some(st.mode);
                        }
                    }
                    DragOperation::DrawingAnnotation { start_rel, mut freehand_rel, .. } => {
                        st.draft_filtered_preview = None;
                        let Some(sel) = st.selection else { return };
                        let end = Point::new((pt.x - sel.x).clamp(0.0, sel.width), (pt.y - sel.y).clamp(0.0, sel.height));
                        if freehand_rel.last().is_some_and(|p| *p != end) {
                            freehand_rel.push(end);
                        }
                        st.drag = DragOperation::DrawingAnnotation {
                            start_rel,
                            current_rel: end,
                            constrain_shape: event.modifierFlags().contains(NSEventModifierFlags::Shift),
                            freehand_rel,
                        };
                        if let Some(item) = st.build_draft_annotation() {
                            let bb = item.bounding_box();
                            let keep = matches!(item.kind, AnnotationKind::Freehand { .. })
                                || bb.width >= 4.0
                                || bb.height >= 4.0;
                            if keep {
                                st.doc.push(item);
                                st.doc.selected_id = None;
                                st.invalidate_preview();
                            }
                        }
                        st.drag = DragOperation::None;
                    }
                    DragOperation::MovingAnnotation { id, before, .. } => {
                        if let Some(after) = st.doc.get_by_id(id).cloned() {
                            st.doc.commit_modify(id, before, after);
                            st.invalidate_preview();
                        }
                    }
                    DragOperation::SelectingOcrText { start, moved, .. } => {
                        if let Some(sel) = st.selection
                            && let Some(ref ocr) = st.ocr_result
                        {
                            if moved || (pt.x - start.x).hypot(pt.y - start.y) >= 3.0 {
                                st.ocr_selection = select_ocr_by_drag(&ocr.lines, sel, start, pt);
                            } else {
                                st.ocr_selection =
                                    select_ocr_line_at(&ocr.lines, sel, pt).unwrap_or_default();
                            }
                        }
                    }
                    _ => {}
                }
            }

            if self.ivars().state.borrow().selection.is_none() {
                self.emit_action(OverlayAction::HoverDisplay(self.display_id()));
            }
            if let Some(mode) = auto_launch {
                match mode {
                    OverlayInitialMode::ScrollPick => self.trigger_mode_handoff(true),
                    OverlayInitialMode::RecordPick => self.trigger_mode_handoff(false),
                    OverlayInitialMode::Snapshot => {}
                }
                return;
            }

            if self.ivars().state.borrow().ocr_active {
                self.sync_ocr_controls();
            }
            self.sync_toolbar_undo_redo();
            self.layout_toolbar();
            self.redraw_chrome();
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, event: &NSEvent) {
            if self.ivars().text_view.borrow().is_some() {
                self.cancel_active_text_editor();
                return;
            }
            if self.ivars().state.borrow().ocr_active {
                self.exit_ocr_mode();
                return;
            }
            let pt = self.local_point_from_event(event);
            let had_selection = {
                let mut st = self.ivars().state.borrow_mut();
                if st.selection.is_some() {
                    st.selection = None;
                    st.doc.clear();
                    st.active_tool = AnnotationTool::Select;
                    st.cursor = pt;
                    st.mouse_inside = true;
                    st.snap_cycle_index = 0;
                    st.update_hover_snap();
                    st.invalidate_preview();
                    true
                } else {
                    false
                }
            };
            if had_selection {
                if let Some(tb) = self.ivars().toolbar_view.get() {
                    tb.set_active_tool(AnnotationTool::Select);
                }
                self.sync_toolbar_undo_redo();
                self.hide_toolbar();
                self.redraw_chrome();
                self.emit_action(OverlayAction::HoverDisplay(self.display_id()));
            } else {
                self.emit_action(OverlayAction::CancelFromEmptyDisplay(self.display_id()));
            }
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
            let mods = event.modifierFlags();
            let cmd = mods.contains(NSEventModifierFlags::Command);
            let shift = mods.contains(NSEventModifierFlags::Shift);
            let code = event.keyCode();
            // Text bounds belong to the frozen crop. Keep editing and nudging out of this mode.
            if self.ivars().state.borrow().ocr_active
                && (matches!(code, 51 | 117 | 123..=126) || (code == 6 && cmd) || (code == 8 && !cmd))
            {
                return;
            }

            match code {
                // Escape -> cancel text / exit OCR mode / exit capture
                53 => {
                    if self.ivars().text_view.borrow().is_some() {
                        self.cancel_active_text_editor();
                    } else if self.ivars().state.borrow().ocr_active {
                        self.exit_ocr_mode();
                    } else {
                        self.emit_action(OverlayAction::Cancel);
                    }
                }
                // Return / Enter -> copy OCR text if in OCR mode, else copy & exit (or launch scroll/record)
                36 | 76 => {
                    if self.ivars().state.borrow().ocr_active {
                        self.copy_ocr_selection_and_finish();
                        return;
                    }
                    let mode = self.ivars().state.borrow().mode;
                    match mode {
                        OverlayInitialMode::Snapshot => self.trigger_export_action(ExportVerb::Copy),
                        OverlayInitialMode::ScrollPick => self.trigger_mode_handoff(true),
                        OverlayInitialMode::RecordPick => self.trigger_mode_handoff(false),
                    }
                }
                // Cmd+A -> Select all recognized text in OCR mode
                0 if cmd => {
                    if self.ivars().state.borrow().ocr_active {
                        self.select_all_recognized_text();
                    }
                }
                // Tab -> cycle overlapping snapped windows / full display
                48 => {
                    let mut st = self.ivars().state.borrow_mut();
                    if st.mouse_inside && st.selection.is_none() && matches!(st.drag, DragOperation::None) {
                        st.cycle_hover_snap();
                    }
                    drop(st);
                    self.redraw_chrome();
                }
                // C -> copy pixel color under cursor (when no Cmd) or Cmd+C copy OCR text / cropped image
                8 => {
                    if cmd {
                        if self.ivars().state.borrow().ocr_active {
                            self.copy_ocr_selection_and_finish();
                        } else {
                            self.trigger_export_action(ExportVerb::Copy);
                        }
                    } else {
                        let color_str = {
                            let st = self.ivars().state.borrow();
                            let fmt = st.color_format;
                            st.sample_cursor_color().map(|(_, _, rgb, _)| rgb.format(fmt))
                        };
                        if let Some(s) = color_str {
                            self.emit_action(OverlayAction::CopyColor(s));
                        }
                    }
                }
                // Cmd+S -> save image
                1 if cmd => {
                    self.trigger_export_action(ExportVerb::Save);
                }
                // Cmd+P -> pin image
                35 if cmd => {
                    self.trigger_export_action(ExportVerb::Pin);
                }
                // Cmd+O -> Toggle in-screenshot Live-Text Vision OCR
                31 if cmd => {
                    self.commit_active_text_editor();
                    self.toggle_ocr_mode();
                }
                // Cmd+Z / Shift+Cmd+Z -> Undo / Redo
                6 if cmd => {
                    let mut st = self.ivars().state.borrow_mut();
                    let changed = if shift { st.doc.redo() } else { st.doc.undo() };
                    if changed {
                        st.invalidate_preview();
                    }
                    drop(st);
                    self.sync_toolbar_undo_redo();
                    self.redraw_chrome();
                }
                // Backspace / Delete -> remove selected annotation
                51 | 117 => {
                    let mut st = self.ivars().state.borrow_mut();
                    if let Some(id) = st.doc.selected_id
                        && st.doc.remove_by_id(id)
                    {
                        st.invalidate_preview();
                    }
                    drop(st);
                    self.sync_toolbar_undo_redo();
                    self.redraw_chrome();
                }
                // Arrow keys -> 1px / 10px selection nudge
                123..=126 => {
                    let step = if shift { 10.0 } else { 1.0 };
                    let (dx, dy) = match code {
                        123 => (-step, 0.0),
                        124 => (step, 0.0),
                        126 => (0.0, -step),
                        125 => (0.0, step),
                        _ => (0.0, 0.0),
                    };
                    let mut st = self.ivars().state.borrow_mut();
                    if let Some(sel) = st.selection {
                        let bounds = st.display_local_bounds;
                        st.selection = Some(nudge_rect(sel, dx, dy, bounds));
                        st.invalidate_preview();
                    }
                    drop(st);
                    self.layout_toolbar();
                    self.redraw_chrome();
                }
                // Number keys 1..9 quick tool selection when selection exists
                18 | 19 | 20 | 21 | 23 | 22 | 26 | 28 | 25 if !cmd => {
                    let tool = match code {
                        18 => AnnotationTool::Rect,
                        19 => AnnotationTool::Ellipse,
                        20 => AnnotationTool::Arrow,
                        21 => AnnotationTool::Pen,
                        23 => AnnotationTool::Mosaic,
                        22 => AnnotationTool::Blur,
                        26 => AnnotationTool::Spotlight,
                        28 => AnnotationTool::StepCounter,
                        25 => AnnotationTool::Text,
                        _ => AnnotationTool::Select,
                    };
                    let next = {
                        let st = self.ivars().state.borrow();
                        if st.selection.is_none() { return; }
                        if st.active_tool == tool { AnnotationTool::Select } else { tool }
                    };
                    if let Some(tb) = self.ivars().toolbar_view.get() {
                        tb.set_active_tool(next);
                    }
                    self.handle_toolbar_event(ToolbarEvent::SelectTool(next));
                }
                _ => {}
            }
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
        let frame = CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new(screen_appkit_frame.width, screen_appkit_frame.height),
        );

        // 1. Strict Velo Layer-Hosting Separation for frozen screen image
        let backdrop_host_view = BackdropHostView::new(frame, mtm);
        let backdrop_layer = CALayer::layer();
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        backdrop_layer.setFrame(frame);
        backdrop_layer.setContentsScale(capture.backing_scale);
        let hdr = crate::platform::pasteboard::is_hdr_image(&capture.image);
        if hdr {
            configure_hdr_preview_layer(&backdrop_layer);
        }
        backdrop_layer.setContentsGravity(unsafe { kCAGravityResize });
        let any_img: &AnyObject =
            unsafe { &*((&*capture.image) as *const CGImage as *const AnyObject) };
        unsafe {
            backdrop_layer.setContents(Some(any_img));
        }
        CATransaction::commit();
        // Set layer BEFORE setWantsLayer(true) (Velo invariant)
        backdrop_host_view.setLayer(Some(&backdrop_layer));
        backdrop_host_view.setWantsLayer(true);

        let state = SharedOverlayState::new(
            capture,
            screen_appkit_frame,
            snap_candidates,
            mode,
            double_click_copies,
        );
        let shared = Rc::new(RefCell::new(state));

        // Both siblings must participate in the same layer tree. Otherwise the hosted
        // frozen image can cover drawing performed directly into the SDR window backing.
        let chrome_view = ChromeCanvasView::new(frame, Rc::clone(&shared), mtm);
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

    /// Pre-loads an already-stitched scrolling screenshot image directly into selection+annotation mode!
    pub fn set_initial_full_selection(&self) {
        {
            let mut st = self.ivars().state.borrow_mut();
            let b = st.display_local_bounds;
            let margin_x = (b.width * 0.08).min(80.0);
            let margin_y = (b.height * 0.08).min(60.0);
            st.selection = Some(Rect::new(
                margin_x,
                margin_y,
                (b.width - margin_x * 2.0).max(40.0),
                (b.height - margin_y * 2.0).max(40.0),
            ));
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
            if hit_test_resize_handle(sel, pt, 8.0).is_some() {
                return CursorKind::Crosshair;
            }
            if sel.contains(pt) {
                return CursorKind::OpenHand;
            }
            return CursorKind::Arrow;
        }
        CursorKind::Crosshair
    }

    fn handle_toolbar_event(&self, ev: ToolbarEvent) {
        // Buttons can become first responder with Full Keyboard Access. Route the next
        // selection shortcut to the overlay, while leaving an active text editor in charge.
        if self.ivars().text_view.borrow().is_none()
            && let Some(window) = self.window()
        {
            window.makeFirstResponder(Some(self));
        }
        match ev {
            ToolbarEvent::SelectTool(t) => {
                self.commit_active_text_editor();
                self.cancel_ocr_timer();
                {
                    let mut st = self.ivars().state.borrow_mut();
                    st.clear_ocr_state();
                    st.active_tool = t;
                    if t != AnnotationTool::Select {
                        st.doc.selected_id = None;
                    }
                }
                self.layout_toolbar();
                self.redraw_chrome();
            }
            ToolbarEvent::SelectColor(c) => {
                let mut modified = false;
                {
                    let mut st = self.ivars().state.borrow_mut();
                    st.active_color = c;
                    if st.active_tool == AnnotationTool::Select
                        && let Some(id) = st.doc.selected_id
                        && let Some(before) = st.doc.get_by_id(id).cloned()
                    {
                        let mut after = before.clone();
                        after.color = c;
                        st.doc.commit_modify(id, before, after);
                        st.invalidate_preview();
                        modified = true;
                    }
                }
                if let Some(ref tv) = *self.ivars().text_view.borrow() {
                    let ns_col = NSColor::colorWithSRGBRed_green_blue_alpha(c.r, c.g, c.b, 1.0);
                    tv.setTextColor(Some(&ns_col));
                }
                if modified {
                    self.sync_toolbar_undo_redo();
                    self.redraw_chrome();
                }
            }
            ToolbarEvent::SelectStrokeWidth(w) => {
                let mut modified = false;
                {
                    let mut st = self.ivars().state.borrow_mut();
                    st.active_stroke_width = w;
                    if st.active_tool == AnnotationTool::Select
                        && let Some(id) = st.doc.selected_id
                        && let Some(before) = st.doc.get_by_id(id).cloned()
                    {
                        let mut after = before.clone();
                        after.stroke_width = w;
                        if let AnnotationKind::Spotlight {
                            ref mut dim_opacity,
                            ..
                        } = after.kind
                        {
                            *dim_opacity = st.spotlight_dim_opacity();
                        }
                        st.doc.commit_modify(id, before, after);
                        st.invalidate_preview();
                        modified = true;
                    }
                }
                if let Some(ref tv) = *self.ivars().text_view.borrow() {
                    let sz = (12.0 + w * 2.5).clamp(14.0, 32.0);
                    tv.setFont(Some(&NSFont::systemFontOfSize(sz)));
                }
                if modified {
                    self.sync_toolbar_undo_redo();
                }
                self.redraw_chrome();
            }
            ToolbarEvent::SelectRedactMode(mode) => {
                self.ivars().state.borrow_mut().active_redact_mode = mode;
                self.redraw_chrome();
            }
            ToolbarEvent::SelectSpotlightShape(shape) => {
                self.ivars().state.borrow_mut().active_spotlight_shape = shape;
                self.redraw_chrome();
            }
            ToolbarEvent::Undo => {
                self.commit_active_text_editor();
                let mut st = self.ivars().state.borrow_mut();
                if st.doc.undo() {
                    st.invalidate_preview();
                }
                drop(st);
                self.sync_toolbar_undo_redo();
                self.redraw_chrome();
            }
            ToolbarEvent::Redo => {
                self.commit_active_text_editor();
                let mut st = self.ivars().state.borrow_mut();
                if st.doc.redo() {
                    st.invalidate_preview();
                }
                drop(st);
                self.sync_toolbar_undo_redo();
                self.redraw_chrome();
            }
            ToolbarEvent::ToggleOcr => {
                self.commit_active_text_editor();
                self.toggle_ocr_mode();
            }
            ToolbarEvent::OcrCopy => {
                self.copy_ocr_selection_and_finish();
            }
            ToolbarEvent::OcrSelectAll => {
                self.select_all_recognized_text();
            }
            ToolbarEvent::OcrOpenPanel => {
                let ocr_opt = self.ivars().state.borrow().ocr_result.clone();
                if let Some(ocr) = ocr_opt {
                    self.cancel_ocr_timer();
                    self.emit_action(OverlayAction::OpenOcrPanel(ocr));
                }
            }
            ToolbarEvent::StartScrollCapture => self.trigger_mode_handoff(true),
            ToolbarEvent::StartRecording => self.trigger_mode_handoff(false),
            ToolbarEvent::Pin => {
                self.commit_active_text_editor();
                self.trigger_export_action(ExportVerb::Pin);
            }
            ToolbarEvent::Save => {
                self.commit_active_text_editor();
                self.trigger_export_action(ExportVerb::Save);
            }
            ToolbarEvent::Copy => {
                self.commit_active_text_editor();
                self.trigger_export_action(ExportVerb::Copy);
            }
            ToolbarEvent::Cancel => {
                self.cancel_active_text_editor();
                self.cancel_ocr_timer();
                self.emit_action(OverlayAction::Cancel);
            }
        }
    }

    fn sync_toolbar_undo_redo(&self) {
        let (can_undo, can_redo) = {
            let st = self.ivars().state.borrow();
            (st.doc.can_undo(), st.doc.can_redo())
        };
        if let Some(tb) = self.ivars().toolbar_view.get() {
            tb.set_undo_redo_enabled(can_undo, can_redo);
        }
    }

    fn layout_toolbar(&self) {
        let (selection, bounds, mode) = {
            let st = self.ivars().state.borrow();
            (st.selection, st.display_local_bounds, st.mode)
        };
        let (Some(sel), OverlayInitialMode::Snapshot) = (selection, mode) else {
            if let Some(tb) = self.ivars().toolbar_view.get() {
                tb.setHidden(true);
            }
            return;
        };
        let tb = self.ivars().toolbar_view.get_or_init(|| {
            let owner = Weak::new(self);
            let tb = CapoToolbarView::new(
                move |event| {
                    if let Some(view) = owner.load() {
                        view.handle_toolbar_event(event);
                    }
                },
                bounds.width - 20.0,
                self.ivars().mtm,
            );
            // Keyboard shortcuts can select a tool or enter OCR before the first mouse-up.
            let st = self.ivars().state.borrow();
            if st.active_tool != AnnotationTool::Select {
                tb.set_active_tool(st.active_tool);
            }
            tb.set_ocr_active(
                st.ocr_active,
                st.ocr_result.is_some(),
                !st.ocr_selection.is_empty(),
            );
            tb.set_undo_redo_enabled(st.doc.can_undo(), st.doc.can_redo());
            drop(st);
            self.addSubview(&tb);
            tb
        });
        let placed = place_toolbar_rect(sel, tb.size_for_current_state(), bounds, 10.0);
        tb.setFrame(CGRect::new(
            CGPoint::new(placed.x, placed.y),
            CGSize::new(placed.width, placed.height),
        ));
        tb.setHidden(false);
    }

    fn hide_toolbar(&self) {
        crate::ui::icons::hide_tooltip();
        if let Some(tb) = self.ivars().toolbar_view.get() {
            tb.setHidden(true);
        }
    }

    fn redraw_chrome(&self) {
        self.ivars().chrome_view.setNeedsDisplay(true);
    }

    fn trigger_export_action(&self, verb: ExportVerb) {
        let action = self.ivars().state.borrow().export_action(verb);
        self.emit_action(action);
    }

    fn trigger_mode_handoff(&self, is_scroll: bool) {
        let action = self.ivars().state.borrow().mode_handoff(is_scroll);
        self.emit_action(action);
    }

    fn emit_action(&self, action: OverlayAction) {
        let callbacks = Rc::clone(&self.ivars().on_action);
        if let Some(ref cb) = *callbacks.borrow() {
            cb(action);
        }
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
