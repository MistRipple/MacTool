//! Fullscreen per-display capture overlay view:
//! - Strict Velo-style Layer-Hosting Separation (`backdrop_host_view` hosts the frozen `CGImage`
//!   via `CALayer` with `CATransaction::setDisableActions(true)`)
//! - EvenOdd dim mask, smart Z-order window snap preview, 8 resize handles, 1px/10px keyboard nudging
//! - Sharp 15x15 pixel Color Loupe with `C` copy & `Shift` format cycle (HEX/RGB/P3/HSL)
//! - 6 vector annotations (Rect, Ellipse, Arrow, Mosaic, Blur, StepCounter, Text) + Undo/Redo
//! - Embedded native `NSTextView` with full Chinese IME (`hasMarkedText()`) protection

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use block2::RcBlock;
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{AnyThread, DeclaredClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send};
use objc2_app_kit::{
    NSAlert, NSAlertSecondButtonReturn, NSAlertStyle, NSBezierPath, NSColor, NSCursor, NSEvent,
    NSEventModifierFlags, NSFont, NSGraphicsContext,
    NSStringDrawing, NSStringNSExtendedStringDrawing, NSTextDelegate, NSTextView,
    NSTextViewDelegate, NSTrackingArea, NSTrackingAreaOptions, NSView,
};
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGContext, CGDirectDisplayID, CGImage, CGInterpolationQuality,
};
use objc2_foundation::{NSDictionary, NSNotification, NSObject, NSObjectProtocol, NSString};
use objc2_quartz_core::{CALayer, CATransaction, kCAGravityResize};

use crate::core::annotation::{
    AnnotationDocument, AnnotationItem, AnnotationKind, AnnotationTool, RedactStyle, RgbaColor,
    constrain_square,
};
use crate::core::geometry::{
    Point, Rect, ResizeHandle, Size, apply_resize_handle, display_flipped_rect_to_global_appkit,
    hit_test_resize_handle, nudge_rect, place_loupe_rect, place_toolbar_rect,
};
use crate::core::pixel_ops::{ColorFormat, Rgb8, RgbaBuffer};
use crate::core::settings::current_lang;
use crate::platform::capture::DisplayCapture;
use crate::platform::pasteboard::{
    draw_vector_annotation, loupe_color_space, render_annotated_crop, rgba_to_cgimage, sample_loupe_in_space,
};
use crate::platform::window_snap::{SnapCandidate, pick_snap_rect};
use crate::ui::toolbar::{CapoToolbarView, TOOLBAR_WIDTH, ToolbarEvent};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayInitialMode {
    Snapshot,
    ScrollPick,
    RecordPick,
}

pub enum OverlayAction {
    Copy(CFRetained<CGImage>),
    Save(CFRetained<CGImage>),
    Pin {
        image: CFRetained<CGImage>,
        global_appkit_rect: Rect,
        backing_scale: f64,
    },
    CopyColor(String),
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
        // Nonempty only for a redaction begun with Shift. Keep the gesture mode until mouse-up.
        freehand_rel: Vec<Point>,
    },
    MovingAnnotation {
        id: u64,
        start_rel: Point,
        before: AnnotationItem,
    },
}

struct SharedOverlayState {
    display_id: CGDirectDisplayID,
    screen_appkit_frame: Rect,
    display_local_bounds: Rect,
    backing_scale: f64,
    mode: OverlayInitialMode,
    double_click_copies: bool,

    source_image: CFRetained<CGImage>,

    snap_candidates: Vec<SnapCandidate>,
    snap_cycle_index: usize,
    hovered_snap: Option<(Rect, Option<String>)>,

    selection: Option<Rect>,
    cursor: Point,
    mouse_inside: bool,
    color_format: ColorFormat,

    active_tool: AnnotationTool,
    active_color: RgbaColor,
    active_stroke_width: f64,
    doc: AnnotationDocument,
    drag: DragOperation,

    /// Cached composited selection preview (including pixel mosaic/blur + vectors) to keep 120Hz redraws smooth.
    cached_selection_preview: Option<(Rect, CFRetained<CGImage>)>,
    preview_dirty: bool,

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
        let bounds = Rect::new(0.0, 0.0, screen_appkit_frame.width, screen_appkit_frame.height);
        Self {
            display_id: capture.display_id,
            screen_appkit_frame,
            display_local_bounds: bounds,
            backing_scale: capture.backing_scale,
            mode,
            double_click_copies,
            source_image: capture.image.clone(),
            snap_candidates,
            snap_cycle_index: 0,
            hovered_snap: None,
            selection: None,
            cursor: Point::new(bounds.mid_x(), bounds.mid_y()),
            mouse_inside: false,
            color_format: ColorFormat::Hex,
            active_tool: AnnotationTool::Select,
            active_color: RgbaColor::RED,
            active_stroke_width: 3.5,
            doc: AnnotationDocument::new(),
            drag: DragOperation::None,
            cached_selection_preview: None,
            preview_dirty: false,
            active_text_origin_rel: None,
        }
    }

    fn initialize_cursor(&mut self, global: Point) {
        let screen = self.screen_appkit_frame;
        self.mouse_inside = global.x >= screen.x && global.x < screen.max_x()
            && global.y >= screen.y && global.y < screen.max_y();
        if self.mouse_inside {
            self.cursor = Point::new(global.x - screen.x, screen.max_y() - global.y);
            self.update_hover_snap();
        }
    }

    fn update_hover_snap(&mut self) {
        let (r, candidate) = pick_snap_rect(&self.snap_candidates, self.cursor, self.display_local_bounds, self.snap_cycle_index);
        self.hovered_snap = Some((r, candidate.map(|c| c.label.clone())));
    }

    fn resize_selection(&mut self, rect: Rect) {
        if let Some(previous) = self.selection.replace(rect) {
            self.doc.rebase_crop(previous, rect);
        }
        self.invalidate_preview();
    }

    fn highlighted_rect(&self) -> Option<Rect> {
        self.selection.or_else(|| self.hovered_snap.as_ref().map(|(r, _)| *r))
    }

    fn capture_rect(&self) -> Rect {
        self.highlighted_rect().unwrap_or(self.display_local_bounds)
    }

    fn render_crop(&self, rect: Rect) -> Option<CFRetained<CGImage>> {
        render_annotated_crop(&self.source_image, rect, self.backing_scale, self.doc.items())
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
                global_appkit_rect: display_flipped_rect_to_global_appkit(rect, self.screen_appkit_frame),
                backing_scale: self.backing_scale,
            },
        }
    }

    fn mode_handoff(&self, is_scroll: bool) -> OverlayAction {
        let local_rect = self.capture_rect();
        let global_appkit_rect = display_flipped_rect_to_global_appkit(local_rect, self.screen_appkit_frame);
        let display_id = self.display_id;
        let backing_scale = self.backing_scale;
        if is_scroll {
            OverlayAction::StartScrollCapture { display_id, local_rect, global_appkit_rect, backing_scale }
        } else {
            OverlayAction::StartRecording { display_id, local_rect, global_appkit_rect, backing_scale }
        }
    }

    fn invalidate_preview(&mut self) {
        self.preview_dirty = true;
    }

    fn refresh_preview_if_needed(&mut self) {
        let Some(sel) = self.selection else {
            self.cached_selection_preview = None;
            self.preview_dirty = false;
            return;
        };
        if self.doc.is_empty() {
            self.cached_selection_preview = None;
            self.preview_dirty = false;
            return;
        }
        if !self.preview_dirty
            && self
                .cached_selection_preview
                .as_ref()
                .is_some_and(|(r, _)| *r == sel)
        {
            return;
        }
        if let Some(img) = self.render_crop(sel) {
            self.cached_selection_preview = Some((sel, img));
        }
        self.preview_dirty = false;
    }

    fn build_draft_annotation(&self) -> Option<AnnotationItem> {
        let DragOperation::DrawingAnnotation {
            start_rel,
            current_rel,
            freehand_rel,
        } = &self.drag
        else {
            return None;
        };
        let shift = NSEvent::modifierFlags_class().contains(NSEventModifierFlags::Shift);
        let end = if shift
            && matches!(
                self.active_tool,
                AnnotationTool::Rect | AnnotationTool::Ellipse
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
            AnnotationTool::Mosaic => AnnotationKind::Redact {
                style: RedactStyle::Mosaic,
                points: freehand_rel.clone(),
                bounds: rect,
                brush_radius: (self.active_stroke_width * 4.0).max(12.0),
                intensity: (self.active_stroke_width * 3.0).round() as u32,
            },
            AnnotationTool::Blur => AnnotationKind::Redact {
                style: RedactStyle::Blur,
                points: freehand_rel.clone(),
                bounds: rect,
                brush_radius: (self.active_stroke_width * 4.5).max(14.0),
                intensity: (self.active_stroke_width * 2.5).round() as u32,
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
        let px_x = ((self.cursor.x * self.backing_scale).floor() as i32).clamp(0, CGImage::width(Some(&self.source_image)) as i32 - 1);
        let px_y = ((self.cursor.y * self.backing_scale).floor() as i32).clamp(0, CGImage::height(Some(&self.source_image)) as i32 - 1);
        let cs = loupe_color_space(self.color_format)?;
        let (rgb, patch) = sample_loupe_in_space(&self.source_image, px_x, px_y, 15, &cs)?;
        Some((px_x, px_y, rgb, patch))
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
    fn new(frame: CGRect, state: Rc<RefCell<SharedOverlayState>>, mtm: MainThreadMarker) -> Retained<Self> {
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
                if mods.contains(NSEventModifierFlags::Command) {
                    if let Some(ref cb) = *self.ivars().on_commit.borrow() {
                        cb();
                    }
                    return objc2::runtime::Bool::YES;
                }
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
    backdrop_host_view: Retained<NSView>,
    chrome_view: Retained<ChromeCanvasView>,
    toolbar_view: RefCell<Option<Retained<CapoToolbarView>>>,
    text_view: RefCell<Option<Retained<NSTextView>>>,
    text_delegate: RefCell<Option<Retained<TextEditorDelegate>>>,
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
        fn mouse_entered(&self, event: &NSEvent) {
            let pt = self.local_point_from_event(event);
            {
                let mut st = self.ivars().state.borrow_mut();
                st.mouse_inside = true;
                st.cursor = pt;
                st.update_hover_snap();
            }
            if let Some(win) = self.window() {
                win.makeKeyAndOrderFront(None);
                if let Some(editor) = self.ivars().text_view.borrow().as_deref() {
                    let _ = win.makeFirstResponder(Some(editor));
                } else {
                    let _ = win.makeFirstResponder(Some(self));
                }
            }
            self.redraw_chrome();
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            {
                let mut st = self.ivars().state.borrow_mut();
                st.mouse_inside = false;
            }
            self.redraw_chrome();
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            let pt = self.local_point_from_event(event);
            let cursor_kind = {
                let mut st = self.ivars().state.borrow_mut();
                st.mouse_inside = true;
                st.cursor = pt;
                if st.selection.is_none() {
                    st.update_hover_snap();
                }
                self.desired_cursor_kind(&st, pt)
            };
            apply_cursor(cursor_kind);
            self.redraw_chrome();
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let pt = self.local_point_from_event(event);

            // If a text editor is open and user clicked outside it, commit the text first.
            if self.ivars().text_view.borrow().is_some() {
                self.commit_active_text_editor();
                return;
            }

            // Double-click inside selection -> execute configured quick action (default: Copy & exit)
            if event.clickCount() == 2 {
                let (sel_opt, tool, dc_copies) = {
                    let st = self.ivars().state.borrow();
                    (st.selection, st.active_tool, st.double_click_copies)
                };
                if tool == AnnotationTool::Select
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
                                st.invalidate_preview();
                            }
                            AnnotationTool::Text => {
                                open_text_at = Some((rel, sel));
                            }
                            AnnotationTool::Rect
                            | AnnotationTool::Ellipse
                            | AnnotationTool::Arrow
                            | AnnotationTool::Mosaic
                            | AnnotationTool::Blur => {
                                st.drag = DragOperation::DrawingAnnotation {
                                    start_rel: rel,
                                    current_rel: rel,
                                    freehand_rel: if matches!(st.active_tool, AnnotationTool::Mosaic | AnnotationTool::Blur)
                                        && event.modifierFlags().contains(NSEventModifierFlags::Shift)
                                    {
                                        vec![rel]
                                    } else {
                                        Vec::new()
                                    },
                                };
                            }
                        }
                    } else if st.active_tool == AnnotationTool::Select {
                        // Clicking outside selection starts a brand-new selection
                        st.selection = None;
                        st.doc.clear();
                        st.invalidate_preview();
                        st.drag = DragOperation::Selecting {
                            origin: pt,
                            moved: false,
                        };
                        self.hide_toolbar();
                    }
                } else {
                    st.drag = DragOperation::Selecting {
                        origin: pt,
                        moved: false,
                    };
                }
            }

            if let Some((rel, sel)) = open_text_at {
                self.begin_text_editor(rel, sel);
            }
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
                    DragOperation::Selecting { origin, .. } => {
                        let dist = (pt.x - origin.x).hypot(pt.y - origin.y);
                        let moved = dist >= 4.0;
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
                                .is_some_and(|last| (last.x - rel.x).hypot(last.y - rel.y) >= 3.0)
                            {
                                freehand_rel.push(rel);
                            }
                            st.drag = DragOperation::DrawingAnnotation {
                                start_rel,
                                current_rel: rel,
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
                    DragOperation::None => {}
                }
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
                            // Mouse-up can arrive without an intervening tracking-area event.
                            st.update_hover_snap();
                            if let Some((snap_rect, _)) = st.hovered_snap.clone() {
                                st.selection = Some(snap_rect);
                            }
                        } else if let Some(sel) = st.selection
                            && (sel.width < 6.0 || sel.height < 6.0)
                        {
                            st.selection = None;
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
                        let Some(sel) = st.selection else { return };
                        let end = Point::new((pt.x - sel.x).clamp(0.0, sel.width), (pt.y - sel.y).clamp(0.0, sel.height));
                        if freehand_rel.last().is_some_and(|p| *p != end) {
                            freehand_rel.push(end);
                        }
                        st.drag = DragOperation::DrawingAnnotation { start_rel, current_rel: end, freehand_rel };
                        if let Some(item) = st.build_draft_annotation() {
                            let bb = item.bounding_box();
                            if bb.width >= 4.0 || bb.height >= 4.0 {
                                st.doc.push(item);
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
                    _ => {}
                }
            }

            if let Some(mode) = auto_launch {
                match mode {
                    OverlayInitialMode::ScrollPick => self.trigger_mode_handoff(true),
                    OverlayInitialMode::RecordPick => self.trigger_mode_handoff(false),
                    OverlayInitialMode::Snapshot => {}
                }
                return;
            }

            self.layout_toolbar();
            self.redraw_chrome();
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, _event: &NSEvent) {
            if self.ivars().text_view.borrow().is_some() {
                self.cancel_active_text_editor();
                return;
            }
            let had_selection = {
                let mut st = self.ivars().state.borrow_mut();
                if st.selection.is_some() {
                    st.selection = None;
                    st.doc.clear();
                    st.active_tool = AnnotationTool::Select;
                    st.invalidate_preview();
                    true
                } else {
                    false
                }
            };
            if had_selection {
                if let Some(ref tb) = *self.ivars().toolbar_view.borrow() {
                    tb.set_active_tool(AnnotationTool::Select);
                }
                self.hide_toolbar();
                self.redraw_chrome();
            } else {
                self.emit_action(OverlayAction::Cancel);
            }
        }

        #[unsafe(method(flagsChanged:))]
        fn flags_changed(&self, event: &NSEvent) {
            // Pressing Shift while no selection is locked cycles the color loupe format (HEX/RGB/P3/HSL)
            let mods = event.modifierFlags();
            if event.keyCode() == 56 || event.keyCode() == 60 {
                if mods.contains(NSEventModifierFlags::Shift) {
                    let mut st = self.ivars().state.borrow_mut();
                    if st.selection.is_none() {
                        st.color_format = st.color_format.next();
                    }
                }
                self.redraw_chrome();
            }
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            let mods = event.modifierFlags();
            let cmd = mods.contains(NSEventModifierFlags::Command);
            let shift = mods.contains(NSEventModifierFlags::Shift);
            let code = event.keyCode();

            match code {
                // Escape -> cancel text / exit capture
                53 => {
                    if self.ivars().text_view.borrow().is_some() {
                        self.cancel_active_text_editor();
                    } else {
                        self.emit_action(OverlayAction::Cancel);
                    }
                }
                // Return / Enter -> copy & exit (or launch scroll/record)
                36 | 76 => {
                    let mode = self.ivars().state.borrow().mode;
                    match mode {
                        OverlayInitialMode::Snapshot => self.trigger_export_action(ExportVerb::Copy),
                        OverlayInitialMode::ScrollPick => self.trigger_mode_handoff(true),
                        OverlayInitialMode::RecordPick => self.trigger_mode_handoff(false),
                    }
                }
                // Tab -> cycle overlapping snapped windows / full display
                48 => {
                    let mut st = self.ivars().state.borrow_mut();
                    if st.selection.is_none() {
                        st.snap_cycle_index = st.snap_cycle_index.wrapping_add(1);
                        st.update_hover_snap();
                    }
                    drop(st);
                    self.redraw_chrome();
                }
                // C -> copy pixel color under cursor (when no Cmd) or Cmd+C copy cropped image
                8 => {
                    if cmd {
                        self.trigger_export_action(ExportVerb::Copy);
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
                // Cmd+Z / Shift+Cmd+Z -> Undo / Redo
                6 if cmd => {
                    let mut st = self.ivars().state.borrow_mut();
                    let changed = if shift { st.doc.redo() } else { st.doc.undo() };
                    if changed {
                        st.invalidate_preview();
                    }
                    drop(st);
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
                // Number keys 1..7 quick tool selection when selection exists
                18 | 19 | 20 | 21 | 23 | 22 | 26 if !cmd => {
                    let tool = match code {
                        18 => AnnotationTool::Rect,
                        19 => AnnotationTool::Ellipse,
                        20 => AnnotationTool::Arrow,
                        21 => AnnotationTool::Mosaic,
                        23 => AnnotationTool::Blur,
                        22 => AnnotationTool::StepCounter,
                        26 => AnnotationTool::Text,
                        _ => AnnotationTool::Select,
                    };
                    let has_sel = self.ivars().state.borrow().selection.is_some();
                    if has_sel {
                        let next = {
                            let mut st = self.ivars().state.borrow_mut();
                            let n = if st.active_tool == tool {
                                AnnotationTool::Select
                            } else {
                                tool
                            };
                            st.active_tool = n;
                            n
                        };
                        if let Some(ref tb) = *self.ivars().toolbar_view.borrow() {
                            tb.set_active_tool(next);
                        }
                        self.layout_toolbar();
                        self.redraw_chrome();
                    }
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
        let backdrop_host_view = NSView::initWithFrame(mtm.alloc::<NSView>(), frame);
        let backdrop_layer = CALayer::layer();
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        backdrop_layer.setFrame(frame);
        backdrop_layer.setContentsScale(capture.backing_scale);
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

        let mut state = SharedOverlayState::new(capture, screen_appkit_frame, snap_candidates, mode, double_click_copies);
        let global = NSEvent::mouseLocation();
        state.initialize_cursor(Point::new(global.x, global.y));
        let shared = Rc::new(RefCell::new(state));

        let chrome_view = ChromeCanvasView::new(frame, Rc::clone(&shared), mtm);

        let this = mtm.alloc::<Self>().set_ivars(OverlayViewIvars {
            state: shared,
            on_action,
            backdrop_host_view,
            chrome_view,
            toolbar_view: RefCell::new(None),
            text_view: RefCell::new(None),
            text_delegate: RefCell::new(None),
            mtm,
            has_tracking: Cell::new(false),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };

        view.addSubview(&view.ivars().backdrop_host_view);
        view.addSubview(&view.ivars().chrome_view);

        // Mount floating Liquid Glass toolbar (hidden until a selection is finalized).
        let owner = Weak::from_retained(&view);
        let tb = CapoToolbarView::new(
            move |ev| {
                if let Some(view) = owner.load() { view.handle_toolbar_event(ev); }
            },
            mtm,
        );
        tb.setHidden(true);
        view.addSubview(&tb);
        *view.ivars().toolbar_view.borrow_mut() = Some(tb);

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

    fn local_point_from_event(&self, event: &NSEvent) -> Point {
        let win_pt = event.locationInWindow();
        let local = self.convertPoint_fromView(win_pt, None);
        Point::new(local.x, local.y)
    }

    fn desired_cursor_kind(&self, st: &SharedOverlayState, pt: Point) -> CursorKind {
        if let Some(sel) = st.selection {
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
        match ev {
            ToolbarEvent::SelectTool(t) => {
                self.commit_active_text_editor();
                self.ivars().state.borrow_mut().active_tool = t;
                self.layout_toolbar();
                self.redraw_chrome();
            }
            ToolbarEvent::SelectColor(c) => {
                self.ivars().state.borrow_mut().active_color = c;
                if let Some(ref tv) = *self.ivars().text_view.borrow() {
                    let ns_col = NSColor::colorWithSRGBRed_green_blue_alpha(c.r, c.g, c.b, 1.0);
                    tv.setTextColor(Some(&ns_col));
                }
            }
            ToolbarEvent::SelectStrokeWidth(w) => {
                self.ivars().state.borrow_mut().active_stroke_width = w;
                if let Some(ref tv) = *self.ivars().text_view.borrow() {
                    let sz = (12.0 + w * 2.5).clamp(14.0, 32.0);
                    tv.setFont(Some(&NSFont::systemFontOfSize(sz)));
                }
            }
            ToolbarEvent::Undo => {
                let mut st = self.ivars().state.borrow_mut();
                if st.doc.undo() {
                    st.invalidate_preview();
                }
                drop(st);
                self.redraw_chrome();
            }
            ToolbarEvent::Redo => {
                let mut st = self.ivars().state.borrow_mut();
                if st.doc.redo() {
                    st.invalidate_preview();
                }
                drop(st);
                self.redraw_chrome();
            }
            ToolbarEvent::StartScrollCapture => {
                self.commit_active_text_editor();
                self.trigger_mode_handoff(true);
            }
            ToolbarEvent::StartRecording => {
                self.commit_active_text_editor();
                self.trigger_mode_handoff(false);
            }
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
                self.emit_action(OverlayAction::Cancel);
            }
        }
    }

    fn begin_text_editor(&self, rel_origin: Point, sel: Rect) {
        self.commit_active_text_editor();
        let mtm = self.ivars().mtm;
        let (color, stroke_w) = {
            let mut st = self.ivars().state.borrow_mut();
            st.active_text_origin_rel = Some(rel_origin);
            (st.active_color, st.active_stroke_width)
        };
        let font_size = (12.0 + stroke_w * 2.5).clamp(14.0, 32.0);
        let init_w = (sel.max_x() - (sel.x + rel_origin.x)).clamp(80.0, 260.0);
        let init_h = (font_size * 1.6).max(28.0);
        let frame = CGRect::new(
            CGPoint::new(sel.x + rel_origin.x, sel.y + rel_origin.y),
            CGSize::new(init_w, init_h),
        );

        let tv = NSTextView::initWithFrame(mtm.alloc::<NSTextView>(), frame);
        tv.setDrawsBackground(false);
        tv.setRichText(false);
        tv.setAllowsUndo(true);
        tv.setFont(Some(&NSFont::systemFontOfSize(font_size)));
        let ns_col = NSColor::colorWithSRGBRed_green_blue_alpha(color.r, color.g, color.b, 1.0);
        tv.setTextColor(Some(&ns_col));
        tv.setInsertionPointColor(Some(&ns_col));
        tv.setWantsLayer(true);
        if let Some(layer) = tv.layer() {
            layer.setBorderWidth(1.0);
            let border = objc2_core_graphics::CGColor::new_srgb(1.0, 1.0, 1.0, 0.75);
            layer.setBorderColor(Some(&border));
            layer.setCornerRadius(4.0);
        }

        let owner = Weak::new(self);
        let commit_owner = owner.clone();
        let cancel_owner = owner.clone();
        let delegate = TextEditorDelegate::new(
            move || { if let Some(view) = owner.load() { view.resize_active_text_editor(); } },
            move || { if let Some(view) = commit_owner.load() { view.commit_active_text_editor(); } },
            move || { if let Some(view) = cancel_owner.load() { view.cancel_active_text_editor(); } },
            mtm,
        );
        let proto: &ProtocolObject<dyn NSTextViewDelegate> = ProtocolObject::from_ref(&*delegate);
        tv.setDelegate(Some(proto));

        self.addSubview(&tv);
        if let Some(win) = self.window() {
            let _ = win.makeFirstResponder(Some(&tv));
        }
        *self.ivars().text_view.borrow_mut() = Some(tv);
        *self.ivars().text_delegate.borrow_mut() = Some(delegate);
    }

    fn resize_active_text_editor(&self) {
        let Some(ref tv) = *self.ivars().text_view.borrow() else {
            return;
        };
        let Some(lm) = (unsafe { tv.layoutManager() }) else {
            return;
        };
        let Some(tc) = (unsafe { tv.textContainer() }) else {
            return;
        };
        lm.ensureLayoutForTextContainer(&tc);
        let used = lm.usedRectForTextContainer(&tc);
        let mut frame = tv.frame();
        let max_w = self
            .ivars()
            .state
            .borrow()
            .selection
            .map(|s| (s.max_x() - frame.origin.x).max(80.0))
            .unwrap_or(360.0);
        frame.size.width = (used.size.width + 24.0).clamp(80.0, max_w);
        frame.size.height = (used.size.height + 12.0).max(28.0);
        tv.setFrame(frame);
    }

    fn commit_active_text_editor(&self) {
        let tv_opt = self.ivars().text_view.borrow_mut().take();
        let _del = self.ivars().text_delegate.borrow_mut().take();
        let Some(tv) = tv_opt else {
            return;
        };

        let text = tv.string().to_string();
        let frame = tv.frame();
        tv.removeFromSuperview();

        if let Some(win) = self.window() {
            let _ = win.makeFirstResponder(Some(self));
        }

        if !text.trim().is_empty() {
            let mut st = self.ivars().state.borrow_mut();
            if let Some(origin_rel) = st.active_text_origin_rel.take() {
                let color = st.active_color;
                let sw = st.active_stroke_width;
                let font_size = (12.0 + sw * 2.5).clamp(14.0, 32.0);
                st.doc.push(AnnotationItem {
                    id: 0,
                    color,
                    stroke_width: sw,
                    kind: AnnotationKind::Text {
                        origin: origin_rel,
                        text,
                        font_size,
                        measured_size: (frame.size.width, frame.size.height),
                    },
                });
                st.invalidate_preview();
            }
        } else {
            self.ivars().state.borrow_mut().active_text_origin_rel = None;
        }
        self.redraw_chrome();
    }

    fn cancel_active_text_editor(&self) {
        if let Some(tv) = self.ivars().text_view.borrow_mut().take() {
            tv.removeFromSuperview();
        }
        *self.ivars().text_delegate.borrow_mut() = None;
        self.ivars().state.borrow_mut().active_text_origin_rel = None;
        if let Some(win) = self.window() {
            let _ = win.makeFirstResponder(Some(self));
        }
        self.redraw_chrome();
    }

    fn layout_toolbar(&self) {
        let Some(ref tb) = *self.ivars().toolbar_view.borrow() else {
            return;
        };
        let (sel_opt, bounds, mode) = {
            let st = self.ivars().state.borrow();
            (st.selection, st.display_local_bounds, st.mode)
        };
        if mode != OverlayInitialMode::Snapshot {
            tb.setHidden(true);
            return;
        }
        if let Some(sel) = sel_opt {
            let h = tb.total_height_for_current_state();
            let placed = place_toolbar_rect(sel, Size::new(TOOLBAR_WIDTH, h), bounds, 10.0);
            tb.setFrame(CGRect::new(
                CGPoint::new(placed.x, placed.y),
                CGSize::new(placed.width, placed.height),
            ));
            tb.setHidden(false);
        } else {
            tb.setHidden(true);
        }
    }

    fn hide_toolbar(&self) {
        crate::ui::icons::hide_tooltip();
        if let Some(ref tb) = *self.ivars().toolbar_view.borrow() {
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
        if self.ivars().state.borrow().doc.is_empty() {
            let action = self.ivars().state.borrow().mode_handoff(is_scroll);
            self.emit_action(action);
            return;
        }
        let Some(window) = self.window() else { return };
        if window.attachedSheet().is_some() { return; }
        let lang = current_lang();
        let alert = NSAlert::new(self.ivars().mtm);
        alert.setAlertStyle(NSAlertStyle::Warning);
        alert.setMessageText(&NSString::from_str(lang.pick("切换到实时采集？", "Switch to live capture?")));
        alert.setInformativeText(&NSString::from_str(lang.pick(
            "切换后将放弃这张截图上的标注。实时采集会显示原始屏幕内容，包括已打码的区域。",
            "Switching discards the screenshot annotations. Live capture shows the original screen content, including redacted areas.",
        )));
        alert.addButtonWithTitle(&NSString::from_str(lang.pick("继续编辑截图", "Keep Editing")));
        let confirm = if is_scroll { lang.pick("开始滚动截图", "Start Scrolling Capture") } else { lang.pick("开始录制", "Start Recording") };
        alert.addButtonWithTitle(&NSString::from_str(confirm));
        let owner = Weak::new(self);
        let reply = RcBlock::new(move |choice| {
            if choice == NSAlertSecondButtonReturn && let Some(view) = owner.load() && view.window().is_some() {
                let action = view.ivars().state.borrow().mode_handoff(is_scroll);
                view.emit_action(action);
            }
        });
        alert.beginSheetModalForWindow_completionHandler(&window, Some(&reply));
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
fn draw_overlay_chrome(ctx: &CGContext, st: &mut SharedOverlayState) {
    let bounds = st.display_local_bounds;
    let active_rect = st.highlighted_rect();

    // 1. EvenOdd dark dim mask leaving the active selection/snapped window at 100% original brightness
    CGContext::save_g_state(Some(ctx));
    let dim_color = objc2_core_graphics::CGColor::new_srgb(0.0, 0.0, 0.0, 0.42);
    CGContext::set_fill_color_with_color(Some(ctx), Some(&dim_color));
    CGContext::begin_path(Some(ctx));
    CGContext::add_rect(
        Some(ctx),
        CGRect::new(
            CGPoint::new(bounds.x, bounds.y),
            CGSize::new(bounds.width, bounds.height),
        ),
    );
    if let Some(r) = active_rect {
        CGContext::add_rect(
            Some(ctx),
            CGRect::new(CGPoint::new(r.x, r.y), CGSize::new(r.width, r.height)),
        );
    }
    CGContext::eo_fill_path(Some(ctx));
    CGContext::restore_g_state(Some(ctx));

    // 2. Render cached annotated selection preview (includes mosaic/blur redactions) + live draft item
    if let Some(sel) = st.selection {
        if let Some((cached_rect, ref img)) = st.cached_selection_preview
            && cached_rect == sel
        {
            CGContext::save_g_state(Some(ctx));
            // Flip locally to draw CGImage right-side-up in flipped NSView context
            CGContext::translate_ctm(Some(ctx), sel.x, sel.y + sel.height);
            CGContext::scale_ctm(Some(ctx), 1.0, -1.0);
            CGContext::draw_image(
                Some(ctx),
                CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(sel.width, sel.height)),
                Some(img),
            );
            CGContext::restore_g_state(Some(ctx));
        }

        // Draw live draft annotation while dragging
        if let Some(draft) = st.build_draft_annotation() {
            CGContext::save_g_state(Some(ctx));
            CGContext::clip_to_rect(
                Some(ctx),
                CGRect::new(CGPoint::new(sel.x, sel.y), CGSize::new(sel.width, sel.height)),
            );
            CGContext::translate_ctm(Some(ctx), sel.x, sel.y);
            if matches!(draft.kind, AnnotationKind::Redact { .. }) {
                let bb = draft.bounding_box();
                let dash = objc2_core_graphics::CGColor::new_srgb(1.0, 1.0, 1.0, 0.85);
                CGContext::set_stroke_color_with_color(Some(ctx), Some(&dash));
                CGContext::set_line_width(Some(ctx), 1.5);
                CGContext::stroke_rect(
                    Some(ctx),
                    CGRect::new(CGPoint::new(bb.x, bb.y), CGSize::new(bb.width, bb.height)),
                );
            } else {
                draw_vector_annotation(ctx, &draft);
            }
            CGContext::restore_g_state(Some(ctx));
        }

        // Highlight selected existing annotation box
        if let Some(sel_id) = st.doc.selected_id
            && let Some(item) = st.doc.get_by_id(sel_id)
        {
            let bb = item.bounding_box();
            CGContext::save_g_state(Some(ctx));
            let hi = objc2_core_graphics::CGColor::new_srgb(0.24, 0.72, 1.0, 0.9);
            CGContext::set_stroke_color_with_color(Some(ctx), Some(&hi));
            CGContext::set_line_width(Some(ctx), 1.2);
            CGContext::stroke_rect(
                Some(ctx),
                CGRect::new(
                    CGPoint::new(sel.x + bb.x - 3.0, sel.y + bb.y - 3.0),
                    CGSize::new(bb.width + 6.0, bb.height + 6.0),
                ),
            );
            CGContext::restore_g_state(Some(ctx));
        }
    }

    // 3. Draw crisp border, 8 handles, and top dimension badge
    if let Some(r) = active_rect {
        let accent = match st.mode {
            OverlayInitialMode::Snapshot => {
                objc2_core_graphics::CGColor::new_srgb(0.18, 0.68, 1.0, 0.96)
            }
            OverlayInitialMode::ScrollPick => {
                objc2_core_graphics::CGColor::new_srgb(0.22, 0.86, 0.52, 0.96)
            }
            OverlayInitialMode::RecordPick => {
                objc2_core_graphics::CGColor::new_srgb(0.98, 0.32, 0.28, 0.96)
            }
        };
        CGContext::save_g_state(Some(ctx));
        CGContext::set_stroke_color_with_color(Some(ctx), Some(&accent));
        CGContext::set_line_width(Some(ctx), if st.selection.is_some() { 1.5 } else { 2.0 });
        CGContext::stroke_rect(
            Some(ctx),
            CGRect::new(CGPoint::new(r.x, r.y), CGSize::new(r.width, r.height)),
        );

        if st.selection.is_some() {
            let white = objc2_core_graphics::CGColor::new_srgb(1.0, 1.0, 1.0, 1.0);
            for handle in ResizeHandle::ALL {
                let c = handle.center(r);
                let hr = CGRect::new(CGPoint::new(c.x - 4.0, c.y - 4.0), CGSize::new(8.0, 8.0));
                CGContext::set_fill_color_with_color(Some(ctx), Some(&white));
                CGContext::fill_ellipse_in_rect(Some(ctx), hr);
                CGContext::set_stroke_color_with_color(Some(ctx), Some(&accent));
                CGContext::set_line_width(Some(ctx), 1.4);
                CGContext::stroke_ellipse_in_rect(Some(ctx), hr);
            }
        }
        CGContext::restore_g_state(Some(ctx));

        // Top dimension pill
        let px_w = (r.width * st.backing_scale).round() as u32;
        let px_h = (r.height * st.backing_scale).round() as u32;
        let label = if st.selection.is_none()
            && let Some((_, Some(ref win_label))) = st.hovered_snap
        {
            format!("{px_w} × {px_h}  ·  {win_label}")
        } else {
            format!("{px_w} × {px_h}")
        };
        let badge_y = if r.y >= 30.0 { r.y - 26.0 } else { r.y + 8.0 };
        draw_pill_label(&label, Point::new(r.x + 2.0, badge_y));
    }

    // 4. Mode instruction banner when entering direct ScrollPick or RecordPick
    if st.selection.is_none() && st.mode != OverlayInitialMode::Snapshot {
        let lang = current_lang();
        let banner = match st.mode {
            OverlayInitialMode::ScrollPick => lang.pick(
                "滚动长截图：点击窗口或框选可滚动区域 · Esc 取消",
                "Scrolling Capture: Click a window or drag a scrollable area · Esc to cancel",
            ),
            OverlayInitialMode::RecordPick => lang.pick(
                "屏幕录制：点击窗口或框选录制区域 · Esc 取消",
                "Screen Recording: Click a window or drag an area · Esc to cancel",
            ),
            OverlayInitialMode::Snapshot => "",
        };
        draw_pill_label(banner, Point::new((bounds.width - 360.0) * 0.5, 44.0));
    }

    // 5. Pixel-sharp 15x15 Color Loupe (shown while hovering or resizing selection, hidden during annotation drawing)
    let show_loupe = st.mouse_inside
        && (st.selection.is_none()
            || matches!(
                st.drag,
                DragOperation::Selecting { .. } | DragOperation::ResizingSelection { .. }
            ));
    if show_loupe && let Some((px_x, px_y, rgb, patch)) = st.sample_cursor_color() {
        draw_color_loupe(ctx, st.cursor, bounds, px_x, px_y, rgb, &patch, st.color_format);
    }
}

fn draw_pill_label(text: &str, origin: Point) {
    let font = NSFont::monospacedDigitSystemFontOfSize_weight(11.5, 0.23);
    let fg = NSColor::whiteColor();
    let k_font = unsafe { objc2_app_kit::NSFontAttributeName };
    let k_color = unsafe { objc2_app_kit::NSForegroundColorAttributeName };
    let keys = [k_font, k_color];
    let vals: [&AnyObject; 2] = [font.as_ref(), fg.as_ref()];
    let attrs: Retained<NSDictionary<NSString, AnyObject>> =
        NSDictionary::from_slices(&keys, &vals);
    let ns_str = NSString::from_str(text);
    let sz = unsafe {
        ns_str.boundingRectWithSize_options_attributes_context(
            CGSize::new(420.0, 22.0),
            objc2_app_kit::NSStringDrawingOptions::UsesLineFragmentOrigin,
            Some(&attrs),
            None,
        )
    };
    let pill = CGRect::new(
        CGPoint::new(origin.x, origin.y),
        CGSize::new(sz.size.width.ceil() + 16.0, 22.0),
    );
    let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(pill, 6.0, 6.0);
    NSColor::colorWithSRGBRed_green_blue_alpha(0.08, 0.09, 0.12, 0.84).setFill();
    path.fill();

    let text_rect = CGRect::new(
        CGPoint::new(pill.origin.x + 8.0, pill.origin.y + 3.0),
        CGSize::new(pill.size.width - 14.0, 18.0),
    );
    unsafe {
        ns_str.drawInRect_withAttributes(text_rect, Some(&attrs));
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_color_loupe(
    ctx: &CGContext,
    cursor: Point,
    bounds: Rect,
    px_x: i32,
    px_y: i32,
    rgb: Rgb8,
    patch: &[u8],
    format: ColorFormat,
) {
    let loupe_w = if format == ColorFormat::DisplayP3 { 250.0 } else { 136.0 };
    let grid_h = 120.0;
    let footer_h = 44.0;
    let total_h = grid_h + footer_h;
    let rect = place_loupe_rect(cursor, Size::new(loupe_w, total_h), bounds);

    // Outer dark rounded container
    let outer_cgr = CGRect::new(
        CGPoint::new(rect.x, rect.y),
        CGSize::new(rect.width, rect.height),
    );
    let outer_path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(outer_cgr, 10.0, 10.0);
    NSColor::colorWithSRGBRed_green_blue_alpha(0.08, 0.09, 0.12, 0.92).setFill();
    outer_path.fill();

    // Draw 15x15 patch with nearest-neighbor crispness
    if let Some(patch_buf) = RgbaBuffer::from_rgba(15, 15, patch.to_vec())
        && let Some(cs) = loupe_color_space(format)
        && let Some(patch_img) = rgba_to_cgimage(&patch_buf, Some(&cs))
    {
        CGContext::save_g_state(Some(ctx));
        let img_rect = CGRect::new(
            CGPoint::new(rect.mid_x() - (grid_h - 6.0) * 0.5, rect.y + 3.0),
            CGSize::new(grid_h - 6.0, grid_h - 6.0),
        );
        CGContext::clip_to_rect(Some(ctx), img_rect);
        CGContext::set_interpolation_quality(Some(ctx), CGInterpolationQuality::None);
        CGContext::translate_ctm(Some(ctx), img_rect.origin.x, img_rect.origin.y + img_rect.size.height);
        CGContext::scale_ctm(Some(ctx), 1.0, -1.0);
        CGContext::draw_image(
            Some(ctx),
            CGRect::new(CGPoint::new(0.0, 0.0), img_rect.size),
            Some(&patch_img),
        );
        CGContext::restore_g_state(Some(ctx));

        // Center pixel crosshair square
        let cell_w = img_rect.size.width / 15.0;
        let cell_h = img_rect.size.height / 15.0;
        let cx = img_rect.origin.x + 7.0 * cell_w;
        let cy = img_rect.origin.y + 7.0 * cell_h;
        CGContext::save_g_state(Some(ctx));
        let cross_col = if rgb.luminance() > 0.55 {
            objc2_core_graphics::CGColor::new_srgb(0.0, 0.0, 0.0, 0.9)
        } else {
            objc2_core_graphics::CGColor::new_srgb(1.0, 1.0, 1.0, 0.95)
        };
        CGContext::set_stroke_color_with_color(Some(ctx), Some(&cross_col));
        CGContext::set_line_width(Some(ctx), 1.4);
        CGContext::stroke_rect(
            Some(ctx),
            CGRect::new(CGPoint::new(cx, cy), CGSize::new(cell_w, cell_h)),
        );
        CGContext::restore_g_state(Some(ctx));
    }

    // Color swatch + coordinate + formatted value + shortcut hint
    let swatch = CGRect::new(
        CGPoint::new(rect.x + 8.0, rect.y + grid_h + 6.0),
        CGSize::new(12.0, 12.0),
    );
    let (r, g, b) = (f64::from(rgb.r) / 255.0, f64::from(rgb.g) / 255.0, f64::from(rgb.b) / 255.0);
    let swatch_color = if format == ColorFormat::DisplayP3 {
        NSColor::colorWithDisplayP3Red_green_blue_alpha(r, g, b, 1.0)
    } else {
        NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, 1.0)
    };
    swatch_color.setFill();
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(swatch, 3.0, 3.0).fill();

    let font = NSFont::monospacedDigitSystemFontOfSize_weight(10.5, 0.23);
    let fg = NSColor::whiteColor();
    let k_font = unsafe { objc2_app_kit::NSFontAttributeName };
    let k_color = unsafe { objc2_app_kit::NSForegroundColorAttributeName };
    let keys = [k_font, k_color];
    let vals: [&AnyObject; 2] = [font.as_ref(), fg.as_ref()];
    let attrs: Retained<NSDictionary<NSString, AnyObject>> =
        NSDictionary::from_slices(&keys, &vals);

    let line1 = format!("{} ({px_x},{px_y})", format.label());
    let line2 = rgb.format(format);
    let s1 = NSString::from_str(&line1);
    let s2 = NSString::from_str(&line2);
    unsafe {
        s1.drawInRect_withAttributes(
            CGRect::new(
                CGPoint::new(rect.x + 25.0, rect.y + grid_h + 4.0),
                CGSize::new(loupe_w - 30.0, 16.0),
            ),
            Some(&attrs),
        );
        s2.drawInRect_withAttributes(
            CGRect::new(
                CGPoint::new(rect.x + 8.0, rect.y + grid_h + 21.0),
                CGSize::new(loupe_w - 14.0, 18.0),
            ),
            Some(&attrs),
        );
    }

    // Subtle crisp outer border
    NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.22).setStroke();
    outer_path.setLineWidth(1.0);
    outer_path.stroke();
}

#[cfg(test)]
mod tests;
