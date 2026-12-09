use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::time::Instant;

use block2::RcBlock;
use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{
    define_class, msg_send, sel, AnyThread, DeclaredClass, MainThreadMarker, MainThreadOnly,
    Message,
};
use objc2_app_kit::{
    NSColor, NSControl, NSControlTextEditingDelegate, NSEvent, NSEventModifierFlags, NSEventPhase,
    NSFocusRingType, NSFont, NSFontAttributeName, NSFontWeightMedium,
    NSForegroundColorAttributeName, NSMenu, NSMenuItem, NSTextAlignment, NSTextField,
    NSTextFieldDelegate, NSTextView, NSTrackingArea, NSTrackingAreaOptions, NSView,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGImage;
use objc2_foundation::{
    NSArray, NSAttributedString, NSDictionary, NSNotification, NSNumber, NSObjectProtocol, NSRange,
    NSRunLoop, NSRunLoopCommonModes, NSString, NSTimer,
};
use objc2_quartz_core::{
    kCACornerCurveContinuous, kCAMediaTimingFunctionEaseOut, CAGradientLayer, CALayer,
    CAMediaTimingFunction, CATransaction, CATransform3D,
};

use crate::core::i18n::{self, AppLanguage, Lang};
use crate::core::model::{AppEntry, AppSettings, GridItem, HotCorner, LayoutData};
use crate::core::theme::FALLBACK_SCRIM_RGBA;
use crate::platform::icons::{self, IconCache};
use crate::ui::glass::{self, GlassStyle, PassThroughView, PassThroughVisualEffectView};
use crate::ui::tile_layer::{self, LabelWeight, SearchGlyph, TileNode};

#[derive(Debug, Clone)]
pub enum LaunchpadAction {
    Dismiss,
    LaunchApp(String),
    RefreshApps,
    OpenSettings,
    CloseSettings,
    LayoutChanged,
    SettingsQuickChanged(AppSettings),
    UninstallApp(String),
    OptimizeLayout,
    UndoOptimizeLayout,
    ImportLegacyLayout,
    ResetLayout,
    CheckForUpdates,
    ToggleAutoCheckUpdates,
    ShowAbout,
    QuitApp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum HitTarget {
    SearchBox,
    SearchClear,
    SearchSettings,
    PageDot(usize),
    GridCell { page: usize, index: usize },
    GridFolderLabel { page: usize, index: usize },
    UninstallBadge { path: String },
    SearchResult(usize),
    FolderTitle,
    FolderPanelBackground,
    FolderApp(usize),
    EmptyBackground,
}

#[derive(Debug, Clone)]
enum DragOrigin {
    MainGrid { page: usize, index: usize },
    Folder { folder_id: String, index: usize },
}

#[derive(Debug, Clone)]
enum DragSource {
    /// Actively dragging on the main Launchpad grid (either started on the main grid,
    /// or pulled out of an open folder after auto-closing that folder!).
    MainGrid {
        origin: DragOrigin,
        item: GridItem,
    },
    /// Dragging an app into a spring-opened folder (from either the main grid OR another folder!).
    MainIntoOpenFolder {
        origin: DragOrigin,
        app_path: String,
        folder_id: String,
    },
    /// Dragging an app inside the currently open folder before pulling outside its bounds.
    FolderApp {
        folder_id: String,
        index: usize,
        app_path: String,
    },
}

impl DragSource {
    /// If the currently dragged app originally belongs to `open_folder_id`, returns its index
    /// inside that folder so its tile stays hidden and internal reflow reuses its own slot
    /// (covers BOTH direct `FolderApp` drags AND pulling out -> dragging back into the same folder!).
    fn same_open_folder_index(&self, open_folder_id: Option<&str>) -> Option<usize> {
        let open_id = open_folder_id?;
        match self {
            DragSource::FolderApp { folder_id, index, .. } if folder_id == open_id => Some(*index),
            DragSource::MainIntoOpenFolder {
                origin: DragOrigin::Folder { folder_id: src_fid, index },
                folder_id: dst_fid,
                ..
            } if src_fid == open_id && dst_fid == open_id => Some(*index),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
enum DropIntent {
    ReorderMain { page: usize, insert_index: usize },
    MergeIntoFolder { page: usize, target_index: usize },
    ReorderFolder { insert_index: usize },
    PullOutOfFolder,
}

#[derive(Debug, Clone)]
struct DragState {
    source: DragSource,
    start_point: CGPoint,
    current_point: CGPoint,
    active: bool,
    intent: Option<DropIntent>,
    edge_hover_dir: i32,
    edge_hover_since: Option<Instant>,
    spring_folder_hover: Option<(String, Instant)>,
    outside_folder_since: Option<Instant>,
    /// True once the dragged cursor has actually entered the opened folder's `panel_rect`.
    /// Prevents small/1-row spring-opened folders (which center below upper-row tiles) from
    /// immediately triggering `PullOutOfFolder` or slamming shut while the user glides into them.
    entered_open_folder: bool,
    spring_opened_at: Option<Instant>,
}

#[derive(Debug, Clone)]
enum ContextSubject {
    App {
        path: String,
        in_folder: Option<String>,
    },
    Folder {
        folder_id: String,
    },
    Background,
}

#[derive(Clone, Copy)]
struct GridMetrics {
    grid_rect: CGRect,
    cell_w: f64,
    cell_h: f64,
    icon_size: f64,
    cols: usize,
    rows: usize,
}

#[derive(Clone, Copy)]
struct FolderOverlayMetrics {
    panel_rect: CGRect,
    title_rect: CGRect,
    grid_rect: CGRect,
    cols: usize,
    visible_rows: usize,
    total_rows: usize,
    cell_w: f64,
    cell_h: f64,
    icon_size: f64,
    max_scroll_y: f64,
}

#[derive(Clone)]
enum FolderRenameTarget {
    OpenHeader {
        folder_id: String,
    },
    MainGridLabel {
        folder_id: String,
        page: usize,
        index: usize,
        center_x: f64,
        center_y: f64,
        max_w: f64,
        font_size: f64,
    },
}

struct SceneLayers {
    fallback_blur_view: Retained<PassThroughVisualEffectView>,
    backdrop_host_view: Retained<PassThroughView>,
    backdrop_layer: Retained<CALayer>,
    scrim_layer: Retained<CALayer>,
    pages_viewport_view: Retained<PassThroughView>,
    pages_strip_view: Retained<PassThroughView>,
    chrome_layers_view: Retained<PassThroughView>,
    search_results_layer: Retained<CALayer>,
    search_pill_host: Retained<PassThroughView>,
    search_pill_glass: Option<Retained<NSView>>,
    search_pill_layer: Retained<CALayer>,
    search_magnifier_layer: Retained<CALayer>,
    search_settings_layer: Retained<CALayer>,
    search_clear_layer: Retained<CALayer>,
    page_dots_layer: Retained<CALayer>,
    insertion_bar_layer: Retained<CALayer>,
    folder_dim_layer: Retained<CALayer>,
    folder_host_view: Retained<PassThroughView>,
    folder_title_layer: Option<Retained<CALayer>>,
    /// Permanently pooled `NSGlassEffectView` for the expanded folder modal (created ONCE,
    /// NEVER destroyed/recreated on open/close — eliminates the 30–60 ms switch hitch!).
    folder_panel_glass: Option<Retained<NSView>>,
    folder_content_view: Option<Retained<PassThroughView>>,
    folder_content_layer: Retained<CALayer>,
    folder_scroll_layer: Retained<CALayer>,
    folder_scroll_mask_layer: Retained<CAGradientLayer>,
    folder_panel_layer: Option<Retained<CALayer>>,
    folder_panel_rect_cached: CGRect,
    folder_drop_slot_layer: Retained<CALayer>,
    title_edit_pill_layer: Retained<CALayer>,
    drag_host_view: Retained<PassThroughView>,
    drag_floating_layer: Option<Retained<CALayer>>,
    drag_hint_layer: Option<Retained<CALayer>>,

    main_tiles: Vec<Vec<TileNode>>,
    search_tiles: Vec<TileNode>,
    folder_tiles: Vec<TileNode>,
    dot_layers: Vec<Retained<CALayer>>,
}

struct ViewState {
    apps: HashMap<String, AppEntry>,
    layout: LayoutData,
    settings: AppSettings,
    icon_cache: IconCache,
    wallpaper_cg: Option<Retained<CGImage>>,
    wallpaper_luminance: f64,
    backing_scale: f64,
    grid_dirty: bool,
    last_grid_bounds: CGSize,
    last_grid_scale: f64,

    // Smooth 120Hz critically-damped spring open/close presentation (0.0 hidden .. 1.0 visible)
    present_progress: f64,
    present_vel: f64,
    present_target: f64,
    present_done_cb: Option<Box<dyn FnOnce()>>,

    // Paging & critically-damped spring physics
    current_page: usize,
    scroll_offset: f64,
    scroll_vel: f64,
    scroll_accum_x: f64,
    swiping: bool,
    last_discrete_scroll: Option<Instant>,
    last_anim_tick: Option<Instant>,

    // Search
    search_query: String,
    search_results: Vec<String>,
    search_focused: bool,

    // Folder overlay, adaptive vertical scroll & Hero morph spring state
    open_folder_id: Option<String>,
    folder_scroll_y: f64,
    folder_scroll_vel_y: f64,
    folder_scrolling: bool,
    folder_anim: f64,
    folder_vel: f64,
    folder_target_anim: f64,
    folder_origin_rect: Option<CGRect>,
    editing_folder_title: bool,
    rename_target: Option<FolderRenameTarget>,
    rename_pill_rect: CGRect,
    /// Timestamp recorded when `folder_title_field` finishes editing (AppKit fires
    /// `controlTextDidEndEditing:` BEFORE `mouseDown:` on an outside click; swallowing the
    /// companion `mouseDown:` within 200ms guarantees clicking blank space only commits the
    /// rename and NEVER dismisses the open folder or Pano!).
    just_ended_rename_at: Option<Instant>,
    /// True while the borderless floating Settings card is logically open above Pano: any single
    /// click or right-click outside immediately dismisses Settings cleanly in 1 click.
    settings_open: bool,
    settings_anim: f64,
    settings_vel: f64,
    settings_target_anim: f64,

    // iOS-style jiggle edit mode (pure GPU CAKeyframeAnimation + uninstall × badges)
    jiggle_mode: bool,
    long_press_since: Option<Instant>,
    can_undo_optimize: bool,

    // Interaction state
    pressed: Option<HitTarget>,
    pressed_pt: CGPoint,
    selected_index: Option<usize>,
    prev_merge_target: Option<(usize, usize)>,
    prev_reflow_slot: Option<(usize, usize)>,
    prev_folder_reflow: Option<usize>,
    drag: Option<DragState>,
    context_subject: Option<ContextSubject>,

    on_action: Option<Box<dyn Fn(LaunchpadAction)>>,
}

type BackdropSyncHook = Box<dyn Fn(f32, f32)>;
type SettingsSyncHook = Box<dyn Fn(f64, bool)>;

pub struct LaunchpadViewIvars {
    state: RefCell<ViewState>,
    layers: RefCell<Option<SceneLayers>>,
    search_field: RefCell<Option<Retained<NSTextField>>>,
    folder_title_field: RefCell<Option<Retained<NSTextField>>>,
    anim_timer: RefCell<Option<Retained<NSTimer>>>,
    on_backdrop_sync: RefCell<Option<BackdropSyncHook>>,
    on_settings_sync: RefCell<Option<SettingsSyncHook>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = LaunchpadViewIvars]
    pub struct PanoLaunchpadView;

    unsafe impl NSObjectProtocol for PanoLaunchpadView {}

    unsafe impl NSControlTextEditingDelegate for PanoLaunchpadView {
        #[unsafe(method(controlTextDidChange:))]
        fn control_text_did_change(&self, notification: &NSNotification) {
            let Some(obj) = notification.object() else {
                return;
            };
            let is_search = self
                .ivars()
                .search_field
                .borrow()
                .as_ref()
                .is_some_and(|sf| {
                    std::ptr::eq(
                        &**sf as *const _ as *const AnyObject,
                        &*obj as *const AnyObject,
                    )
                });
            if is_search {
                let text = self
                    .ivars()
                    .search_field
                    .borrow()
                    .as_ref()
                    .map(|sf| sf.stringValue().to_string())
                    .unwrap_or_default();
                self.update_search_query(text);
                return;
            }
            let is_folder = self
                .ivars()
                .folder_title_field
                .borrow()
                .as_ref()
                .is_some_and(|tf| {
                    std::ptr::eq(
                        &**tf as *const _ as *const AnyObject,
                        &*obj as *const AnyObject,
                    )
                });
            if is_folder {
                self.sync_title_edit_pill_geometry();
            }
        }

        #[unsafe(method(controlTextDidBeginEditing:))]
        fn control_text_did_begin_editing(&self, notification: &NSNotification) {
            let Some(obj) = notification.object() else {
                return;
            };
            let is_search = self
                .ivars()
                .search_field
                .borrow()
                .as_ref()
                .is_some_and(|sf| {
                    std::ptr::eq(
                        &**sf as *const _ as *const AnyObject,
                        &*obj as *const AnyObject,
                    )
                });
            if is_search {
                self.ivars().state.borrow_mut().search_focused = true;
                self.sync_search_pill_visuals();
            }
        }

        #[unsafe(method(controlTextDidEndEditing:))]
        fn control_text_did_end_editing(&self, notification: &NSNotification) {
            let Some(obj) = notification.object() else {
                return;
            };
            let is_search = self
                .ivars()
                .search_field
                .borrow()
                .as_ref()
                .is_some_and(|sf| {
                    std::ptr::eq(
                        &**sf as *const _ as *const AnyObject,
                        &*obj as *const AnyObject,
                    )
                });
            let is_folder = self
                .ivars()
                .folder_title_field
                .borrow()
                .as_ref()
                .is_some_and(|tf| {
                    std::ptr::eq(
                        &**tf as *const _ as *const AnyObject,
                        &*obj as *const AnyObject,
                    )
                });
            if is_search {
                self.ivars().state.borrow_mut().search_focused = false;
                self.sync_search_pill_visuals();
            } else if is_folder {
                self.commit_folder_title_edit();
            }
        }

        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn control_text_view_do_command(
            &self,
            control: &NSControl,
            _text_view: &NSTextView,
            command: Sel,
        ) -> bool {
            self.handle_text_command(control, command)
        }
    }

    unsafe impl NSTextFieldDelegate for PanoLaunchpadView {}

    impl PanoLaunchpadView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        /// Prevent AppKit from allocating an unused 5K `IOSurface` backing bitmap on the root view.
        #[unsafe(method(wantsUpdateLayer))]
        fn wants_update_layer(&self) -> bool {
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

        #[unsafe(method(resizeSubviewsWithOldSize:))]
        fn resize_subviews_with_old_size(&self, _old_size: CGSize) {
            let b = self.bounds().size;
            let needs_relayout = {
                let st = self.ivars().state.borrow();
                st.grid_dirty
                    || (b.width - st.last_grid_bounds.width).abs() > 0.5
                    || (b.height - st.last_grid_bounds.height).abs() > 0.5
            };
            if needs_relayout {
                self.relayout_all_layers();
            }
        }

        #[unsafe(method(updateTrackingAreas))]
        fn update_tracking_areas(&self) {
            let existing = self.trackingAreas();
            for area in existing.iter() {
                self.removeTrackingArea(&area);
            }
            let opts = NSTrackingAreaOptions::MouseMoved
                | NSTrackingAreaOptions::MouseEnteredAndExited
                | NSTrackingAreaOptions::ActiveInKeyWindow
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
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            // Ultra-lightweight hover feedback only on the search pill right button — zero redraws!
            let pt = self.convertPoint_fromView(event.locationInWindow(), None);
            let pill = self.search_pill_rect();
            let over_btn = rect_contains(self.search_right_btn_rect(pill), pt);
            if let Some(ref layers) = *self.ivars().layers.borrow() {
                CATransaction::begin();
                CATransaction::setDisableActions(true);
                layers
                    .search_settings_layer
                    .setOpacity(if over_btn { 1.0 } else { 0.78 });
                layers
                    .search_clear_layer
                    .setOpacity(if over_btn { 1.0 } else { 0.80 });
                CATransaction::commit();
            }
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            // Ignore clicks while Launchpad is already fading out to close (prevents redundant churn).
            if self.ivars().state.borrow().present_target < 0.5 {
                return;
            }
            // If the borderless Settings glass card is open, ANY click outside it closes Settings
            // cleanly on click #1 without ever leaking through to launch an app or needing 2 clicks!
            if self.ivars().state.borrow().settings_open {
                self.emit(LaunchpadAction::CloseSettings);
                return;
            }
            let pt = self.convertPoint_fromView(event.locationInWindow(), None);

            if self.ivars().state.borrow().editing_folder_title {
                let pill_rect = self.ivars().state.borrow().rename_pill_rect;
                if !rect_contains(pill_rect, pt) {
                    self.commit_folder_title_edit();
                    self.ivars().state.borrow_mut().just_ended_rename_at = None;
                    return;
                }
            }
            // AppKit resigns firstResponder (`controlTextDidEndEditing:`) right before `mouseDown:`
            // arrives for the same outside click — swallow that companion click so ending a folder
            // rename NEVER accidentally closes the open folder or dismisses Pano!
            {
                let mut st = self.ivars().state.borrow_mut();
                if st
                    .just_ended_rename_at
                    .take()
                    .is_some_and(|t| t.elapsed().as_millis() < 200)
                {
                    return;
                }
            }

            let hit = self.hit_test(pt);
            match hit {
                HitTarget::SearchBox => {
                    self.focus_search();
                    return;
                }
                HitTarget::SearchClear => {
                    self.clear_search();
                    self.focus_search();
                    return;
                }
                HitTarget::SearchSettings => {
                    self.emit(LaunchpadAction::OpenSettings);
                    return;
                }
                HitTarget::FolderTitle => {
                    // Single click on expanded folder title enters inline rename (matching main grid!).
                    self.begin_open_folder_title_edit();
                    return;
                }
                HitTarget::GridFolderLabel { page, index } => {
                    self.begin_grid_folder_label_edit(page, index);
                    return;
                }
                HitTarget::UninstallBadge { path } => {
                    self.confirm_uninstall_app(path);
                    return;
                }
                HitTarget::EmptyBackground
                | HitTarget::FolderPanelBackground
                | HitTarget::PageDot(_) => {
                    if self.ivars().state.borrow().search_focused {
                        self.focus_grid();
                    }
                    self.handle_click(hit);
                    return;
                }
                _ => {}
            }

            if self.ivars().state.borrow().search_focused {
                self.focus_grid();
            }

            let drag_source = {
                let st = self.ivars().state.borrow();
                if st.search_query.trim().is_empty() {
                    match &hit {
                        HitTarget::GridCell { page, index } => st
                            .layout
                            .pages
                            .get(*page)
                            .and_then(|p| p.get(*index))
                            .cloned()
                            .map(|item| DragSource::MainGrid {
                                origin: DragOrigin::MainGrid {
                                    page: *page,
                                    index: *index,
                                },
                                item,
                            }),
                        HitTarget::FolderApp(index) => st.open_folder_id.as_ref().and_then(|fid| {
                            st.layout.find_folder(fid).and_then(|f| {
                                f.apps
                                    .get(*index)
                                    .cloned()
                                    .map(|app_path| DragSource::FolderApp {
                                        folder_id: fid.clone(),
                                        index: *index,
                                        app_path,
                                    })
                            })
                        }),
                        _ => None,
                    }
                } else {
                    None
                }
            };

            self.set_tile_pressed(&hit, true);

            let track_long_press =
                matches!(hit, HitTarget::GridCell { .. } | HitTarget::FolderApp(_));
            {
                let mut st = self.ivars().state.borrow_mut();
                st.pressed = Some(hit);
                st.pressed_pt = pt;
                st.long_press_since = if track_long_press && !st.jiggle_mode {
                    Some(Instant::now())
                } else {
                    None
                };
                st.drag = drag_source.map(|source| {
                    let entered_open_folder = matches!(source, DragSource::FolderApp { .. });
                    DragState {
                        source,
                        start_point: pt,
                        current_point: pt,
                        active: false,
                        intent: None,
                        edge_hover_dir: 0,
                        edge_hover_since: None,
                        spring_folder_hover: None,
                        outside_folder_since: None,
                        entered_open_folder,
                        spring_opened_at: None,
                    }
                });
            }
            if track_long_press && !self.ivars().state.borrow().jiggle_mode {
                self.ensure_anim_timer();
            }
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            let pt = self.convertPoint_fromView(event.locationInWindow(), None);
            let bounds = self.bounds();
            let fm_opt = self.folder_overlay_metrics();
            let mut just_activated: Option<DragSource> = None;
            let mut active_intent: Option<DropIntent> = None;
            let mut needs_anim_timer = false;

            {
                let mut st = self.ivars().state.borrow_mut();
                let Some(mut drag) = st.drag.take() else {
                    return;
                };
                drag.current_point = pt;
                if !drag.active {
                    let dist = (pt.x - drag.start_point.x).hypot(pt.y - drag.start_point.y);
                    let drag_threshold = if st.jiggle_mode { 8.0 } else { 11.0 };
                    if dist >= 10.0 {
                        st.long_press_since = None;
                    }
                    if dist >= drag_threshold {
                        drag.active = true;
                        just_activated = Some(drag.source.clone());
                        st.pressed = None;
                    }
                }

                if drag.active {
                    // Update `entered_open_folder` BEFORE computing drop intent so gliding into a
                    // newly spring-opened folder immediately activates inner slot selection!
                    if let (
                        DragSource::MainIntoOpenFolder { .. } | DragSource::FolderApp { .. },
                        Some(fm),
                    ) = (&drag.source, fm_opt)
                        && rect_contains(fm.panel_rect, pt) {
                            drag.entered_open_folder = true;
                        }

                    let intent = self.compute_drop_intent(&st, &drag, pt);
                    drag.intent = intent.clone();
                    active_intent = intent.clone();

                    match &drag.source {
                        DragSource::MainGrid { .. } if st.folder_target_anim < 0.5 => {
                            // 1. Edge-flip across main pages
                            let edge_margin = 64.0;
                            let dir = if pt.x < edge_margin && st.current_page > 0 {
                                -1
                            } else if pt.x > bounds.size.width - edge_margin {
                                1
                            } else {
                                0
                            };
                            if dir != drag.edge_hover_dir {
                                drag.edge_hover_dir = dir;
                                drag.edge_hover_since =
                                    if dir != 0 { Some(Instant::now()) } else { None };
                            }
                            if dir != 0 {
                                needs_anim_timer = true;
                            }

                            // 2. iOS Spring-Loaded Folder: hovering a dragged App over an existing
                            //    Folder tile for ~480ms automatically blooms the folder open!
                            let hovered_folder_id = match &intent {
                                Some(DropIntent::MergeIntoFolder { page, target_index }) => st
                                    .layout
                                    .pages
                                    .get(*page)
                                    .and_then(|p| p.get(*target_index))
                                    .and_then(|it| match it {
                                        GridItem::Folder(f) => Some(f.id.clone()),
                                        GridItem::App { .. } => None,
                                    }),
                                _ => None,
                            };
                            match hovered_folder_id {
                                Some(fid) => {
                                    let same = drag
                                        .spring_folder_hover
                                        .as_ref()
                                        .is_some_and(|(prev_id, _)| prev_id == &fid);
                                    if !same {
                                        drag.spring_folder_hover = Some((fid, Instant::now()));
                                    }
                                    needs_anim_timer = true;
                                }
                                None => {
                                    drag.spring_folder_hover = None;
                                }
                            }
                            drag.outside_folder_since = None;
                        }
                        DragSource::MainIntoOpenFolder { .. }
                        | DragSource::FolderApp { .. } => {
                            drag.spring_folder_hover = None;
                            if let Some(fm) = fm_opt {
                                // Smooth top/bottom auto-scroll when dragging inside an overflowing folder
                                let expanded_bounds = inset_rect(fm.panel_rect, -18.0, -18.0);
                                if rect_contains(fm.panel_rect, pt) {
                                    drag.outside_folder_since = None;
                                    let edge_h = 54.0;
                                    let dir = if fm.max_scroll_y > 0.5
                                        && pt.y < fm.panel_rect.origin.y + edge_h
                                        && st.folder_scroll_y > 0.5
                                    {
                                        -1
                                    } else if fm.max_scroll_y > 0.5
                                        && pt.y > fm.panel_rect.origin.y + fm.panel_rect.size.height - edge_h
                                        && st.folder_scroll_y < fm.max_scroll_y - 0.5
                                    {
                                        1
                                    } else {
                                        0
                                    };
                                    drag.edge_hover_dir = dir;
                                    drag.edge_hover_since =
                                        if dir != 0 { Some(Instant::now()) } else { None };
                                    if dir != 0 {
                                        needs_anim_timer = true;
                                    }
                                } else {
                                    drag.edge_hover_dir = 0;
                                    drag.edge_hover_since = None;
                                    let approaching_spring_folder = matches!(
                                        drag.source,
                                        DragSource::MainIntoOpenFolder { .. }
                                    ) && !drag.entered_open_folder;
                                    if approaching_spring_folder {
                                        // Generous approach corridor covering the opened panel, its title,
                                        // and the original folder bubble where the user hovered!
                                        let mut corridor = union_rect(fm.panel_rect, fm.title_rect);
                                        if let Some(orig_r) = st.folder_origin_rect {
                                            corridor = union_rect(corridor, orig_r);
                                        }
                                        corridor = inset_rect(corridor, -84.0, -84.0);
                                        let in_grace = drag
                                            .spring_opened_at
                                            .is_some_and(|t| t.elapsed().as_millis() < 1200);
                                        if in_grace || rect_contains(corridor, pt) {
                                            drag.outside_folder_since = None;
                                        } else {
                                            if drag.outside_folder_since.is_none() {
                                                drag.outside_folder_since = Some(Instant::now());
                                            }
                                            needs_anim_timer = true;
                                        }
                                    } else if !rect_contains(expanded_bounds, pt) {
                                        if drag.outside_folder_since.is_none() {
                                            drag.outside_folder_since = Some(Instant::now());
                                        }
                                        needs_anim_timer = true;
                                    } else {
                                        drag.outside_folder_since = None;
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
                st.drag = Some(drag);
            }

            if let Some(src) = just_activated {
                self.start_drag_visual(&src, pt);
            }
            if active_intent.is_some()
                || self
                    .ivars()
                    .state
                    .borrow()
                    .drag
                    .as_ref()
                    .is_some_and(|d| d.active)
            {
                self.update_drag_visual(pt, active_intent.as_ref());
            }
            if needs_anim_timer {
                self.ensure_anim_timer();
            }
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            let pt = self.convertPoint_fromView(event.locationInWindow(), None);
            let (drag, pressed, pressed_pt) = {
                let mut st = self.ivars().state.borrow_mut();
                st.long_press_since = None;
                (st.drag.take(), st.pressed.take(), st.pressed_pt)
            };

            if let Some(ref p) = pressed {
                self.set_tile_pressed(p, false);
            }

            if let Some(d) = drag
                && d.active {
                    let (prev_page, prev_main) = self.capture_main_tile_positions();
                    let prev_folder = self.capture_folder_tile_positions();
                    let floating_ghost = self.clear_drag_visual_taking_ghost(&d.source);
                    self.finish_drag(d, pt, floating_ghost, prev_page, prev_main, prev_folder);
                    return;
                }

            let Some(orig_pressed) = pressed else {
                return;
            };
            let hit = self.hit_test(pt);
            let drift = (pt.x - pressed_pt.x).hypot(pt.y - pressed_pt.y);
            if hit == orig_pressed || drift <= 14.0 {
                self.handle_click(orig_pressed);
            }
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            {
                let st = self.ivars().state.borrow();
                if st.settings_open || !st.search_query.trim().is_empty() {
                    return;
                }
                if st.editing_folder_title {
                    drop(st);
                    self.commit_folder_title_edit();
                    return;
                }
            }

            let has_folder = {
                let st = self.ivars().state.borrow();
                st.open_folder_id.is_some() && st.folder_target_anim > 0.5
            };
            let phase = event.phase();
            let momentum = event.momentumPhase();
            let dx = event.scrollingDeltaX();
            let dy = event.scrollingDeltaY();

            if has_folder {
                // Smooth 120Hz GPU vertical inertial scroll inside overflowing folder cards!
                let max_scroll_y = self
                    .folder_overlay_metrics()
                    .map(|m| m.max_scroll_y)
                    .unwrap_or(0.0);
                if max_scroll_y <= 0.5 {
                    return;
                }
                let mut need_timer = false;
                if !phase.is_empty() || !momentum.is_empty() {
                    let mut st = self.ivars().state.borrow_mut();
                    if phase.contains(NSEventPhase::Began) {
                        st.folder_scrolling = true;
                        st.folder_scroll_vel_y = 0.0;
                    }
                    if phase.contains(NSEventPhase::Changed) || !momentum.is_empty() {
                        let delta = -dy * 1.15;
                        let mut next_y = st.folder_scroll_y + delta;
                        if next_y < 0.0 {
                            next_y = (st.folder_scroll_y + delta * 0.28).max(-44.0);
                        } else if next_y > max_scroll_y {
                            next_y = (st.folder_scroll_y + delta * 0.28).min(max_scroll_y + 44.0);
                        }
                        st.folder_scroll_y = next_y;
                        if !momentum.is_empty() && (next_y < 0.0 || next_y > max_scroll_y) {
                            st.folder_scrolling = false;
                            need_timer = true;
                        }
                    }
                    if phase.contains(NSEventPhase::Ended)
                        || phase.contains(NSEventPhase::Cancelled)
                        || momentum.contains(NSEventPhase::Ended)
                        || momentum.contains(NSEventPhase::Cancelled)
                    {
                        st.folder_scrolling = false;
                        if st.folder_scroll_y < 0.0 || st.folder_scroll_y > max_scroll_y {
                            need_timer = true;
                        }
                    }
                } else if dy.abs() >= 0.5 {
                    // Discrete mouse wheel: smooth inertial velocity glide at 120Hz (never jarring!)
                    let mut st = self.ivars().state.borrow_mut();
                    st.folder_scrolling = false;
                    let impulse = if event.hasPreciseScrollingDeltas() {
                        -dy * 10.0
                    } else {
                        -dy * 42.0
                    };
                    st.folder_scroll_vel_y = (st.folder_scroll_vel_y + impulse).clamp(-1800.0, 1800.0);
                    need_timer = true;
                }
                self.apply_folder_scroll_transform();
                if need_timer {
                    self.ensure_anim_timer();
                }
                return;
            }

            let width = self.bounds().size.width.max(400.0);

            // Continuous 120Hz trackpad horizontal gesture: 1:1 GPU layer tracking!
            if !phase.is_empty() {
                let mut start_spring = false;
                {
                    let mut st = self.ivars().state.borrow_mut();
                    let page_count = st.layout.pages.len().max(1);
                    let max_page = (page_count - 1) as f64;

                    if phase.contains(NSEventPhase::Began) {
                        st.swiping = true;
                        st.scroll_accum_x = 0.0;
                        st.scroll_vel = 0.0;
                    }

                    if phase.contains(NSEventPhase::Changed) {
                        st.swiping = true;
                        // Smooth 1:1 trackpad translation in page units
                        let step = -dx / (width * 0.68);
                        let mut next_offset = st.scroll_offset + step;
                        if next_offset < 0.0 {
                            next_offset = (st.scroll_offset + step * 0.28).max(-0.20);
                        } else if next_offset > max_page {
                            next_offset = (st.scroll_offset + step * 0.28).min(max_page + 0.20);
                        }
                        st.scroll_vel = step * 55.0;
                        st.scroll_offset = next_offset;
                        st.scroll_accum_x += dx;
                    }

                    if phase.contains(NSEventPhase::Ended)
                        || phase.contains(NSEventPhase::Cancelled)
                    {
                        st.swiping = false;
                        let base = st.current_page as f64;
                        let delta_pages = st.scroll_offset - base;
                        let vel = st.scroll_vel;
                        let target = if delta_pages > 0.14
                            || (delta_pages > 0.02 && (vel > 1.4 || st.scroll_accum_x < -38.0))
                        {
                            (st.current_page + 1).min(page_count - 1)
                        } else if delta_pages < -0.14
                            || (delta_pages < -0.02 && (vel < -1.4 || st.scroll_accum_x > 38.0))
                        {
                            st.current_page.saturating_sub(1)
                        } else {
                            st.current_page
                        };
                        st.current_page = target;
                        st.scroll_accum_x = 0.0;
                        start_spring = true;
                    }
                }
                self.apply_page_strip_transform();
                self.sync_page_dots();
                if start_spring {
                    self.ensure_anim_timer();
                }
                return;
            }

            if !momentum.is_empty() {
                return;
            }

            // Discrete mouse wheel with smooth spring paging
            let primary = if dx.abs() > dy.abs() { dx } else { dy };
            if primary.abs() < 1.5 {
                return;
            }
            let now = Instant::now();
            let allowed = {
                let mut st = self.ivars().state.borrow_mut();
                let ok = st
                    .last_discrete_scroll
                    .is_none_or(|t| now.duration_since(t).as_millis() > 240);
                if ok {
                    st.last_discrete_scroll = Some(now);
                }
                ok
            };
            if allowed {
                self.step_page(if primary < 0.0 { 1 } else { -1 });
            }
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            let key_code = event.keyCode();
            let mods = event.modifierFlags();

            if mods.contains(NSEventModifierFlags::Command)
                && let Some(chars) = event.charactersIgnoringModifiers() {
                    let c = chars.to_string().to_lowercase();
                    if c == "f" {
                        self.focus_search();
                        return;
                    }
                    if c == "," {
                        self.emit(LaunchpadAction::OpenSettings);
                        return;
                    }
                    if c == "r" {
                        self.emit(LaunchpadAction::RefreshApps);
                        return;
                    }
                }

            match key_code {
                53 => {
                    let (folder_open, jiggle, searching) = {
                        let st = self.ivars().state.borrow();
                        (
                            st.open_folder_id.is_some() && st.folder_target_anim > 0.5,
                            st.jiggle_mode,
                            !st.search_query.is_empty(),
                        )
                    };
                    if folder_open {
                        self.close_folder();
                    } else if jiggle {
                        self.set_jiggle_mode(false);
                    } else if searching {
                        self.clear_search();
                    } else {
                        self.emit(LaunchpadAction::Dismiss);
                    }
                }
                36 | 76 => self.activate_selected_item(),
                123 => {
                    if mods.contains(NSEventModifierFlags::Command) {
                        self.step_page(-1);
                    } else {
                        self.move_grid_selection(-1, 0);
                    }
                }
                124 => {
                    if mods.contains(NSEventModifierFlags::Command) {
                        self.step_page(1);
                    } else {
                        self.move_grid_selection(1, 0);
                    }
                }
                125 => self.move_grid_selection(0, 1),
                126 => self.move_grid_selection(0, -1),
                116 => self.step_page(-1),
                121 => self.step_page(1),
                51 => {
                    if !self.ivars().state.borrow().search_query.is_empty() {
                        self.focus_search();
                    }
                }
                _ => {
                    if !mods.contains(NSEventModifierFlags::Command)
                        && !mods.contains(NSEventModifierFlags::Control)
                        && let Some(chars) = event.characters() {
                            let s = chars.to_string();
                            if !s.is_empty() && s.chars().all(|c| !c.is_control()) {
                                self.focus_search_with_initial(&s);
                            }
                        }
                }
            }
        }

        #[unsafe(method_id(menuForEvent:))]
        fn menu_for_event(&self, event: &NSEvent) -> Option<Retained<NSMenu>> {
            self.build_context_menu(event)
        }

        // ---- Context Menu Handlers ----

        #[unsafe(method(ctxNoop:))]
        fn ctx_noop(&self, _sender: Option<&AnyObject>) {}

        #[unsafe(method(ctxOpenApp:))]
        fn ctx_open_app(&self, _sender: Option<&AnyObject>) {
            let path = match self.ivars().state.borrow().context_subject.clone() {
                Some(ContextSubject::App { path, .. }) => Some(path),
                _ => None,
            };
            if let Some(p) = path {
                self.launch_and_dismiss(p);
            }
        }

        #[unsafe(method(ctxRevealApp:))]
        fn ctx_reveal_app(&self, _sender: Option<&AnyObject>) {
            let path = match self.ivars().state.borrow().context_subject.clone() {
                Some(ContextSubject::App { path, .. }) => Some(path),
                _ => None,
            };
            if let Some(p) = path {
                self.emit(LaunchpadAction::Dismiss);
                icons::reveal_in_finder(&p);
            }
        }

        #[unsafe(method(ctxRemoveFromFolder:))]
        fn ctx_remove_from_folder(&self, _sender: Option<&AnyObject>) {
            let target = match self.ivars().state.borrow().context_subject.clone() {
                Some(ContextSubject::App {
                    path,
                    in_folder: Some(fid),
                }) => Some((fid, path)),
                _ => None,
            };
            if let Some((fid, path)) = target {
                self.spawn_vanish_ghost_for_app(&path);
                let (prev_page, prev_main) = self.capture_main_tile_positions();
                let prev_folder = self.capture_folder_tile_positions();
                let mut changed = false;
                let mut folder_unwrapped = false;
                {
                    let mut st = self.ivars().state.borrow_mut();
                    let per_page = st.settings.per_page();
                    if st.layout.remove_app_from_folder(&fid, &path, per_page) {
                        changed = true;
                        if st.layout.find_folder(&fid).is_none() {
                            folder_unwrapped = true;
                            st.open_folder_id = None;
                            st.folder_anim = 0.0;
                            st.folder_vel = 0.0;
                            st.folder_target_anim = 0.0;
                        }
                    }
                }
                if changed {
                    self.rebuild_all_grid_layers();
                    self.apply_main_flip_animations(prev_page, &prev_main, None, None, true);
                    self.rebuild_folder_overlay_layers();
                    if !folder_unwrapped {
                        self.apply_folder_flip_animations(&prev_folder, None, false);
                    } else {
                        self.sync_folder_overlay_anim();
                    }
                    self.emit(LaunchpadAction::LayoutChanged);
                }
            }
        }

        #[unsafe(method(ctxHideApp:))]
        fn ctx_hide_app(&self, _sender: Option<&AnyObject>) {
            let path = match self.ivars().state.borrow().context_subject.clone() {
                Some(ContextSubject::App { path, .. }) => Some(path),
                _ => None,
            };
            if let Some(p) = path {
                self.spawn_vanish_ghost_for_app(&p);
                let (prev_page, prev_main) = self.capture_main_tile_positions();
                let prev_folder = self.capture_folder_tile_positions();
                let mut folder_closed = false;
                {
                    let mut st = self.ivars().state.borrow_mut();
                    st.layout.hide_app(&p);
                    if let Some(fid) = st.open_folder_id.clone()
                        && st.layout.find_folder(&fid).is_none() {
                            folder_closed = true;
                            st.open_folder_id = None;
                            st.folder_anim = 0.0;
                            st.folder_vel = 0.0;
                            st.folder_target_anim = 0.0;
                        }
                    let max_p = st.layout.pages.len().saturating_sub(1);
                    st.current_page = st.current_page.min(max_p);
                    st.scroll_offset = st.current_page as f64;
                    if !st.search_query.trim().is_empty() {
                        st.search_results = st.layout.search_apps(&st.search_query, &st.apps);
                    }
                }
                self.rebuild_all_grid_layers();
                self.apply_main_flip_animations(prev_page, &prev_main, None, None, false);
                self.rebuild_search_results_layers();
                self.rebuild_folder_overlay_layers();
                if folder_closed {
                    self.sync_folder_overlay_anim();
                } else {
                    self.apply_folder_flip_animations(&prev_folder, None, false);
                }
                self.emit(LaunchpadAction::LayoutChanged);
            }
        }

        #[unsafe(method(ctxTrashApp:))]
        fn ctx_trash_app(&self, _sender: Option<&AnyObject>) {
            let path = {
                let st = self.ivars().state.borrow();
                match &st.context_subject {
                    Some(ContextSubject::App { path, .. }) => Some(path.clone()),
                    _ => None,
                }
            };
            if let Some(path) = path {
                self.confirm_uninstall_app(path);
            }
        }

        #[unsafe(method(ctxOpenFolder:))]
        fn ctx_open_folder(&self, _sender: Option<&AnyObject>) {
            if let Some(folder_id) = self.context_folder_id() {
                self.open_folder(folder_id);
            }
        }

        #[unsafe(method(ctxRenameFolder:))]
        fn ctx_rename_folder(&self, _sender: Option<&AnyObject>) {
            if let Some(folder_id) = self.context_folder_id() {
                let loc = Self::find_folder_grid_slot(&self.ivars().state.borrow(), &folder_id);
                if let Some((page, index)) = loc {
                    self.begin_grid_folder_label_edit(page, index);
                } else {
                    self.open_folder(folder_id);
                    self.begin_open_folder_title_edit();
                }
            }
        }

        #[unsafe(method(ctxDissolveFolder:))]
        fn ctx_dissolve_folder(&self, _sender: Option<&AnyObject>) {
            if let Some(folder_id) = self.context_folder_id() {
                let (prev_page, prev_main) = self.capture_main_tile_positions();
                let mut changed = false;
                {
                    let mut st = self.ivars().state.borrow_mut();
                    let per_page = st.settings.per_page();
                    if st.layout.dissolve_folder(&folder_id, per_page) {
                        changed = true;
                        if st.open_folder_id.as_deref() == Some(folder_id.as_str()) {
                            st.open_folder_id = None;
                            st.folder_anim = 0.0;
                            st.folder_vel = 0.0;
                            st.folder_target_anim = 0.0;
                        }
                    }
                }
                if changed {
                    self.rebuild_all_grid_layers();
                    self.apply_main_flip_animations(prev_page, &prev_main, None, None, true);
                    self.rebuild_folder_overlay_layers();
                    self.sync_folder_overlay_anim();
                    self.emit(LaunchpadAction::LayoutChanged);
                }
            }
        }

        #[unsafe(method(ctxRefreshApps:))]
        fn ctx_refresh_apps(&self, _sender: Option<&AnyObject>) {
            self.emit(LaunchpadAction::RefreshApps);
        }

        #[unsafe(method(ctxGridPreset:))]
        fn ctx_grid_preset(&self, sender: Option<&NSMenuItem>) {
            let Some(item) = sender else {
                return;
            };
            let (cols, rows) = match item.tag() {
                0 => (6, 4),
                1 => (7, 5),
                2 => (8, 5),
                3 => (8, 6),
                _ => (7, 5),
            };
            let mut next = self.ivars().state.borrow().settings.clone();
            next.cols = cols;
            next.rows = rows;
            self.emit(LaunchpadAction::SettingsQuickChanged(next));
        }

        #[unsafe(method(ctxHotCorner:))]
        fn ctx_hot_corner(&self, sender: Option<&NSMenuItem>) {
            let Some(item) = sender else {
                return;
            };
            let corner = match item.tag() {
                1 => HotCorner::TopLeft,
                2 => HotCorner::TopRight,
                3 => HotCorner::BottomLeft,
                4 => HotCorner::BottomRight,
                _ => HotCorner::None,
            };
            let mut next = self.ivars().state.borrow().settings.clone();
            next.hot_corner = corner;
            self.emit(LaunchpadAction::SettingsQuickChanged(next));
        }

        #[unsafe(method(ctxLanguage:))]
        fn ctx_language(&self, sender: Option<&NSMenuItem>) {
            let Some(item) = sender else {
                return;
            };
            let lang = match item.tag() {
                1 => AppLanguage::Zh,
                2 => AppLanguage::En,
                _ => AppLanguage::Auto,
            };
            let mut next = self.ivars().state.borrow().settings.clone();
            next.language = lang;
            self.emit(LaunchpadAction::SettingsQuickChanged(next));
        }

        #[unsafe(method(ctxOpenSettings:))]
        fn ctx_open_settings(&self, _sender: Option<&AnyObject>) {
            self.emit(LaunchpadAction::OpenSettings);
        }

        #[unsafe(method(ctxOptimizeLayout:))]
        fn ctx_optimize_layout(&self, _sender: Option<&AnyObject>) {
            self.emit(LaunchpadAction::OptimizeLayout);
        }

        #[unsafe(method(ctxUndoOptimize:))]
        fn ctx_undo_optimize(&self, _sender: Option<&AnyObject>) {
            self.emit(LaunchpadAction::UndoOptimizeLayout);
        }

        #[unsafe(method(ctxImportLegacy:))]
        fn ctx_import_legacy(&self, _sender: Option<&AnyObject>) {
            self.emit(LaunchpadAction::ImportLegacyLayout);
        }

        #[unsafe(method(ctxResetLayout:))]
        fn ctx_reset_layout(&self, _sender: Option<&AnyObject>) {
            self.emit(LaunchpadAction::ResetLayout);
        }

        #[unsafe(method(ctxCheckForUpdates:))]
        fn ctx_check_for_updates(&self, _sender: Option<&AnyObject>) {
            self.emit(LaunchpadAction::CheckForUpdates);
        }

        #[unsafe(method(ctxToggleAutoCheckUpdates:))]
        fn ctx_toggle_auto_check_updates(&self, _sender: Option<&AnyObject>) {
            self.emit(LaunchpadAction::ToggleAutoCheckUpdates);
        }

        #[unsafe(method(ctxAboutPano:))]
        fn ctx_about_pano(&self, _sender: Option<&AnyObject>) {
            self.emit(LaunchpadAction::ShowAbout);
        }

        #[unsafe(method(ctxQuit:))]
        fn ctx_quit(&self, _sender: Option<&AnyObject>) {
            self.emit(LaunchpadAction::QuitApp);
        }
    }
);

impl PanoLaunchpadView {
    pub fn new<F: Fn(LaunchpadAction) + 'static>(
        frame: CGRect,
        settings: AppSettings,
        on_action: F,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(LaunchpadViewIvars {
            state: RefCell::new(ViewState {
                apps: HashMap::new(),
                layout: LayoutData::default(),
                settings,
                icon_cache: IconCache::new(),
                wallpaper_cg: None,
                wallpaper_luminance: 0.35,
                backing_scale: 2.0,
                grid_dirty: true,
                last_grid_bounds: CGSize::new(0.0, 0.0),
                last_grid_scale: 0.0,
                present_progress: 0.0,
                present_vel: 0.0,
                present_target: 0.0,
                present_done_cb: None,
                current_page: 0,
                scroll_offset: 0.0,
                scroll_vel: 0.0,
                scroll_accum_x: 0.0,
                swiping: false,
                last_discrete_scroll: None,
                last_anim_tick: None,
                search_query: String::new(),
                search_results: Vec::new(),
                search_focused: false,
                open_folder_id: None,
                folder_scroll_y: 0.0,
                folder_scroll_vel_y: 0.0,
                folder_scrolling: false,
                folder_anim: 0.0,
                folder_vel: 0.0,
                folder_target_anim: 0.0,
                folder_origin_rect: None,
                editing_folder_title: false,
                rename_target: None,
                rename_pill_rect: CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(0.0, 0.0)),
                just_ended_rename_at: None,
                settings_open: false,
                settings_anim: 0.0,
                settings_vel: 0.0,
                settings_target_anim: 0.0,
                jiggle_mode: false,
                long_press_since: None,
                can_undo_optimize: false,
                pressed: None,
                pressed_pt: CGPoint::new(0.0, 0.0),
                selected_index: None,
                prev_merge_target: None,
                prev_reflow_slot: None,
                prev_folder_reflow: None,
                drag: None,
                context_subject: None,
                on_action: Some(Box::new(on_action)),
            }),
            layers: RefCell::new(None),
            search_field: RefCell::new(None),
            folder_title_field: RefCell::new(None),
            anim_timer: RefCell::new(None),
            on_backdrop_sync: RefCell::new(None),
            on_settings_sync: RefCell::new(None),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);
        view.setup_scene_layers(mtm);
        view.setup_embedded_fields(mtm);
        view.relayout_all_layers();
        view
    }

    fn setup_scene_layers(&self, mtm: MainThreadMarker) {
        if self.layer().is_none() {
            return;
        }
        let bounds = self.bounds();
        let scale = self.ivars().state.borrow().backing_scale;

        // Pure subview Z-stack (zero mixed addSublayer vs addSubview ambiguity on `self.layer()`):
        // 1. fallback_blur_view (NSVisualEffectView FullScreenUI, hidden & zero-cost when wallpaper decoded)
        // 2. backdrop_host_view (blurred desktop wallpaper backdrop_layer + adaptive scrim_layer)
        // 3. pages_viewport_view (icon grid + Liquid Glass folder bubbles)
        // 4. search_pill_host (top Liquid Glass search bar)
        // 5. chrome_layers_view (search_results_layer, page_dots_layer, insertion_bar, folder_dim)
        // 6. folder_host_view (expanded folder modal)
        // 7. drag_host_view (topmost drag preview & vanish ghosts)
        let fallback_blur_view = PassThroughVisualEffectView::new_fullscreen_backdrop(bounds, mtm);
        self.addSubview(&fallback_blur_view);

        let backdrop_host_view = PassThroughView::new(bounds, mtm);
        let backdrop_layer = CALayer::layer();
        backdrop_layer.setFrame(bounds);
        backdrop_layer.setMasksToBounds(true);

        let scrim_layer = CALayer::layer();
        scrim_layer.setFrame(bounds);

        if let Some(bl) = backdrop_host_view.layer() {
            bl.addSublayer(&backdrop_layer);
            bl.addSublayer(&scrim_layer);
        }
        self.addSubview(&backdrop_host_view);

        // GPU view hierarchy for pages (hosts both App CALayers AND native NSGlassEffectView folders!)
        let pages_viewport_view = PassThroughView::new(bounds, mtm);
        if let Some(l) = pages_viewport_view.layer() {
            l.setMasksToBounds(true);
        }
        let pages_strip_view = PassThroughView::new(bounds, mtm);
        pages_viewport_view.addSubview(&pages_strip_view);
        self.addSubview(&pages_viewport_view);

        let search_results_layer = CALayer::layer();
        search_results_layer.setFrame(bounds);
        search_results_layer.setHidden(true);

        // Top Liquid Glass capsule search bar (real NSGlassEffectView on macOS 26/27!)
        let pill_rect = self.search_pill_rect();
        let search_pill_host = PassThroughView::new(pill_rect, mtm);
        let search_pill_glass = glass::create_glass_effect_view(
            CGRect::new(CGPoint::new(0.0, 0.0), pill_rect.size),
            pill_rect.size.height * 0.5,
            GlassStyle::Clear,
            mtm,
        );
        let search_pill_layer = tile_layer::build_liquid_glass_plate(
            CGRect::new(CGPoint::new(0.0, 0.0), pill_rect.size),
            pill_rect.size.height * 0.5,
            0.14,
            0.06,
            scale,
        );
        if let Some(ref gv) = search_pill_glass {
            search_pill_host.addSubview(gv);
            search_pill_layer.setHidden(true);
        } else if let Some(host_layer) = search_pill_host.layer() {
            host_layer.addSublayer(&search_pill_layer);
        }

        let search_glyphs_overlay = PassThroughView::new(
            CGRect::new(CGPoint::new(0.0, 0.0), pill_rect.size),
            mtm,
        );
        let search_magnifier_layer = tile_layer::make_search_glyph_layer(
            SearchGlyph::Magnifier,
            CGSize::new(16.0, 16.0),
            scale,
        );
        let search_settings_layer = tile_layer::make_search_glyph_layer(
            SearchGlyph::Settings,
            CGSize::new(18.0, 18.0),
            scale,
        );
        search_settings_layer.setOpacity(0.78);
        let search_clear_layer = tile_layer::make_search_glyph_layer(
            SearchGlyph::Clear,
            CGSize::new(18.0, 18.0),
            scale,
        );
        search_clear_layer.setHidden(true);
        if let Some(gl) = search_glyphs_overlay.layer() {
            gl.addSublayer(&search_magnifier_layer);
            gl.addSublayer(&search_settings_layer);
            gl.addSublayer(&search_clear_layer);
        }
        search_pill_host.addSubview(&search_glyphs_overlay);
        self.addSubview(&search_pill_host);

        let page_dots_layer = CALayer::layer();
        page_dots_layer.setFrame(bounds);

        let insertion_bar_layer = CALayer::layer();
        insertion_bar_layer.setCornerCurve(unsafe { kCACornerCurveContinuous });
        insertion_bar_layer.setBackgroundColor(Some(&tile_layer::rgba_cgcolor(1.0, 1.0, 1.0, 0.10)));
        insertion_bar_layer.setBorderWidth(1.5);
        insertion_bar_layer.setBorderColor(Some(&tile_layer::rgba_cgcolor(1.0, 1.0, 1.0, 0.42)));
        insertion_bar_layer.setHidden(true);

        let folder_dim_layer = CALayer::layer();
        folder_dim_layer.setFrame(bounds);
        folder_dim_layer.setBackgroundColor(Some(&tile_layer::rgba_cgcolor(0.0, 0.0, 0.0, 0.34)));
        folder_dim_layer.setOpacity(0.0);
        folder_dim_layer.setHidden(true);

        let chrome_layers_view = PassThroughView::new(bounds, mtm);
        if let Some(cl) = chrome_layers_view.layer() {
            cl.addSublayer(&search_results_layer);
            cl.addSublayer(&page_dots_layer);
            cl.addSublayer(&insertion_bar_layer);
            cl.addSublayer(&folder_dim_layer);
        }
        self.addSubview(&chrome_layers_view);

        // Expanded folder overlay view with ONE permanently pooled NSGlassEffectView
        // (never torn down or recreated between folder switches -> zero frame hitches!).
        let folder_host_view = PassThroughView::new(bounds, mtm);
        folder_host_view.setHidden(true);
        if let Some(fl) = folder_host_view.layer() {
            fl.setOpacity(0.0);
        }
        self.addSubview(&folder_host_view);

        let init_panel_rect = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(640.0, 480.0));
        let mut folder_panel_glass: Option<Retained<NSView>> = None;
        let mut folder_content_view: Option<Retained<PassThroughView>> = None;
        let mut folder_panel_layer: Option<Retained<CALayer>> = None;
        let folder_content_layer: Retained<CALayer> = if let Some(gv) = glass::create_glass_effect_view(
            init_panel_rect,
            34.0,
            GlassStyle::Regular,
            mtm,
        ) {
            let content = PassThroughView::new(
                CGRect::new(CGPoint::new(0.0, 0.0), init_panel_rect.size),
                mtm,
            );
            let cl = content.layer().unwrap_or_else(CALayer::layer);
            glass::set_glass_content_view(&gv, &content);
            folder_host_view.addSubview(&gv);
            folder_panel_glass = Some(gv);
            folder_content_view = Some(content);
            cl
        } else {
            let panel = tile_layer::build_liquid_glass_plate(
                init_panel_rect,
                34.0,
                0.15,
                0.14,
                scale,
            );
            if let Some(host_l) = folder_host_view.layer() {
                host_l.addSublayer(&panel);
            }
            let cl = CALayer::layer();
            cl.setFrame(CGRect::new(CGPoint::new(0.0, 0.0), init_panel_rect.size));
            panel.addSublayer(&cl);
            folder_panel_layer = Some(panel);
            cl
        };

        folder_content_layer.setMasksToBounds(true);

        // Inner vertical scroll container for overflowing folders (120Hz pure-GPU positioning via
        // `anchorPoint = (0,0) + bounds + position(0, -scroll_y)`, NEVER `setFrame` over a transform!).
        let folder_scroll_layer = CALayer::layer();
        folder_scroll_layer.setAnchorPoint(CGPoint::new(0.0, 0.0));
        folder_content_layer.addSublayer(&folder_scroll_layer);

        // Soft top/bottom edge fade mask (only attached when folder content overflows vertically)
        let folder_scroll_mask_layer = CAGradientLayer::layer();
        folder_scroll_mask_layer.setGeometryFlipped(true);
        folder_scroll_mask_layer.setStartPoint(CGPoint::new(0.5, 0.0));
        folder_scroll_mask_layer.setEndPoint(CGPoint::new(0.5, 1.0));

        // Frosted drop placeholder squircle permanently mounted inside folder scroll layer
        let folder_drop_slot_layer = CALayer::layer();
        folder_drop_slot_layer.setCornerCurve(unsafe { kCACornerCurveContinuous });
        folder_drop_slot_layer
            .setBackgroundColor(Some(&tile_layer::rgba_cgcolor(1.0, 1.0, 1.0, 0.12)));
        folder_drop_slot_layer.setBorderWidth(1.5);
        folder_drop_slot_layer
            .setBorderColor(Some(&tile_layer::rgba_cgcolor(1.0, 1.0, 1.0, 0.48)));
        folder_drop_slot_layer.setHidden(true);
        folder_scroll_layer.addSublayer(&folder_drop_slot_layer);

        // Topmost drag overlay host (ALWAYS above pages, search pill, AND open folder modal!)
        let drag_host_view = PassThroughView::new(bounds, mtm);
        self.addSubview(&drag_host_view);

        // Adaptive-width frosted capsule pill behind the inline folder title `NSTextField`
        // (separating capsule border from transparent NSTextField guarantees perfect vertical centering!).
        let title_edit_pill_layer = CALayer::layer();
        title_edit_pill_layer.setCornerRadius(10.0);
        title_edit_pill_layer.setCornerCurve(unsafe { kCACornerCurveContinuous });
        title_edit_pill_layer
            .setBackgroundColor(Some(&tile_layer::rgba_cgcolor(1.0, 1.0, 1.0, 0.18)));
        title_edit_pill_layer.setBorderWidth(1.0);
        title_edit_pill_layer
            .setBorderColor(Some(&tile_layer::rgba_cgcolor(1.0, 1.0, 1.0, 0.42)));
        title_edit_pill_layer.setHidden(true);
        if let Some(dl) = drag_host_view.layer() {
            dl.addSublayer(&title_edit_pill_layer);
        }

        *self.ivars().layers.borrow_mut() = Some(SceneLayers {
            fallback_blur_view,
            backdrop_host_view,
            backdrop_layer,
            scrim_layer,
            pages_viewport_view,
            pages_strip_view,
            chrome_layers_view,
            search_results_layer,
            search_pill_host,
            search_pill_glass,
            search_pill_layer,
            search_magnifier_layer,
            search_settings_layer,
            search_clear_layer,
            page_dots_layer,
            insertion_bar_layer,
            folder_dim_layer,
            folder_host_view,
            folder_title_layer: None,
            folder_panel_glass,
            folder_content_view,
            folder_content_layer,
            folder_scroll_layer,
            folder_scroll_mask_layer,
            folder_panel_layer,
            folder_panel_rect_cached: CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(0.0, 0.0)),
            folder_drop_slot_layer,
            title_edit_pill_layer,
            drag_host_view,
            drag_floating_layer: None,
            drag_hint_layer: None,
            main_tiles: Vec::new(),
            search_tiles: Vec::new(),
            folder_tiles: Vec::new(),
            dot_layers: Vec::new(),
        });
    }

    fn setup_embedded_fields(&self, mtm: MainThreadMarker) {
        let sf = NSTextField::initWithFrame(
            NSTextField::alloc(mtm),
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(170.0, 20.0)),
        );
        sf.setBordered(false);
        sf.setDrawsBackground(false);
        sf.setFocusRingType(NSFocusRingType::None);
        sf.setFont(Some(&NSFont::systemFontOfSize(13.0)));
        if let Some(cell) = sf.cell() {
            cell.setUsesSingleLineMode(true);
            cell.setScrollable(true);
        }
        unsafe {
            sf.setDelegate(Some(ProtocolObject::from_ref(self)));
        }
        self.addSubview(&sf);
        *self.ivars().search_field.borrow_mut() = Some(sf);

        let tf = NSTextField::initWithFrame(
            NSTextField::alloc(mtm),
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(200.0, 24.0)),
        );
        tf.setEditable(true);
        tf.setSelectable(true);
        tf.setBordered(false);
        // Transparent background: the frosted capsule is rendered by `title_edit_pill_layer`,
        // allowing `tf` to be sized to exact line height and centered vertically with zero top offset!
        tf.setDrawsBackground(false);
        tf.setFocusRingType(NSFocusRingType::None);
        tf.setAlignment(NSTextAlignment::Center);
        tf.setFont(Some(&NSFont::systemFontOfSize_weight(26.0, unsafe {
            NSFontWeightMedium
        })));
        if let Some(cell) = tf.cell() {
            cell.setUsesSingleLineMode(true);
            cell.setScrollable(true);
        }
        tf.setHidden(true);
        unsafe {
            tf.setDelegate(Some(ProtocolObject::from_ref(self)));
        }
        self.addSubview(&tf);
        *self.ivars().folder_title_field.borrow_mut() = Some(tf);
        self.apply_language(i18n::active_lang());
    }

    /// Updates search placeholder text live when the user switches UI language (zero grid rebuild!).
    pub fn apply_language(&self, lang: Lang) {
        if let Some(ref sf) = *self.ivars().search_field.borrow() {
            sf.setTextColor(Some(&NSColor::whiteColor()));
            let ph_font = NSFont::systemFontOfSize(13.0);
            let ph_color = NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.78);
            let ph_keys: [&NSString; 2] =
                unsafe { [NSFontAttributeName, NSForegroundColorAttributeName] };
            let ph_vals: [&AnyObject; 2] = [ph_font.as_ref(), ph_color.as_ref()];
            let ph_attrs = NSDictionary::from_slices(&ph_keys, &ph_vals);
            let attr_ph = unsafe {
                NSAttributedString::initWithString_attributes(
                    NSAttributedString::alloc(),
                    &NSString::from_str(lang.pick("搜索应用", "Search Apps")),
                    Some(&ph_attrs),
                )
            };
            sf.setPlaceholderAttributedString(Some(&attr_ph));
        }
        if let Some(ref tf) = *self.ivars().folder_title_field.borrow() {
            tf.setTextColor(Some(&NSColor::whiteColor()));
        }
    }

    // ---- Public API called by PanoAppDelegate ----

    /// Updates non-grid settings (e.g. `hot_corner`, `launch_at_login`) without dirtying or
    /// rebuilding any grid layers or `NSGlassEffectView` tiles.
    pub fn update_settings_only(&self, settings: AppSettings) {
        self.ivars().state.borrow_mut().settings = settings;
    }

    pub fn set_settings_sync_hook<F: Fn(f64, bool) + 'static>(&self, hook: F) {
        *self.ivars().on_settings_sync.borrow_mut() = Some(Box::new(hook));
    }

    pub fn set_settings_open(&self, open: bool) {
        if open && self.ivars().state.borrow().editing_folder_title {
            self.commit_folder_title_edit();
        }
        let anim_now = {
            let mut st = self.ivars().state.borrow_mut();
            st.settings_open = open;
            st.settings_target_anim = if open { 1.0 } else { 0.0 };
            st.just_ended_rename_at = None;
            st.settings_anim
        };
        if let Some(ref hook) = *self.ivars().on_settings_sync.borrow() {
            hook(anim_now, open);
        }
        self.sync_folder_overlay_anim();
        self.ensure_anim_timer();
    }

    pub fn set_data(
        &self,
        apps: impl AsRef<[AppEntry]>,
        layout: LayoutData,
        settings: AppSettings,
    ) {
        let should_animate = self.ivars().state.borrow().present_progress > 0.5;
        let (prev_page, prev_main, prev_folder) = if should_animate {
            let (p, m) = self.capture_main_tile_positions();
            let f = self.capture_folder_tile_positions();
            (p, m, f)
        } else {
            (0, HashMap::new(), HashMap::new())
        };
        let (has_search, has_folder) = {
            let mut st_guard = self.ivars().state.borrow_mut();
            let st = &mut *st_guard;
            let apps_slice = apps.as_ref();
            st.apps.clear();
            st.apps.reserve(apps_slice.len());
            for a in apps_slice {
                st.apps.insert(a.path.clone(), a.clone());
            }
            let valid_paths: HashSet<&str> = st.apps.keys().map(|k| k.as_str()).collect();
            st.icon_cache.retain_paths(&valid_paths);
            st.layout = layout;
            st.settings = settings;
            st.grid_dirty = true;
            let max_p = st.layout.pages.len().saturating_sub(1);
            st.current_page = st.current_page.min(max_p);
            st.scroll_offset = st.current_page as f64;
            st.scroll_vel = 0.0;
            st.drag = None;
            st.prev_merge_target = None;
            st.prev_reflow_slot = None;
            st.prev_folder_reflow = None;
            if let Some(ref fid) = st.open_folder_id.clone()
                && st.layout.find_folder(fid).is_none() {
                    st.open_folder_id = None;
                    st.folder_scroll_y = 0.0;
                    st.folder_scroll_vel_y = 0.0;
                    st.folder_anim = 0.0;
                    st.folder_vel = 0.0;
                    st.folder_target_anim = 0.0;
                }
            if !st.search_query.trim().is_empty() {
                st.search_results = st.layout.search_apps(&st.search_query, &st.apps);
                st.selected_index = if st.search_results.is_empty() {
                    None
                } else {
                    Some(0)
                };
            }
            (!st.search_query.trim().is_empty(), st.open_folder_id.is_some())
        };
        self.sync_backdrop_visuals();
        self.rebuild_all_grid_layers();
        if should_animate {
            self.apply_main_flip_animations(prev_page, &prev_main, None, None, true);
        }
        if has_search {
            self.rebuild_search_results_layers();
        }
        if has_folder {
            self.rebuild_folder_overlay_layers();
            if should_animate {
                self.apply_folder_flip_animations(&prev_folder, None, false);
            }
            self.sync_folder_overlay_anim();
        }
    }

    pub fn set_wallpaper(
        &self,
        wallpaper_cg: Option<Retained<CGImage>>,
        backing_scale: f64,
        luminance: f64,
    ) {
        let changed = {
            let mut st = self.ivars().state.borrow_mut();
            let next_scale = backing_scale.max(1.0);
            if (st.backing_scale - next_scale).abs() > 0.01 {
                st.grid_dirty = true;
            }
            let same_cg = match (&st.wallpaper_cg, &wallpaper_cg) {
                (Some(a), Some(b)) => std::ptr::eq(&**a as *const _, &**b as *const _),
                (None, None) => true,
                _ => false,
            };
            let same_lum = (st.wallpaper_luminance - luminance).abs() < 0.001;
            st.wallpaper_cg = wallpaper_cg;
            st.wallpaper_luminance = luminance;
            st.backing_scale = next_scale;
            !(same_cg && same_lum)
        };
        if changed || self.ivars().state.borrow().wallpaper_cg.is_none() {
            self.sync_backdrop_visuals();
        }
    }

    pub fn snapshot_layout(&self) -> LayoutData {
        self.ivars().state.borrow().layout.clone()
    }

    pub fn prepare_for_show(&self) {
        self.clear_search();
        self.set_jiggle_mode(false);
        let bounds = self.bounds().size;
        let needs_relayout = {
            let mut st = self.ivars().state.borrow_mut();
            st.open_folder_id = None;
            st.folder_scroll_y = 0.0;
            st.folder_scroll_vel_y = 0.0;
            st.folder_scrolling = false;
            st.folder_anim = 0.0;
            st.folder_vel = 0.0;
            st.folder_target_anim = 0.0;
            st.folder_origin_rect = None;
            st.settings_open = false;
            st.settings_anim = 0.0;
            st.settings_vel = 0.0;
            st.settings_target_anim = 0.0;
            st.editing_folder_title = false;
            st.rename_target = None;
            st.long_press_since = None;
            st.pressed = None;
            st.selected_index = None;
            st.prev_merge_target = None;
            st.prev_reflow_slot = None;
            st.drag = None;
            let max_p = st.layout.pages.len().saturating_sub(1);
            st.current_page = st.current_page.min(max_p);
            st.scroll_offset = st.current_page as f64;
            st.scroll_vel = 0.0;

            st.grid_dirty
                || (bounds.width - st.last_grid_bounds.width).abs() > 0.5
                || (bounds.height - st.last_grid_bounds.height).abs() > 0.5
                || (st.backing_scale - st.last_grid_scale).abs() > 0.01
        };
        if let Some(ref tf) = *self.ivars().folder_title_field.borrow() {
            tf.setHidden(true);
        }
        if let Some(ref layers) = *self.ivars().layers.borrow() {
            layers.title_edit_pill_layer.setHidden(true);
        }
        if needs_relayout {
            self.relayout_all_layers();
        } else {
            self.apply_page_strip_transform();
            self.sync_page_dots();
        }
        self.sync_folder_overlay_anim();
        self.sync_selection_visuals();
        self.focus_grid();
    }

    /// Registers a lightweight 120Hz hook so the top menu-bar cover window fades and dims
    /// in exact frame-for-frame lockstep with the main Launchpad backdrop.
    pub fn set_backdrop_sync_hook<F: Fn(f32, f32) + 'static>(&self, hook: F) {
        *self.ivars().on_backdrop_sync.borrow_mut() = Some(Box::new(hook));
    }

    /// Starts silky 120Hz critically-damped spring Launchpad entrance (blurred backdrop wash +
    /// organic zoom 1.17 -> 1.0). When `reverse_if_visible` is true (rapid Dock double-toggle
    /// mid-close), seamlessly reverses from current position & velocity with zero jump!
    pub fn begin_open_animation(&self, reverse_if_visible: bool) {
        {
            let mut st = self.ivars().state.borrow_mut();
            st.present_done_cb = None;
            if !reverse_if_visible {
                st.present_progress = 0.0;
                st.present_vel = 0.0;
            }
            st.present_target = 1.0;
        }
        self.apply_present_frame();
        if !reverse_if_visible {
            // Flush frame 0 (opacity = 0, scale = 1.17x) to WindowServer BEFORE window orders front
            // so the very first onscreen frame starts cleanly from invisible with zero flash!
            CATransaction::flush();
        }
        self.ensure_anim_timer();
    }

    /// Starts silky 120Hz critically-damped spring Launchpad exit (immediate smooth departure +
    /// gentle zoom 1.0 -> 1.13 + soft fade out), invoking `on_done` once settled at `0.0`.
    pub fn begin_close_animation<F: FnOnce() + 'static>(&self, on_done: F) {
        // Stop infinite GPU jiggle animations and commit any active inline rename immediately on hide.
        if self.ivars().state.borrow().editing_folder_title {
            self.commit_folder_title_edit();
        }
        self.set_jiggle_mode(false);
        {
            let mut st = self.ivars().state.borrow_mut();
            st.long_press_since = None;
            st.settings_open = false;
            st.settings_target_anim = 0.0;
            st.present_target = 0.0;
            st.present_done_cb = Some(Box::new(on_done));
        }
        self.ensure_anim_timer();
    }

    fn apply_present_frame(&self) {
        let (p, target, folder_anim, settings_anim) = {
            let st = self.ivars().state.borrow();
            (
                st.present_progress.clamp(0.0, 1.0),
                st.present_target,
                st.folder_anim.clamp(0.0, 1.0),
                st.settings_anim.clamp(0.0, 1.0),
            )
        };
        // Unified Plan A ("Quiet Fluid") optical curves driven by the critically-damped spring `p`:
        // - Opening: wallpaper washes in slightly ahead of icons gliding softly `1.10x -> 1.0x`
        // - Closing: calm immediate retreat `1.0x -> 1.06x` dissolving smoothly into the desktop
        let opening = target >= 0.5;
        let backdrop_op = if opening {
            smoothstep(0.0, 0.78, p)
        } else {
            smoothstep(0.0, 0.92, p)
        };
        let grid_reveal = if opening {
            smoothstep(0.04, 0.92, p)
        } else {
            smoothstep(0.06, 1.0, p)
        };
        let bounds = self.bounds();
        let cx = bounds.size.width * 0.5;
        let cy = bounds.size.height * 0.5;

        let zoom_span = if opening { 0.10 } else { 0.06 };
        let present_scale = 1.0 + zoom_span * (1.0 - p);
        let folder_scale = 1.0 - 0.05 * folder_anim;
        let settings_scale = 1.0 - 0.025 * settings_anim;
        let combined_scale = present_scale * folder_scale * settings_scale;
        let centered_zoom = if (combined_scale - 1.0).abs() < 0.0005 {
            CATransform3D::new_scale(1.0, 1.0, 1.0)
        } else {
            scale_about_point(combined_scale, cx, cy)
        };

        let raw_grid_op = (grid_reveal * (1.0 - 0.84 * folder_anim)) as f32;
        let grid_opacity = if raw_grid_op > 0.998 { 1.0 } else { raw_grid_op };
        let pill_reveal = if opening {
            smoothstep(0.06, 0.94, p)
        } else {
            grid_reveal
        };
        let pill_opacity = (pill_reveal * (1.0 - 0.72 * folder_anim)) as f32;
        let pill_dy = if (1.0 - p).abs() < 0.0005 {
            0.0
        } else {
            -12.0 * (1.0 - p)
        };
        let dots_opacity = (grid_reveal * (1.0 - folder_anim)) as f32;
        let dim_level = folder_anim.max(settings_anim * 0.78);

        let has_wallpaper = self.ivars().state.borrow().wallpaper_cg.is_some();
        if let Some(ref layers) = *self.ivars().layers.borrow() {
            if !has_wallpaper {
                layers.fallback_blur_view.setAlphaValue(backdrop_op);
            }
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            layers.backdrop_layer.setOpacity(backdrop_op as f32);
            layers.scrim_layer.setOpacity(backdrop_op as f32);
            layers.search_results_layer.setOpacity(grid_reveal as f32);
            layers.page_dots_layer.setOpacity(dots_opacity);
            if let Some(vl) = layers.pages_viewport_view.layer() {
                vl.setTransform(centered_zoom);
                vl.setOpacity(grid_opacity);
            }
            if let Some(pl) = layers.search_pill_host.layer() {
                pl.setTransform(if pill_dy.abs() < 0.01 {
                    CATransform3D::new_scale(1.0, 1.0, 1.0)
                } else {
                    CATransform3D::new_translation(0.0, pill_dy, 0.0)
                });
                pl.setOpacity(pill_opacity);
            }
            if dim_level > 0.002 {
                layers.folder_dim_layer.setHidden(false);
                layers
                    .folder_dim_layer
                    .setOpacity((dim_level * backdrop_op) as f32);
            } else {
                layers.folder_dim_layer.setHidden(true);
                layers.folder_dim_layer.setOpacity(0.0);
            }
            // Keep any mid-close folder overlay fading smoothly in lockstep with Launchpad exit!
            if folder_anim > 0.002 {
                let folder_op = (smoothstep(0.0, 0.55, folder_anim) * backdrop_op) as f32;
                if let Some(fl) = layers.folder_host_view.layer() {
                    fl.setOpacity(if folder_op > 0.998 { 1.0 } else { folder_op });
                }
            }
            CATransaction::commit();
        }
        if let Some(ref sf) = *self.ivars().search_field.borrow() {
            sf.setAlphaValue(pill_opacity as f64);
        }
        if let Some(ref hook) = *self.ivars().on_backdrop_sync.borrow() {
            hook(backdrop_op as f32, dim_level as f32);
        }
    }

    // ---- Scene Graph Construction & Sync (GPU-only updates!) ----

    fn sync_backdrop_visuals(&self) {
        let st = self.ivars().state.borrow();
        let Some(ref layers) = *self.ivars().layers.borrow() else {
            return;
        };
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        if let Some(ref cg) = st.wallpaper_cg {
            layers.fallback_blur_view.setHidden(true);
            layers.fallback_blur_view.setAlphaValue(0.0);
            tile_layer::set_layer_cgimage(&layers.backdrop_layer, cg, true);
            layers.backdrop_layer.setHidden(false);
            let scrim_a = crate::ui::window::wallpaper_scrim_alpha(st.wallpaper_luminance);
            layers
                .scrim_layer
                .setBackgroundColor(Some(&tile_layer::rgba_cgcolor(0.0, 0.0, 0.0, scrim_a)));
        } else {
            // Native macOS FullScreenUI frosted blur + balanced dark contrast veil so Pano NEVER
            // renders transparent icons floating over underlying windows!
            layers.backdrop_layer.setHidden(true);
            layers.fallback_blur_view.setHidden(false);
            layers
                .fallback_blur_view
                .setAlphaValue(layers.scrim_layer.opacity() as f64);
            layers
                .scrim_layer
                .setBackgroundColor(Some(&tile_layer::rgba_tuple_cgcolor(FALLBACK_SCRIM_RGBA)));
        }
        CATransaction::commit();
    }

    fn relayout_all_layers(&self) {
        let bounds = self.bounds();
        let pill = self.search_pill_rect();
        if let Some(ref layers) = *self.ivars().layers.borrow() {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            let id_xform = CATransform3D::new_scale(1.0, 1.0, 1.0);
            if let Some(vl) = layers.pages_viewport_view.layer() {
                vl.setTransform(id_xform);
            }
            if let Some(fl) = layers.folder_host_view.layer() {
                fl.setTransform(id_xform);
            }
            if let Some(pl) = layers.search_pill_host.layer() {
                pl.setTransform(id_xform);
            }
            layers.fallback_blur_view.setFrame(bounds);
            layers.backdrop_host_view.setFrame(bounds);
            layers.backdrop_layer.setFrame(bounds);
            layers.scrim_layer.setFrame(bounds);
            layers.pages_viewport_view.setFrame(bounds);
            layers.chrome_layers_view.setFrame(bounds);
            layers.search_results_layer.setFrame(bounds);
            layers.page_dots_layer.setFrame(bounds);
            layers.folder_dim_layer.setFrame(bounds);
            layers.folder_host_view.setFrame(bounds);
            layers.drag_host_view.setFrame(bounds);

            layers.search_pill_host.setFrame(pill);
            let local_pill = CGRect::new(CGPoint::new(0.0, 0.0), pill.size);
            if let Some(ref gv) = layers.search_pill_glass {
                gv.setFrame(local_pill);
                glass::set_glass_corner_radius(gv, pill.size.height * 0.5);
            } else {
                layers.search_pill_layer.setFrame(local_pill);
                layers
                    .search_pill_layer
                    .setCornerRadius(pill.size.height * 0.5);
                if let Some(sublayers) = unsafe { layers.search_pill_layer.sublayers() }
                    && let Some(first) = sublayers.iter().next() {
                        first.setFrame(local_pill);
                    }
            }
            for sv in layers.search_pill_host.subviews().iter() {
                sv.setFrame(local_pill);
            }
            layers
                .search_magnifier_layer
                .setPosition(CGPoint::new(15.0, pill.size.height * 0.5));
            layers
                .search_settings_layer
                .setPosition(CGPoint::new(pill.size.width - 16.0, pill.size.height * 0.5));
            layers
                .search_clear_layer
                .setPosition(CGPoint::new(pill.size.width - 16.0, pill.size.height * 0.5));
            CATransaction::commit();
        }
        self.position_embedded_fields();
        self.rebuild_all_grid_layers();
        if self.ivars().state.borrow().open_folder_id.is_some() {
            self.rebuild_folder_overlay_layers();
        }
        if !self.ivars().state.borrow().search_query.trim().is_empty() {
            self.rebuild_search_results_layers();
        }
    }

    fn position_embedded_fields(&self) {
        let pill = self.search_pill_rect();
        if let Some(ref sf) = *self.ivars().search_field.borrow() {
            sf.setFrame(CGRect::new(
                CGPoint::new(pill.origin.x + 30.0, pill.origin.y + 7.5),
                CGSize::new((pill.size.width - 62.0).max(40.0), 19.0),
            ));
        }
        if self.ivars().state.borrow().editing_folder_title {
            self.sync_title_edit_pill_geometry();
        }
    }

    fn sync_search_pill_visuals(&self) {
        let (focused, has_query) = {
            let st = self.ivars().state.borrow();
            (st.search_focused, !st.search_query.is_empty())
        };
        if let Some(ref layers) = *self.ivars().layers.borrow() {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            layers.search_pill_layer.setBorderColor(Some(&tile_layer::rgba_cgcolor(
                1.0,
                1.0,
                1.0,
                if focused { 0.48 } else { 0.26 },
            )));
            layers.search_settings_layer.setHidden(has_query);
            layers.search_clear_layer.setHidden(!has_query);
            CATransaction::commit();
        }
    }

    /// Rebuilds the GPU `CALayer` + native `NSGlassEffectView` tree for all pages.
    fn rebuild_all_grid_layers(&self) {
        autoreleasepool(|_| self.rebuild_all_grid_layers_inner());
    }

    fn rebuild_all_grid_layers_inner(&self) {
        let mtm = MainThreadMarker::from(self);
        let bounds = self.bounds();
        let mut st = self.ivars().state.borrow_mut();
        let gm = self.grid_metrics(&st);
        let scale = st.backing_scale;
        st.grid_dirty = false;
        st.last_grid_bounds = bounds.size;
        st.last_grid_scale = scale;
        let pages_snapshot = st.layout.pages.clone();
        let page_count = pages_snapshot.len().max(1);

        let mut layers_opt = self.ivars().layers.borrow_mut();
        let Some(ref mut layers) = *layers_opt else {
            return;
        };

        CATransaction::begin();
        CATransaction::setDisableActions(true);

        // Remove old glass subviews & sublayers from pages_strip_view
        let old_subviews: Vec<Retained<NSView>> = layers.pages_strip_view.subviews().iter().collect();
        for sv in old_subviews {
            sv.removeFromSuperview();
        }
        if let Some(strip_layer) = layers.pages_strip_view.layer()
            && let Some(old) = unsafe { strip_layer.sublayers() } {
                let to_remove: Vec<Retained<CALayer>> = old.iter().collect();
                for sub in to_remove {
                    sub.removeFromSuperlayer();
                }
            }
        layers.main_tiles.clear();

        // Keep pages_strip_view fixed at origin (0, 0) spanning all pages, and drive paging purely
        // via GPU CALayer transform — ALWAYS reset transform to Identity before `setFrame` so
        // CoreAnimation never folds prior page translation back into `position`!
        let id_xform = CATransform3D::new_scale(1.0, 1.0, 1.0);
        if let Some(sl) = layers.pages_strip_view.layer() {
            sl.setTransform(id_xform);
        }
        layers.pages_strip_view.setFrame(CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new(bounds.size.width * page_count as f64, bounds.size.height),
        ));
        if let Some(sl) = layers.pages_strip_view.layer() {
            let tx = tile_layer::snap_px(-st.scroll_offset * bounds.size.width, scale);
            sl.setTransform(if tx.abs() < 0.01 {
                id_xform
            } else {
                CATransform3D::new_translation(tx, 0.0, 0.0)
            });
        }

        let strip_layer = layers.pages_strip_view.layer();
        for (page_idx, items) in pages_snapshot.iter().enumerate() {
            let page_offset_x = page_idx as f64 * bounds.size.width;
            let page_layer = CALayer::layer();
            page_layer.setFrame(CGRect::new(
                CGPoint::new(page_offset_x, 0.0),
                bounds.size,
            ));

            let mut page_nodes = Vec::with_capacity(items.len());
            for (idx, item) in items.iter().enumerate() {
                let cell = Self::cell_rect(&gm, idx);
                let node = match item {
                    GridItem::App { path } => {
                        let name = st
                            .apps
                            .get(path)
                            .map(|a| a.effective_name(&st.layout.custom_names).to_string())
                            .unwrap_or_default();
                        let icon_cg = st.icon_cache.cgimage_for_app(path, gm.icon_size * scale);
                        tile_layer::build_app_tile_cg(
                            cell,
                            gm.icon_size,
                            icon_cg.as_ref(),
                            &name,
                            tile_layer::is_uninstallable_app(path),
                            scale,
                        )
                    }
                    GridItem::Folder(folder) => {
                        let minis: Vec<_> = folder
                            .apps
                            .iter()
                            .take(9)
                            .filter_map(|p| st.icon_cache.cgimage_for_app(p, 64.0))
                            .collect();
                        tile_layer::build_folder_tile(
                            cell,
                            page_offset_x,
                            gm.icon_size,
                            &minis,
                            &folder.name,
                            scale,
                            Some(&layers.pages_strip_view),
                            mtm,
                        )
                    }
                };
                if let Some(ref d) = st.drag
                    && d.active {
                        match &d.source {
                            DragSource::MainGrid {
                                origin: DragOrigin::MainGrid { page: sp, index: si },
                                ..
                            }
                            | DragSource::MainIntoOpenFolder {
                                origin: DragOrigin::MainGrid { page: sp, index: si },
                                ..
                            } if *sp == page_idx && *si == idx => {
                                node.set_hidden_for_drag(true);
                            }
                            DragSource::FolderApp { folder_id, index: mi, .. }
                            | DragSource::MainGrid {
                                origin: DragOrigin::Folder { folder_id, index: mi },
                                ..
                            }
                            | DragSource::MainIntoOpenFolder {
                                origin: DragOrigin::Folder { folder_id, index: mi },
                                ..
                            } if matches!(item, GridItem::Folder(f) if &f.id == folder_id) => {
                                node.set_mini_icon_hidden(*mi, true);
                            }
                            _ => {}
                        }
                    }
                if st.jiggle_mode {
                    node.set_jiggle(true, page_idx * 40 + idx);
                }
                page_layer.addSublayer(&node.root);
                page_nodes.push(node);
            }
            if let Some(ref sl) = strip_layer {
                sl.addSublayer(&page_layer);
            }
            layers.main_tiles.push(page_nodes);
        }

        // Rebuild bottom page dots
        if let Some(old) = unsafe { layers.page_dots_layer.sublayers() } {
            let to_remove: Vec<Retained<CALayer>> = old.iter().collect();
            for sub in to_remove {
                sub.removeFromSuperlayer();
            }
        }
        layers.dot_layers.clear();
        for (i, dr) in self.page_dot_rects(pages_snapshot.len()).into_iter().enumerate() {
            let dot = CALayer::layer();
            dot.setFrame(dr);
            dot.setCornerRadius(dr.size.width * 0.5);
            let active = i == st.current_page;
            dot.setBackgroundColor(Some(&tile_layer::rgba_cgcolor(
                1.0,
                1.0,
                1.0,
                if active { 0.96 } else { 0.34 },
            )));
            layers.page_dots_layer.addSublayer(&dot);
            layers.dot_layers.push(dot);
        }

        CATransaction::commit();
    }

    fn rebuild_search_results_layers(&self) {
        let mut st = self.ivars().state.borrow_mut();
        let gm = self.grid_metrics(&st);
        let scale = st.backing_scale;
        let searching = !st.search_query.trim().is_empty();
        let results = st.search_results.clone();

        let mut layers_opt = self.ivars().layers.borrow_mut();
        let Some(ref mut layers) = *layers_opt else {
            return;
        };

        CATransaction::begin();
        CATransaction::setDisableActions(true);

        if let Some(old) = unsafe { layers.search_results_layer.sublayers() } {
            let to_remove: Vec<Retained<CALayer>> = old.iter().collect();
            for sub in to_remove {
                sub.removeFromSuperlayer();
            }
        }
        layers.search_tiles.clear();

        layers.pages_viewport_view.setHidden(searching);
        layers.page_dots_layer.setHidden(searching);
        layers.search_results_layer.setHidden(!searching);

        if searching {
            if results.is_empty() {
                let b = self.bounds();
                let empty_rect = CGRect::new(
                    CGPoint::new(0.0, b.size.height * 0.44),
                    CGSize::new(b.size.width, 32.0),
                );
                let msg = tile_layer::make_label_layer(
                    i18n::t("未找到匹配的应用", "No matching apps"),
                    empty_rect,
                    18.0,
                    LabelWeight::Regular,
                    scale,
                );
                msg.setOpacity(0.68);
                layers.search_results_layer.addSublayer(&msg);
            } else {
                let max_show = gm.cols * gm.rows;
                for (idx, path) in results.iter().take(max_show).enumerate() {
                    let cell = Self::cell_rect(&gm, idx);
                    let name = st
                        .apps
                        .get(path)
                        .map(|a| a.effective_name(&st.layout.custom_names).to_string())
                        .unwrap_or_default();
                    let icon_cg = st.icon_cache.cgimage_for_app(path, gm.icon_size * scale);
                    let node = tile_layer::build_app_tile_cg(
                        cell,
                        gm.icon_size,
                        icon_cg.as_ref(),
                        &name,
                        false,
                        scale,
                    );
                    if st.selected_index == Some(idx) {
                        node.set_selected(true);
                    }
                    layers.search_results_layer.addSublayer(&node.root);
                    layers.search_tiles.push(node);
                }
            }
        }

        CATransaction::commit();
    }

    fn rebuild_folder_overlay_layers(&self) {
        let mut st = self.ivars().state.borrow_mut();
        let scale = st.backing_scale;
        let open_id = st.open_folder_id.clone();
        let folder = open_id
            .as_ref()
            .and_then(|fid| st.layout.find_folder(fid))
            .cloned();
        let editing_title = st.editing_folder_title;
        let selected_idx = st.selected_index;
        let jiggle = st.jiggle_mode;
        let fm_opt = self.folder_overlay_metrics_for_state(&st);
        if let Some(ref fm) = fm_opt {
            st.folder_scroll_y = st.folder_scroll_y.clamp(0.0, fm.max_scroll_y);
        } else {
            st.folder_scroll_y = 0.0;
        }
        let scroll_y = st.folder_scroll_y;

        let mut layers_opt = self.ivars().layers.borrow_mut();
        let Some(ref mut layers) = *layers_opt else {
            return;
        };

        CATransaction::begin();
        CATransaction::setDisableActions(true);

        // Clear only lightweight tile & title CALayers — NEVER destroy the pooled NSGlassEffectView!
        if let Some(old_title) = layers.folder_title_layer.take() {
            old_title.removeFromSuperlayer();
        }
        for node in layers.folder_tiles.drain(..) {
            node.root.removeFromSuperlayer();
        }
        layers.folder_drop_slot_layer.setHidden(true);

        if let (Some(folder), Some(fm)) = (folder, fm_opt) {
            if !editing_title {
                let title_font = (self.bounds().size.height * 0.021).clamp(22.0, 30.0);
                let title_l = tile_layer::make_label_layer(
                    &folder.name,
                    fm.title_rect,
                    title_font,
                    LabelWeight::Medium,
                    scale,
                );
                if let Some(host_l) = layers.folder_host_view.layer() {
                    host_l.addSublayer(&title_l);
                }
                layers.folder_title_layer = Some(title_l);
            }

            // Resize pooled NSGlassEffectView cleanly to the adaptive row-count card bounds
            let cached = layers.folder_panel_rect_cached;
            let rect_changed = (cached.origin.x - fm.panel_rect.origin.x).abs() > 0.5
                || (cached.origin.y - fm.panel_rect.origin.y).abs() > 0.5
                || (cached.size.width - fm.panel_rect.size.width).abs() > 0.5
                || (cached.size.height - fm.panel_rect.size.height).abs() > 0.5;
            if rect_changed {
                if let Some(ref gv) = layers.folder_panel_glass {
                    gv.setFrame(fm.panel_rect);
                }
                if let Some(ref cv) = layers.folder_content_view {
                    cv.setFrame(CGRect::new(CGPoint::new(0.0, 0.0), fm.panel_rect.size));
                }
                if let Some(ref fallback) = layers.folder_panel_layer {
                    fallback.setFrame(fm.panel_rect);
                    layers.folder_content_layer.setFrame(CGRect::new(
                        CGPoint::new(0.0, 0.0),
                        fm.panel_rect.size,
                    ));
                }
                layers.folder_panel_rect_cached = fm.panel_rect;
            }

            let pad_y = (fm.grid_rect.origin.y - fm.panel_rect.origin.y).max(0.0);
            let content_h = (fm.total_rows as f64 * fm.cell_h + pad_y * 2.0)
                .max(fm.panel_rect.size.height);
            // Drive folder scrolling purely via `anchorPoint(0,0) + bounds + position(0, -scroll_y)`
            // with `transform = Identity` so rebuilding while scrolled NEVER shifts `position.y` down!
            layers
                .folder_scroll_layer
                .setTransform(CATransform3D::new_scale(1.0, 1.0, 1.0));
            layers
                .folder_scroll_layer
                .setAnchorPoint(CGPoint::new(0.0, 0.0));
            layers.folder_scroll_layer.setBounds(CGRect::new(
                CGPoint::new(0.0, 0.0),
                CGSize::new(fm.panel_rect.size.width, content_h),
            ));
            layers
                .folder_scroll_layer
                .setPosition(CGPoint::new(0.0, tile_layer::snap_px(-scroll_y, scale)));

            let active_folder_drag_idx = st.drag.as_ref().and_then(|d| {
                if d.active {
                    d.source.same_open_folder_index(open_id.as_deref())
                } else {
                    None
                }
            });

            // Mount ALL folder apps 1-to-1 inside `folder_scroll_layer` (vertical GPU scroll if > max rows!)
            for (idx, path) in folder.apps.iter().enumerate() {
                let col = idx % fm.cols;
                let row = idx / fm.cols;
                let cell = CGRect::new(
                    CGPoint::new(
                        (fm.grid_rect.origin.x - fm.panel_rect.origin.x) + col as f64 * fm.cell_w,
                        (fm.grid_rect.origin.y - fm.panel_rect.origin.y) + row as f64 * fm.cell_h,
                    ),
                    CGSize::new(fm.cell_w, fm.cell_h),
                );
                let name = st
                    .apps
                    .get(path)
                    .map(|a| a.effective_name(&st.layout.custom_names).to_string())
                    .unwrap_or_default();
                let icon_cg = st.icon_cache.cgimage_for_app(path, fm.icon_size * scale);
                let node = tile_layer::build_app_tile_cg(
                    cell,
                    fm.icon_size,
                    icon_cg.as_ref(),
                    &name,
                    tile_layer::is_uninstallable_app(path),
                    scale,
                );
                if selected_idx == Some(idx) {
                    node.set_selected(true);
                }
                if active_folder_drag_idx == Some(idx) {
                    node.set_hidden_for_drag(true);
                }
                if jiggle {
                    node.set_jiggle(true, idx);
                }
                layers.folder_scroll_layer.addSublayer(&node.root);
                layers.folder_tiles.push(node);
            }

            Self::sync_folder_edge_fade_mask(layers, &fm, scroll_y);
        }

        CATransaction::commit();
    }

    fn sync_folder_edge_fade_mask(layers: &SceneLayers, fm: &FolderOverlayMetrics, scroll_y: f64) {
        if fm.max_scroll_y <= 0.5 {
            unsafe {
                layers.folder_content_layer.setMask(None);
            }
            return;
        }
        let mask = &layers.folder_scroll_mask_layer;
        mask.setFrame(CGRect::new(CGPoint::new(0.0, 0.0), fm.panel_rect.size));
        let top_a = if scroll_y > 2.0 { 0.0 } else { 1.0 };
        let bot_a = if scroll_y < fm.max_scroll_y - 2.0 { 0.0 } else { 1.0 };
        let c_top = tile_layer::rgba_cgcolor(0.0, 0.0, 0.0, top_a);
        let c_solid = tile_layer::rgba_cgcolor(0.0, 0.0, 0.0, 1.0);
        let c_bot = tile_layer::rgba_cgcolor(0.0, 0.0, 0.0, bot_a);
        let colors = unsafe {
            let p0 = &*c_top as *const _ as *const AnyObject;
            let p1 = &*c_solid as *const _ as *const AnyObject;
            let p2 = &*c_solid as *const _ as *const AnyObject;
            let p3 = &*c_bot as *const _ as *const AnyObject;
            let arr: [*const AnyObject; 4] = [p0, p1, p2, p3];
            let raw: *mut AnyObject = msg_send![
                objc2::class!(NSArray),
                arrayWithObjects: arr.as_ptr(),
                count: 4usize
            ];
            Retained::<NSArray<AnyObject>>::retain(raw as *mut NSArray<AnyObject>)
        };
        if let Some(arr) = colors {
            unsafe {
                mask.setColors(Some(&arr));
            }
        }
        let locs = NSArray::from_retained_slice(&[
            NSNumber::new_f64(0.0),
            NSNumber::new_f64(0.055),
            NSNumber::new_f64(0.945),
            NSNumber::new_f64(1.0),
        ]);
        mask.setLocations(Some(&locs));
        let mask_as_layer: &CALayer = mask.as_ref();
        unsafe {
            layers.folder_content_layer.setMask(Some(mask_as_layer));
        }
    }

    fn apply_folder_scroll_transform(&self) {
        let (scroll_y, scale, fm_opt) = {
            let st = self.ivars().state.borrow();
            (
                st.folder_scroll_y,
                st.backing_scale.max(1.0),
                self.folder_overlay_metrics_for_state(&st),
            )
        };
        if let Some(ref layers) = *self.ivars().layers.borrow() {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            layers
                .folder_scroll_layer
                .setPosition(CGPoint::new(0.0, tile_layer::snap_px(-scroll_y, scale)));
            if let Some(fm) = fm_opt {
                Self::sync_folder_edge_fade_mask(layers, &fm, scroll_y);
            }
            CATransaction::commit();
        }
    }

    fn set_jiggle_mode(&self, active: bool) {
        let changed = {
            let mut st = self.ivars().state.borrow_mut();
            let prev = st.jiggle_mode;
            st.jiggle_mode = active;
            st.long_press_since = None;
            prev != active
        };
        if !changed {
            return;
        }
        if let Some(ref layers) = *self.ivars().layers.borrow() {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            for (p_idx, page) in layers.main_tiles.iter().enumerate() {
                for (i_idx, node) in page.iter().enumerate() {
                    node.set_jiggle(active, p_idx * 40 + i_idx);
                }
            }
            for (idx, node) in layers.folder_tiles.iter().enumerate() {
                node.set_jiggle(active, idx);
            }
            CATransaction::commit();
        }
    }

    fn confirm_uninstall_app(&self, path: String) {
        self.emit(LaunchpadAction::UninstallApp(path));
    }

    /// Pure GPU 120Hz strip translation — moves all App layers & live NSGlassEffectView folders
    /// with zero AppKit NSView re-layout overhead!
    fn apply_page_strip_transform(&self) {
        let width = self.bounds().size.width;
        let (scroll, scale) = {
            let st = self.ivars().state.borrow();
            (st.scroll_offset, st.backing_scale.max(1.0))
        };
        let tx = tile_layer::snap_px(-scroll * width, scale);
        if let Some(ref layers) = *self.ivars().layers.borrow() {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            if let Some(sl) = layers.pages_strip_view.layer() {
                sl.setTransform(if tx.abs() < 0.01 {
                    CATransform3D::new_scale(1.0, 1.0, 1.0)
                } else {
                    CATransform3D::new_translation(tx, 0.0, 0.0)
                });
            }
            CATransaction::commit();
        }
    }

    fn sync_page_dots(&self) {
        let cur = self.ivars().state.borrow().current_page;
        if let Some(ref layers) = *self.ivars().layers.borrow() {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            for (i, dot) in layers.dot_layers.iter().enumerate() {
                dot.setBackgroundColor(Some(&tile_layer::rgba_cgcolor(
                    1.0,
                    1.0,
                    1.0,
                    if i == cur { 0.96 } else { 0.34 },
                )));
            }
            CATransaction::commit();
        }
    }

    fn sync_folder_overlay_anim(&self) {
        self.sync_folder_overlay_layers_only();
        self.apply_present_frame();
    }

    fn sync_folder_overlay_layers_only(&self) {
        let (anim, p, origin_rect, settings_anim) = {
            let st = self.ivars().state.borrow();
            (
                st.folder_anim.clamp(0.0, 1.0),
                st.present_progress.clamp(0.0, 1.0),
                st.folder_origin_rect,
                st.settings_anim.clamp(0.0, 1.0),
            )
        };
        let backdrop_op = smoothstep(0.0, 0.80, p);
        let visible = anim > 0.002;
        let dim_level = anim.max(settings_anim * 0.78);
        let dim_visible = dim_level > 0.002;
        let fm_opt = self.folder_overlay_metrics();
        let bounds = self.bounds();
        let (px, py, panel_w) = if let Some(ref fm) = fm_opt {
            (
                fm.panel_rect.origin.x + fm.panel_rect.size.width * 0.5,
                fm.panel_rect.origin.y + fm.panel_rect.size.height * 0.5,
                fm.panel_rect.size.width.max(200.0),
            )
        } else {
            (bounds.size.width * 0.5, bounds.size.height * 0.5, 640.0)
        };

        // True Hero morph from the clicked folder bubble's exact screen center & size -> expanded panel,
        // while keeping the entire background grid row intact (uniformly dimmed with zero missing hole).
        let (start_s, ox, oy) = if let Some(orig) = origin_rect {
            (
                (orig.size.width / panel_w).clamp(0.16, 0.42),
                orig.origin.x + orig.size.width * 0.5,
                orig.origin.y + orig.size.height * 0.5,
            )
        } else {
            (0.86, px, py)
        };
        let morph_transform = if anim >= 0.999 {
            CATransform3D::new_scale(1.0, 1.0, 1.0)
        } else {
            let scale = start_s + (1.0 - start_s) * anim;
            let tx = (ox - px) * (1.0 - anim);
            let ty = (oy - py) * (1.0 - anim);
            scale_about_point(scale, px, py).concat(CATransform3D::new_translation(tx, ty, 0.0))
        };
        let raw_panel_op = (smoothstep(0.0, 0.55, anim) * backdrop_op) as f32;
        let panel_opacity = if raw_panel_op > 0.998 { 1.0 } else { raw_panel_op };
        let title_op = smoothstep(0.18, 0.78, anim) as f32;

        if let Some(ref layers) = *self.ivars().layers.borrow() {
            CATransaction::begin();
            CATransaction::setDisableActions(true);

            layers.folder_dim_layer.setHidden(!dim_visible);
            layers.folder_host_view.setHidden(!visible);
            layers
                .folder_dim_layer
                .setOpacity((dim_level * backdrop_op) as f32);

            if let Some(ref title_l) = layers.folder_title_layer {
                title_l.setOpacity(if title_op > 0.998 { 1.0 } else { title_op });
            }
            if let Some(fl) = layers.folder_host_view.layer() {
                fl.setOpacity(panel_opacity);
                fl.setTransform(morph_transform);
            }
            CATransaction::commit();
        }
    }

    fn sync_selection_visuals(&self) {
        let st = self.ivars().state.borrow();
        let Some(ref layers) = *self.ivars().layers.borrow() else {
            return;
        };
        CATransaction::begin();
        CATransaction::setAnimationDuration(0.08);
        if !st.search_query.trim().is_empty() {
            for (i, node) in layers.search_tiles.iter().enumerate() {
                node.set_selected(st.selected_index == Some(i));
            }
        } else if st.open_folder_id.is_some() {
            for (i, node) in layers.folder_tiles.iter().enumerate() {
                node.set_selected(st.selected_index == Some(i));
            }
        } else {
            for (p, page_nodes) in layers.main_tiles.iter().enumerate() {
                for (i, node) in page_nodes.iter().enumerate() {
                    node.set_selected(p == st.current_page && st.selected_index == Some(i));
                }
            }
        }
        CATransaction::commit();
    }

    fn set_tile_pressed(&self, hit: &HitTarget, pressed: bool) {
        let Some(ref layers) = *self.ivars().layers.borrow() else {
            return;
        };
        CATransaction::begin();
        CATransaction::setAnimationDuration(0.06);
        match hit {
            HitTarget::GridCell { page, index } => {
                if let Some(node) = layers.main_tiles.get(*page).and_then(|p| p.get(*index)) {
                    node.set_pressed(pressed);
                }
            }
            HitTarget::SearchResult(idx) => {
                if let Some(node) = layers.search_tiles.get(*idx) {
                    node.set_pressed(pressed);
                }
            }
            HitTarget::FolderApp(idx) => {
                if let Some(node) = layers.folder_tiles.get(*idx) {
                    node.set_pressed(pressed);
                }
            }
            _ => {}
        }
        CATransaction::commit();
    }

    // ---- Drag Visuals on GPU ----

    fn start_drag_visual(&self, source: &DragSource, pt: CGPoint) {
        let mut st = self.ivars().state.borrow_mut();
        let gm = self.grid_metrics(&st);
        let scale = st.backing_scale;
        let drag_size = gm.icon_size * tile_layer::motion::DRAG_LIFT_SCALE;

        let floating = match source {
            DragSource::MainGrid {
                item: GridItem::App { path },
                ..
            }
            | DragSource::MainIntoOpenFolder { app_path: path, .. }
            | DragSource::FolderApp { app_path: path, .. } => {
                let icon_cg = st.icon_cache.cgimage_for_app(path, drag_size * scale);
                tile_layer::build_drag_preview_layer(drag_size, icon_cg.as_ref(), None, scale)
            }
            DragSource::MainGrid {
                item: GridItem::Folder(folder),
                ..
            } => {
                let minis: Vec<_> = folder
                    .apps
                    .iter()
                    .take(9)
                    .filter_map(|p| st.icon_cache.cgimage_for_app(p, 64.0))
                    .collect();
                tile_layer::build_drag_preview_layer(drag_size, None, Some(&minis), scale)
            }
        };
        drop(st);

        // Also locate the collapsed source folder on the main grid so its 3×3 mini-icon
        // hides the grabbed app immediately (true global icon uniqueness!).
        let folder_mini_hide = match source {
            DragSource::FolderApp { folder_id, index, .. }
            | DragSource::MainGrid {
                origin: DragOrigin::Folder { folder_id, index },
                ..
            }
            | DragSource::MainIntoOpenFolder {
                origin: DragOrigin::Folder { folder_id, index },
                ..
            } => {
                let st = self.ivars().state.borrow();
                Self::find_folder_grid_slot(&st, folder_id).map(|(fp, fi)| (fp, fi, *index))
            }
            _ => None,
        };

        let mut layers_opt = self.ivars().layers.borrow_mut();
        let Some(ref mut layers) = *layers_opt else {
            return;
        };
        let Some(drag_root) = layers.drag_host_view.layer() else {
            return;
        };

        CATransaction::begin();
        CATransaction::setDisableActions(true);
        floating.setPosition(pt);
        drag_root.addSublayer(&floating);
        layers.drag_floating_layer = Some(floating);

        match source {
            DragSource::MainGrid {
                origin: DragOrigin::MainGrid { page, index },
                ..
            }
            | DragSource::MainIntoOpenFolder {
                origin: DragOrigin::MainGrid { page, index },
                ..
            } => {
                if let Some(node) = layers.main_tiles.get(*page).and_then(|p| p.get(*index)) {
                    node.set_hidden_for_drag(true);
                }
            }
            DragSource::FolderApp { index, .. }
            | DragSource::MainGrid {
                origin: DragOrigin::Folder { index, .. },
                ..
            }
            | DragSource::MainIntoOpenFolder {
                origin: DragOrigin::Folder { index, .. },
                ..
            } => {
                if let Some(node) = layers.folder_tiles.get(*index) {
                    node.set_hidden_for_drag(true);
                }
            }
        }
        if let Some((fp, fi, mini_idx)) = folder_mini_hide
            && let Some(node) = layers.main_tiles.get(fp).and_then(|p| p.get(fi)) {
                node.set_mini_icon_hidden(mini_idx, true);
            }
        CATransaction::commit();
    }

    fn update_drag_visual(&self, pt: CGPoint, intent: Option<&DropIntent>) {
        let (gm, fm_opt, prev_merge, prev_reflow, prev_freflow, scale, drag_src, open_fid, per_page) = {
            let st = self.ivars().state.borrow();
            (
                self.grid_metrics(&st),
                self.folder_overlay_metrics_for_state(&st),
                st.prev_merge_target,
                st.prev_reflow_slot,
                st.prev_folder_reflow,
                st.backing_scale,
                st.drag.as_ref().map(|d| d.source.clone()),
                st.open_folder_id.clone(),
                st.settings.per_page(),
            )
        };
        let new_merge = match intent {
            Some(DropIntent::MergeIntoFolder { page, target_index }) => Some((*page, *target_index)),
            _ => None,
        };
        let new_reflow = match intent {
            Some(DropIntent::ReorderMain { page, insert_index }) => {
                let land = match &drag_src {
                    Some(DragSource::MainGrid {
                        origin: DragOrigin::MainGrid { page: sp, index: si },
                        ..
                    }) if *sp == *page => {
                        if *insert_index > *si {
                            insert_index.saturating_sub(1)
                        } else {
                            *insert_index
                        }
                    }
                    _ => *insert_index,
                }
                .min(per_page.saturating_sub(1));
                Some((*page, land))
            }
            _ => None,
        };
        let same_folder_src = drag_src
            .as_ref()
            .and_then(|s| s.same_open_folder_index(open_fid.as_deref()));
        let new_freflow = match intent {
            Some(DropIntent::ReorderFolder { insert_index }) => {
                let land = match same_folder_src {
                    Some(si) => {
                        if *insert_index > si {
                            insert_index.saturating_sub(1)
                        } else {
                            *insert_index
                        }
                    }
                    None => *insert_index,
                };
                Some(land)
            }
            _ => None,
        };

        {
            let mut st = self.ivars().state.borrow_mut();
            st.prev_merge_target = new_merge;
            st.prev_reflow_slot = new_reflow;
            st.prev_folder_reflow = new_freflow;
        }

        let mut layers_opt = self.ivars().layers.borrow_mut();
        let Some(ref mut layers) = *layers_opt else {
            return;
        };
        let Some(drag_root) = layers.drag_host_view.layer() else {
            return;
        };

        // 1. Instant 120Hz cursor tracking (zero lag!)
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        if let Some(ref floating) = layers.drag_floating_layer {
            floating.setPosition(pt);
        }

        // Hint badge when pulling an app outside folder panel
        let show_pull = matches!(intent, Some(DropIntent::PullOutOfFolder));
        if show_pull {
            let hint_text = match &drag_src {
                Some(DragSource::MainIntoOpenFolder { .. }) => {
                    i18n::t("返回桌面网格", "Back to Grid")
                }
                _ => i18n::t("移出至桌面网格", "Move Out to Grid"),
            };
            let hint_rect = CGRect::new(
                CGPoint::new(pt.x - 66.0, pt.y + gm.icon_size * 0.62),
                CGSize::new(132.0, 22.0),
            );
            if let Some(ref hint) = layers.drag_hint_layer {
                hint.setFrame(hint_rect);
                hint.setHidden(false);
            } else {
                let badge = CALayer::layer();
                badge.setFrame(hint_rect);
                badge.setCornerRadius(11.0);
                badge.setCornerCurve(unsafe { kCACornerCurveContinuous });
                badge.setBackgroundColor(Some(&tile_layer::rgba_cgcolor(0.08, 0.10, 0.15, 0.80)));
                let lbl = tile_layer::make_label_layer(
                    hint_text,
                    CGRect::new(CGPoint::new(0.0, 2.0), CGSize::new(132.0, 18.0)),
                    11.5,
                    LabelWeight::Medium,
                    scale,
                );
                badge.addSublayer(&lbl);
                drag_root.addSublayer(&badge);
                layers.drag_hint_layer = Some(badge);
            }
        } else if let Some(ref hint) = layers.drag_hint_layer {
            hint.setHidden(true);
        }
        CATransaction::commit();

        // 2. Smooth 0.20s GPU animations ONLY when merge/reflow target actually changes!
        if prev_merge != new_merge || prev_reflow != new_reflow || prev_freflow != new_freflow {
            CATransaction::begin();
            CATransaction::setAnimationDuration(0.20);
            let timing =
                CAMediaTimingFunction::functionWithName(unsafe { kCAMediaTimingFunctionEaseOut });
            CATransaction::setAnimationTimingFunction(Some(&timing));

            if prev_merge != new_merge {
                if let Some((op, oi)) = prev_merge
                    && let Some(node) = layers.main_tiles.get(op).and_then(|p| p.get(oi)) {
                        node.set_merge_target(false);
                    }
                if let Some((np, ni)) = new_merge
                    && let Some(node) = layers.main_tiles.get(np).and_then(|p| p.get(ni)) {
                        node.set_merge_target(true);
                    }
            }

            if let Some((old_p, _)) = prev_reflow
                && new_reflow.is_none_or(|(np, _)| np != old_p)
                    && let Some(page_nodes) = layers.main_tiles.get(old_p) {
                        for node in page_nodes {
                            node.set_drag_shift(0.0, 0.0, true);
                        }
                    }

            if let Some((dst_page, land_slot)) = new_reflow {
                if let Some(page_nodes) = layers.main_tiles.get(dst_page) {
                    let same_page_src = match &drag_src {
                        Some(DragSource::MainGrid {
                            origin: DragOrigin::MainGrid { page: sp, index: si },
                            ..
                        }) if *sp == dst_page => Some(*si),
                        _ => None,
                    };
                    for (i, node) in page_nodes.iter().enumerate() {
                        if same_page_src == Some(i) {
                            continue;
                        }
                        let vis_slot = if let Some(si) = same_page_src {
                            let compacted = if i > si { i - 1 } else { i };
                            if compacted >= land_slot {
                                (compacted + 1).min(per_page.saturating_sub(1))
                            } else {
                                compacted
                            }
                        } else if i >= land_slot {
                            (i + 1).min(per_page.saturating_sub(1))
                        } else {
                            i
                        };
                        let orig = Self::cell_rect(&gm, i);
                        let dest = Self::cell_rect(&gm, vis_slot);
                        node.set_drag_shift(
                            dest.origin.x - orig.origin.x,
                            dest.origin.y - orig.origin.y,
                            true,
                        );
                    }
                }

                let cell = Self::cell_rect(&gm, land_slot);
                let (icon_y_local, _, _, _) = tile_layer::tile_vertical_layout(cell.size.height, gm.icon_size);
                let plate_size = gm.icon_size * 0.88;
                let plate_x = cell.origin.x + (cell.size.width - plate_size) * 0.5;
                let plate_y = cell.origin.y + icon_y_local + (gm.icon_size - plate_size) * 0.5;
                layers.insertion_bar_layer.setFrame(CGRect::new(
                    CGPoint::new(plate_x, plate_y),
                    CGSize::new(plate_size, plate_size),
                ));
                layers.insertion_bar_layer.setCornerRadius(plate_size * 0.225);
                layers.insertion_bar_layer.setHidden(false);
            } else {
                layers.insertion_bar_layer.setHidden(true);
            }

            // 3. Live iOS Reflow + Centered Drop Squircle INSIDE Open Folder Panel (1-to-1 scroll layer)!
            if let (Some(land_idx), Some(fm)) = (new_freflow, fm_opt) {
                let fcell = |slot: usize| -> CGPoint {
                    let c = slot % fm.cols;
                    let r = slot / fm.cols;
                    CGPoint::new(
                        (fm.grid_rect.origin.x - fm.panel_rect.origin.x) + c as f64 * fm.cell_w,
                        (fm.grid_rect.origin.y - fm.panel_rect.origin.y) + r as f64 * fm.cell_h,
                    )
                };

                for (i, node) in layers.folder_tiles.iter().enumerate() {
                    if same_folder_src == Some(i) {
                        continue;
                    }
                    let vis_slot = if let Some(si) = same_folder_src {
                        let compacted = if i > si { i - 1 } else { i };
                        if compacted >= land_idx {
                            compacted + 1
                        } else {
                            compacted
                        }
                    } else if i >= land_idx {
                        i + 1
                    } else {
                        i
                    };
                    let orig = fcell(i);
                    let dest = fcell(vis_slot);
                    node.set_drag_shift(dest.x - orig.x, dest.y - orig.y, true);
                }

                // Perfectly centered frosted drop squircle inside the folder scroll layer!
                let lp = fcell(land_idx);
                let (icon_y_local, _, _, _) = tile_layer::tile_vertical_layout(fm.cell_h, fm.icon_size);
                let plate_size = fm.icon_size * 0.88;
                let plate_x = lp.x + (fm.cell_w - plate_size) * 0.5;
                let plate_y = lp.y + icon_y_local + (fm.icon_size - plate_size) * 0.5;
                layers.folder_drop_slot_layer.setFrame(CGRect::new(
                    CGPoint::new(plate_x, plate_y),
                    CGSize::new(plate_size, plate_size),
                ));
                layers
                    .folder_drop_slot_layer
                    .setCornerRadius(plate_size * 0.225);
                layers.folder_drop_slot_layer.setHidden(false);
            } else {
                for node in &layers.folder_tiles {
                    node.set_drag_shift(0.0, 0.0, true);
                }
                layers.folder_drop_slot_layer.setHidden(true);
            }

            CATransaction::commit();
        }
    }

    fn clear_drag_visual_taking_ghost(&self, source: &DragSource) -> Option<Retained<CALayer>> {
        let (prev_merge, prev_reflow, folder_mini_restore) = {
            let mut st = self.ivars().state.borrow_mut();
            st.prev_folder_reflow = None;
            let restore = match source {
                DragSource::FolderApp { folder_id, index, .. }
                | DragSource::MainGrid {
                    origin: DragOrigin::Folder { folder_id, index },
                    ..
                }
                | DragSource::MainIntoOpenFolder {
                    origin: DragOrigin::Folder { folder_id, index },
                    ..
                } => Self::find_folder_grid_slot(&st, folder_id).map(|(fp, fi)| (fp, fi, *index)),
                _ => None,
            };
            (st.prev_merge_target.take(), st.prev_reflow_slot.take(), restore)
        };
        let mut layers_opt = self.ivars().layers.borrow_mut();
        let layers = (*layers_opt).as_mut()?;

        CATransaction::begin();
        CATransaction::setDisableActions(true);
        let floating = layers.drag_floating_layer.take();
        if let Some(h) = layers.drag_hint_layer.take() {
            h.removeFromSuperlayer();
        }
        layers.insertion_bar_layer.setHidden(true);
        layers.folder_drop_slot_layer.setHidden(true);
        if let Some((op, oi)) = prev_merge
            && let Some(node) = layers.main_tiles.get(op).and_then(|p| p.get(oi)) {
                node.set_merge_target(false);
            }
        if let Some((rp, _)) = prev_reflow
            && let Some(page_nodes) = layers.main_tiles.get(rp) {
                for node in page_nodes {
                    node.set_drag_shift(0.0, 0.0, false);
                }
            }
        for node in &layers.folder_tiles {
            node.set_drag_shift(0.0, 0.0, false);
        }
        match source {
            DragSource::MainGrid {
                origin: DragOrigin::MainGrid { page, index },
                ..
            }
            | DragSource::MainIntoOpenFolder {
                origin: DragOrigin::MainGrid { page, index },
                ..
            } => {
                if let Some(node) = layers.main_tiles.get(*page).and_then(|p| p.get(*index)) {
                    node.set_hidden_for_drag(false);
                }
            }
            DragSource::FolderApp { index, .. }
            | DragSource::MainGrid {
                origin: DragOrigin::Folder { index, .. },
                ..
            }
            | DragSource::MainIntoOpenFolder {
                origin: DragOrigin::Folder { index, .. },
                ..
            } => {
                if let Some(node) = layers.folder_tiles.get(*index) {
                    node.set_hidden_for_drag(false);
                }
            }
        }
        if let Some((fp, fi, mini_idx)) = folder_mini_restore
            && let Some(node) = layers.main_tiles.get(fp).and_then(|p| p.get(fi)) {
                node.set_mini_icon_hidden(mini_idx, false);
            }
        CATransaction::commit();
        floating
    }

    fn grid_item_key(item: &GridItem) -> String {
        match item {
            GridItem::App { path } => format!("a:{path}"),
            GridItem::Folder(f) => format!("f:{}", f.id),
        }
    }

    /// Snapshots live onscreen GPU positions of every tile on the active page (sampling
    /// `presentationLayer` so in-flight reflows transition seamlessly with zero snap-back).
    fn capture_main_tile_positions(&self) -> (usize, HashMap<String, (CGPoint, Option<CGPoint>)>) {
        let mut out = HashMap::new();
        let st = self.ivars().state.borrow();
        let page = st.current_page;
        let Some(items) = st.layout.pages.get(page) else {
            return (page, out);
        };
        let layers_opt = self.ivars().layers.borrow();
        let Some(ref layers) = *layers_opt else {
            return (page, out);
        };
        let Some(nodes) = layers.main_tiles.get(page) else {
            return (page, out);
        };
        for (item, node) in items.iter().zip(nodes.iter()) {
            let root_pos = tile_layer::live_layer_position(&node.root);
            let glass_pos = node
                .glass_view
                .as_ref()
                .and_then(|gv| gv.layer())
                .map(|l| tile_layer::live_layer_position(&l));
            out.insert(Self::grid_item_key(item), (root_pos, glass_pos));
        }
        (page, out)
    }

    /// Snapshots live onscreen GPU positions of every tile inside the currently open folder.
    fn capture_folder_tile_positions(&self) -> HashMap<String, CGPoint> {
        let mut out = HashMap::new();
        let st = self.ivars().state.borrow();
        let Some(ref fid) = st.open_folder_id else {
            return out;
        };
        let Some(folder) = st.layout.find_folder(fid) else {
            return out;
        };
        let layers_opt = self.ivars().layers.borrow();
        let Some(ref layers) = *layers_opt else {
            return out;
        };
        for (path, node) in folder.apps.iter().zip(layers.folder_tiles.iter()) {
            out.insert(path.clone(), tile_layer::live_layer_position(&node.root));
        }
        out
    }

    /// Applies pure-GPU FLIP reflow, drag-landing glide, folder absorb bounce, and bloom-in
    /// animations to the freshly rebuilt active main-grid page.
    fn apply_main_flip_animations(
        &self,
        prev_page: usize,
        prev: &HashMap<String, (CGPoint, Option<CGPoint>)>,
        landed_key: Option<(&str, CGPoint)>,
        absorb_folder_id: Option<&str>,
        pop_new: bool,
    ) {
        let st = self.ivars().state.borrow();
        let page = st.current_page;
        if page != prev_page {
            return;
        }
        let Some(items) = st.layout.pages.get(page) else {
            return;
        };
        let gm = self.grid_metrics(&st);
        let page_w = self.bounds().size.width;
        let layers_opt = self.ivars().layers.borrow();
        let Some(ref layers) = *layers_opt else {
            return;
        };
        let Some(nodes) = layers.main_tiles.get(page) else {
            return;
        };

        for (idx, (item, node)) in items.iter().zip(nodes.iter()).enumerate() {
            let key = Self::grid_item_key(item);
            if let Some((lk, drop_pt)) = landed_key
                && lk == key {
                    let cell = Self::cell_rect(&gm, idx);
                    let icon_rect = Self::icon_rect_in_cell(cell, gm.icon_size);
                    let icon_cx = icon_rect.origin.x + icon_rect.size.width * 0.5;
                    let icon_cy = icon_rect.origin.y + icon_rect.size.height * 0.5;
                    let dx = drop_pt.x - icon_cx;
                    let dy = drop_pt.y - icon_cy;
                    let from_root =
                        CGPoint::new(node.root_base_pos.x + dx, node.root_base_pos.y + dy);
                    let from_glass = node.glass_base_pos.map(|gb| {
                        CGPoint::new(gb.x + dx + (page as f64 - st.scroll_offset) * page_w, gb.y + dy)
                    });
                    node.animate_flip_from(from_root, from_glass, tile_layer::motion::DUR_REFLOW);
                    node.animate_land_scale(
                        tile_layer::motion::DRAG_LIFT_SCALE,
                        tile_layer::motion::DUR_REFLOW,
                    );
                    continue;
                }
            if let Some(afid) = absorb_folder_id
                && matches!(item, GridItem::Folder(f) if f.id == afid) {
                    if let Some((old_root, old_glass)) = prev.get(&key) {
                        node.animate_flip_from(*old_root, *old_glass, tile_layer::motion::DUR_REFLOW);
                    }
                    node.animate_absorb_settle();
                    continue;
                }
            if let Some((old_root, old_glass)) = prev.get(&key) {
                node.animate_flip_from(*old_root, *old_glass, tile_layer::motion::DUR_REFLOW);
            } else if pop_new {
                node.animate_pop_in();
            }
        }
    }

    /// Applies pure-GPU FLIP reflow and drag-landing glide inside the expanded folder panel.
    fn apply_folder_flip_animations(
        &self,
        prev: &HashMap<String, CGPoint>,
        landed_app: Option<(&str, CGPoint)>,
        pop_new: bool,
    ) {
        let st = self.ivars().state.borrow();
        let Some(ref fid) = st.open_folder_id else {
            return;
        };
        let Some(folder) = st.layout.find_folder(fid) else {
            return;
        };
        let Some(fm) = self.folder_overlay_metrics_for_state(&st) else {
            return;
        };
        let layers_opt = self.ivars().layers.borrow();
        let Some(ref layers) = *layers_opt else {
            return;
        };
        for (idx, (path, node)) in folder.apps.iter().zip(layers.folder_tiles.iter()).enumerate() {
            if let Some((lp, drop_pt)) = landed_app
                && lp == path {
                    let col = idx % fm.cols;
                    let row = idx / fm.cols;
                    let cell = CGRect::new(
                        CGPoint::new(
                            fm.grid_rect.origin.x + col as f64 * fm.cell_w,
                            fm.grid_rect.origin.y + row as f64 * fm.cell_h - st.folder_scroll_y,
                        ),
                        CGSize::new(fm.cell_w, fm.cell_h),
                    );
                    let icon_rect = Self::icon_rect_in_cell(cell, fm.icon_size);
                    let dx = drop_pt.x - (icon_rect.origin.x + icon_rect.size.width * 0.5);
                    let dy = drop_pt.y - (icon_rect.origin.y + icon_rect.size.height * 0.5);
                    let from_root =
                        CGPoint::new(node.root_base_pos.x + dx, node.root_base_pos.y + dy);
                    node.animate_flip_from(from_root, None, tile_layer::motion::DUR_REFLOW);
                    node.animate_land_scale(
                        tile_layer::motion::DRAG_LIFT_SCALE,
                        tile_layer::motion::DUR_REFLOW,
                    );
                    continue;
                }
            if let Some(old_pos) = prev.get(path) {
                node.animate_flip_from(*old_pos, None, tile_layer::motion::DUR_REFLOW);
            } else if pop_new {
                node.animate_pop_in();
            }
        }
    }

    fn schedule_remove_ghost(ghost: Retained<CALayer>, delay_secs: f64) {
        let block = RcBlock::new(move |_timer: std::ptr::NonNull<NSTimer>| {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            ghost.removeFromSuperlayer();
            CATransaction::commit();
        });
        let timer = unsafe {
            NSTimer::scheduledTimerWithTimeInterval_repeats_block(delay_secs, false, &block)
        };
        unsafe {
            NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
        }
    }

    /// Spawns a native macOS shrink-and-dissolve vanish animation at the exact onscreen position
    /// of `path` right before removing/uninstalling/hiding it so it gracefully poofs away while
    /// neighboring icons smoothly FLIP-glide into the vacated slot.
    pub fn spawn_vanish_ghost_for_app(&self, path: &str) {
        let info = {
            let mut st = self.ivars().state.borrow_mut();
            let scale = st.backing_scale.max(1.0);
            let mut found: Option<(CGPoint, f64)> = None;

            if st.open_folder_id.is_some() && st.folder_target_anim > 0.5 {
                if let (Some(fid), Some(fm)) = (
                    st.open_folder_id.clone(),
                    self.folder_overlay_metrics_for_state(&st),
                )
                    && let Some(idx) = st
                        .layout
                        .find_folder(&fid)
                        .and_then(|f| f.apps.iter().position(|p| p == path))
                    {
                        let col = idx % fm.cols;
                        let row = idx / fm.cols;
                        let cell = CGRect::new(
                            CGPoint::new(
                                fm.grid_rect.origin.x + col as f64 * fm.cell_w,
                                fm.grid_rect.origin.y + row as f64 * fm.cell_h - st.folder_scroll_y,
                            ),
                            CGSize::new(fm.cell_w, fm.cell_h),
                        );
                        let ir = Self::icon_rect_in_cell(cell, fm.icon_size);
                        found = Some((
                            CGPoint::new(
                                ir.origin.x + ir.size.width * 0.5,
                                ir.origin.y + ir.size.height * 0.5,
                            ),
                            fm.icon_size,
                        ));
                    }
            } else if !st.search_query.trim().is_empty() {
                if let Some(idx) = st.search_results.iter().position(|p| p == path) {
                    let gm = self.grid_metrics(&st);
                    let cell = Self::cell_rect(&gm, idx);
                    let ir = Self::icon_rect_in_cell(cell, gm.icon_size);
                    found = Some((
                        CGPoint::new(
                            ir.origin.x + ir.size.width * 0.5,
                            ir.origin.y + ir.size.height * 0.5,
                        ),
                        gm.icon_size,
                    ));
                }
            } else {
                let page = st.current_page;
                let gm = self.grid_metrics(&st);
                let page_w = self.bounds().size.width;
                if let Some(idx) = st.layout.pages.get(page).and_then(|items| {
                    items
                        .iter()
                        .position(|it| matches!(it, GridItem::App { path: p } if p == path))
                }) {
                    let mut cell = Self::cell_rect(&gm, idx);
                    cell.origin.x += (page as f64 - st.scroll_offset) * page_w;
                    let ir = Self::icon_rect_in_cell(cell, gm.icon_size);
                    found = Some((
                        CGPoint::new(
                            ir.origin.x + ir.size.width * 0.5,
                            ir.origin.y + ir.size.height * 0.5,
                        ),
                        gm.icon_size,
                    ));
                }
            }

            found.and_then(|(center, icon_size)| {
                let cg = st.icon_cache.cgimage_for_app(path, icon_size * scale)?;
                Some((center, icon_size, cg, scale))
            })
        };

        let Some((center, icon_size, cg, scale)) = info else {
            return;
        };

        let ghost = tile_layer::build_drag_preview_layer(icon_size, Some(&cg), None, scale);
        if let Some(ref layers) = *self.ivars().layers.borrow()
            && let Some(dl) = layers.drag_host_view.layer() {
                CATransaction::begin();
                CATransaction::setDisableActions(true);
                dl.addSublayer(&ghost);
                tile_layer::animate_ghost_layer(
                    &ghost,
                    center,
                    center,
                    1.0,
                    tile_layer::motion::VANISH_SCALE,
                    1.0,
                    0.0,
                    tile_layer::motion::DUR_EXIT,
                );
                CATransaction::commit();
                Self::schedule_remove_ghost(ghost, tile_layer::motion::DUR_EXIT + 0.05);
            }
    }

    fn find_folder_grid_slot(st: &ViewState, folder_id: &str) -> Option<(usize, usize)> {
        for (p_idx, page) in st.layout.pages.iter().enumerate() {
            for (i_idx, item) in page.iter().enumerate() {
                if matches!(item, GridItem::Folder(f) if f.id == folder_id) {
                    return Some((p_idx, i_idx));
                }
            }
        }
        None
    }

    // ---- Proportions & Layout Geometry (Balanced across 13" MacBook to 27" 5K & 6x4..8x6) ----

    fn search_pill_rect(&self) -> CGRect {
        let b = self.bounds();
        let w = (b.size.width * 0.125)
            .clamp(240.0, 304.0)
            .min((b.size.width - 80.0).max(160.0));
        let h = 34.0;
        // Comfortable vertical breathing space from top edge (safely clears MacBook notches & feels balanced on 5K)
        let y = (b.size.height * 0.045).clamp(44.0, 68.0);
        CGRect::new(CGPoint::new((b.size.width - w) * 0.5, y), CGSize::new(w, h))
    }

    fn search_right_btn_rect(&self, pill: CGRect) -> CGRect {
        CGRect::new(
            CGPoint::new(pill.origin.x + pill.size.width - 30.0, pill.origin.y + 5.0),
            CGSize::new(24.0, 24.0),
        )
    }

    fn grid_metrics(&self, st: &ViewState) -> GridMetrics {
        let b = self.bounds();
        let cols = st.settings.cols.clamp(5, 9);
        let rows = st.settings.rows.clamp(4, 7);

        // Density-adaptive horizontal margins so 6x4 never feels sparse and 8x6 never feels cramped.
        let side_ratio = match cols {
            0..=6 => 0.165,
            7 => 0.145,
            _ => 0.115,
        };
        let side = (b.size.width * side_ratio).max(52.0);

        // Anchor grid cleanly below the lowered search pill with generous proportional breathing space.
        let pill = self.search_pill_rect();
        let top = pill.origin.y + pill.size.height + (b.size.height * 0.036).clamp(28.0, 56.0);
        let bottom = (b.size.height * 0.115).clamp(88.0, 168.0);

        let grid_w = (b.size.width - side * 2.0).max(320.0);
        let grid_h = (b.size.height - top - bottom).max(240.0);
        let cell_w = grid_w / cols as f64;
        let cell_h = grid_h / rows as f64;

        // Rational icon sizing based on net space after reserving label height (~32pt):
        // guarantees zero label/icon overlap and harmonious scale across 6x4, 7x5, 8x5, and 8x6!
        let avail_h = (cell_h - 32.0).max(46.0);
        let avail_w = (cell_w - 20.0).max(46.0);
        let fill_ratio = if cols <= 6 && rows <= 4 {
            0.60
        } else if cols <= 7 && rows <= 5 {
            0.57
        } else {
            0.56
        };
        let max_icon = if cols <= 6 && rows <= 4 {
            124.0
        } else if cols <= 7 && rows <= 5 {
            110.0
        } else if rows <= 5 {
            102.0
        } else {
            92.0
        };
        let icon_size = (avail_w.min(avail_h) * fill_ratio)
            .clamp(52.0, max_icon)
            .round();
        let cell_w = cell_w.floor().max(48.0);
        let cell_h = cell_h.floor().max(56.0);
        let grid_w_exact = cell_w * cols as f64;
        let grid_h_exact = cell_h * rows as f64;
        let side_exact = ((b.size.width - grid_w_exact) * 0.5).round();
        let top_exact = (top + (grid_h - grid_h_exact) * 0.5).round();

        GridMetrics {
            grid_rect: CGRect::new(
                CGPoint::new(side_exact, top_exact),
                CGSize::new(grid_w_exact, grid_h_exact),
            ),
            cell_w,
            cell_h,
            icon_size,
            cols,
            rows,
        }
    }

    fn cell_rect(m: &GridMetrics, index: usize) -> CGRect {
        let col = index % m.cols;
        let row = index / m.cols;
        CGRect::new(
            CGPoint::new(
                m.grid_rect.origin.x + col as f64 * m.cell_w,
                m.grid_rect.origin.y + row as f64 * m.cell_h,
            ),
            CGSize::new(m.cell_w, m.cell_h),
        )
    }

    fn icon_rect_in_cell(cell: CGRect, icon_size: f64) -> CGRect {
        let (icon_y_local, _, _, _) = tile_layer::tile_vertical_layout(cell.size.height, icon_size);
        let ix = cell.origin.x + (cell.size.width - icon_size) * 0.5;
        let iy = cell.origin.y + icon_y_local;
        CGRect::new(CGPoint::new(ix, iy), CGSize::new(icon_size, icon_size))
    }

    fn page_dot_rects(&self, page_count: usize) -> Vec<CGRect> {
        let b = self.bounds();
        if page_count <= 1 {
            return Vec::new();
        }
        let dot_size = 8.0;
        let spacing = 14.0;
        let total_w = page_count as f64 * dot_size + (page_count - 1) as f64 * spacing;
        let start_x = (b.size.width - total_w) * 0.5;
        // Keep page dots comfortably above the visible macOS Dock at bottom!
        let y = b.size.height - (b.size.height * 0.075).clamp(78.0, 118.0);
        (0..page_count)
            .map(|i| {
                CGRect::new(
                    CGPoint::new(start_x + i as f64 * (dot_size + spacing), y),
                    CGSize::new(dot_size, dot_size),
                )
            })
            .collect()
    }

    fn folder_overlay_metrics(&self) -> Option<FolderOverlayMetrics> {
        let st = self.ivars().state.borrow();
        self.folder_overlay_metrics_for_state(&st)
    }

    /// LaunchOS-grade adaptive folder panel geometry:
    /// - Width & column count match the main grid (`cols = settings.cols`, e.g. 7 columns)
    /// - Height adapts cleanly to actual rows (`1..=settings.rows`, e.g. 1-row bar for 4 apps,
    ///   full 5-row viewport card for 29–35 apps), with smooth vertical scroll for > 35 apps!
    fn folder_overlay_metrics_for_state(&self, st: &ViewState) -> Option<FolderOverlayMetrics> {
        let b = self.bounds();
        let gm = self.grid_metrics(st);
        let cols = gm.cols.max(4);
        let max_visible_rows = gm.rows.max(3);
        let app_count = st
            .open_folder_id
            .as_ref()
            .and_then(|fid| st.layout.find_folder(fid))
            .map(|f| f.apps.len())
            .unwrap_or(1)
            .max(1);
        let total_rows = app_count.div_ceil(cols).max(1);
        let visible_rows = total_rows.min(max_visible_rows);

        let pill = self.search_pill_rect();
        let title_h = (b.size.height * 0.030).clamp(34.0, 44.0);
        let pill_gap_to_title = (b.size.height * 0.014).clamp(14.0, 22.0);
        let title_gap_to_panel = 14.0;
        // Guarantee folder title & panel ALWAYS stay cleanly below the top search pill with zero overlap.
        let top_clearance =
            pill.origin.y + pill.size.height + pill_gap_to_title + title_h + title_gap_to_panel;
        let bottom_clearance = (b.size.height * 0.090).clamp(84.0, 128.0);
        let max_panel_h = (b.size.height - top_clearance - bottom_clearance).max(240.0);

        let pad_x = (gm.grid_rect.size.width * 0.032).clamp(24.0, 44.0).round();
        let pad_y = (b.size.height * 0.020).clamp(18.0, 28.0).round();
        let panel_w = (gm.grid_rect.size.width + pad_x * 2.0)
            .min((b.size.width - 48.0).max(480.0))
            .round();
        let inner_w = (panel_w - pad_x * 2.0).max(320.0).round();
        let cell_w = (inner_w / cols as f64).floor();
        let grid_w_exact = cell_w * cols as f64;
        let inner_pad_x = ((panel_w - grid_w_exact) * 0.5).round();
        let max_row_h = ((max_panel_h - pad_y * 2.0) / max_visible_rows as f64).floor();
        let cell_h = gm.cell_h.min(max_row_h).max(92.0).round();

        let panel_h = (visible_rows as f64 * cell_h + pad_y * 2.0)
            .min(max_panel_h)
            .round();
        let px = ((b.size.width - panel_w) * 0.5).round();
        let avail_center_y = top_clearance + max_panel_h * 0.5;
        let py = (avail_center_y - panel_h * 0.5).max(top_clearance).round();
        let panel_rect = CGRect::new(CGPoint::new(px, py), CGSize::new(panel_w, panel_h));

        let title_w = (panel_w * 0.60).clamp(240.0, 480.0).round();
        let min_title_y = (pill.origin.y + pill.size.height + pill_gap_to_title).round();
        let title_rect = CGRect::new(
            CGPoint::new(
                ((b.size.width - title_w) * 0.5).round(),
                (py - title_h.round() - title_gap_to_panel).max(min_title_y).round(),
            ),
            CGSize::new(title_w, title_h.round()),
        );

        let grid_rect = CGRect::new(
            CGPoint::new(px + inner_pad_x, py + pad_y),
            CGSize::new(grid_w_exact, visible_rows as f64 * cell_h),
        );
        let avail_h = (cell_h - 32.0).max(46.0);
        let avail_w = (cell_w - 20.0).max(46.0);
        let icon_size = gm.icon_size.min(avail_w.min(avail_h) * 0.62).max(52.0).round();
        let max_scroll_y = ((total_rows as f64 - visible_rows as f64) * cell_h).max(0.0);

        Some(FolderOverlayMetrics {
            panel_rect,
            title_rect,
            grid_rect,
            cols,
            visible_rows,
            total_rows,
            cell_w,
            cell_h,
            icon_size,
            max_scroll_y,
        })
    }

    // ---- Hit Testing ----

    fn hit_test(&self, pt: CGPoint) -> HitTarget {
        let st = self.ivars().state.borrow();
        let b = self.bounds();

        // Only intercept input for folder overlay while logically open (`folder_target_anim > 0.5`),
        // so clicking outside to close makes the main grid IMMEDIATELY clickable with zero lag!
        if st.folder_target_anim > 0.5
            && let Some(ref fid) = st.open_folder_id
                && let (Some(folder), Some(fm)) =
                    (st.layout.find_folder(fid), self.folder_overlay_metrics_for_state(&st))
                {
                    let title_hit_w = (folder.name.chars().count() as f64 * 26.0 + 48.0)
                        .clamp(110.0, fm.title_rect.size.width);
                    let title_hit_rect = CGRect::new(
                        CGPoint::new(
                            fm.title_rect.origin.x + (fm.title_rect.size.width - title_hit_w) * 0.5,
                            fm.title_rect.origin.y - 6.0,
                        ),
                        CGSize::new(title_hit_w, fm.title_rect.size.height + 12.0),
                    );
                    if rect_contains(title_hit_rect, pt) {
                        return HitTarget::FolderTitle;
                    }
                    if rect_contains(fm.panel_rect, pt) {
                        let content_pt = CGPoint::new(pt.x, pt.y + st.folder_scroll_y);
                        if st.jiggle_mode
                            && let Some(ref layers) = *self.ivars().layers.borrow() {
                                for (idx, path) in folder.apps.iter().enumerate() {
                                    if let Some(badge_local) = layers
                                        .folder_tiles
                                        .get(idx)
                                        .and_then(|n| n.delete_badge_rect)
                                    {
                                        let col = idx % fm.cols;
                                        let row = idx / fm.cols;
                                        let bx = fm.grid_rect.origin.x
                                            + col as f64 * fm.cell_w
                                            + badge_local.origin.x;
                                        let by = fm.grid_rect.origin.y
                                            + row as f64 * fm.cell_h
                                            + badge_local.origin.y;
                                        let br = inset_rect(
                                            CGRect::new(CGPoint::new(bx, by), badge_local.size),
                                            -5.0,
                                            -5.0,
                                        );
                                        if rect_contains(br, content_pt) {
                                            return HitTarget::UninstallBadge { path: path.clone() };
                                        }
                                    }
                                }
                            }
                        for idx in 0..folder.apps.len() {
                            let col = idx % fm.cols;
                            let row = idx / fm.cols;
                            let cell = CGRect::new(
                                CGPoint::new(
                                    fm.grid_rect.origin.x + col as f64 * fm.cell_w,
                                    fm.grid_rect.origin.y + row as f64 * fm.cell_h,
                                ),
                                CGSize::new(fm.cell_w, fm.cell_h),
                            );
                            let hit_x_inset = (cell.size.width - fm.icon_size - 24.0).max(10.0) * 0.42;
                            if rect_contains(inset_rect(cell, hit_x_inset, 6.0), content_pt) {
                                return HitTarget::FolderApp(idx);
                            }
                        }
                        return HitTarget::FolderPanelBackground;
                    }
                    return HitTarget::EmptyBackground;
                }

        let pill = self.search_pill_rect();
        if rect_contains(self.search_right_btn_rect(pill), pt) {
            return if st.search_query.is_empty() {
                HitTarget::SearchSettings
            } else {
                HitTarget::SearchClear
            };
        }
        if rect_contains(pill, pt) {
            return HitTarget::SearchBox;
        }

        let gm = self.grid_metrics(&st);

        if !st.search_query.trim().is_empty() {
            let max_show = gm.cols * gm.rows;
            let count = st.search_results.len().min(max_show);
            for idx in 0..count {
                let cell = Self::cell_rect(&gm, idx);
                if rect_contains(inset_rect(cell, 10.0, 6.0), pt) {
                    return HitTarget::SearchResult(idx);
                }
            }
            return HitTarget::EmptyBackground;
        }

        let page_count = st.layout.pages.len();
        for (pi, dr) in self.page_dot_rects(page_count).into_iter().enumerate() {
            if rect_contains(inset_rect(dr, -7.0, -7.0), pt) {
                return HitTarget::PageDot(pi);
            }
        }

        let page = st.current_page;
        if let Some(items) = st.layout.pages.get(page) {
            let shift = (page as f64 - st.scroll_offset) * b.size.width;
            // In jiggle mode, check uninstall `×` badges first so clicking `×` never gets eaten by tile hit box
            if st.jiggle_mode
                && let Some(ref layers) = *self.ivars().layers.borrow() {
                    for (idx, item) in items.iter().enumerate() {
                        if let GridItem::App { path } = item
                            && let Some(badge_local) = layers
                                .main_tiles
                                .get(page)
                                .and_then(|pg| pg.get(idx))
                                .and_then(|n| n.delete_badge_rect)
                            {
                                let mut cell = Self::cell_rect(&gm, idx);
                                cell.origin.x += shift;
                                let br = inset_rect(
                                    CGRect::new(
                                        CGPoint::new(
                                            cell.origin.x + badge_local.origin.x,
                                            cell.origin.y + badge_local.origin.y,
                                        ),
                                        badge_local.size,
                                    ),
                                    -5.0,
                                    -5.0,
                                );
                                if rect_contains(br, pt) {
                                    return HitTarget::UninstallBadge { path: path.clone() };
                                }
                            }
                    }
                }
            for (idx, item) in items.iter().enumerate() {
                let mut cell = Self::cell_rect(&gm, idx);
                cell.origin.x += shift;
                // Clicking directly on a collapsed folder's title label on the main grid
                // triggers inline rename right there without opening the folder!
                if let GridItem::Folder(folder) = item {
                    let (_, label_y, label_h, _) =
                        tile_layer::tile_vertical_layout(cell.size.height, gm.icon_size);
                    let max_lbl_w = (cell.size.width - 16.0).min(gm.icon_size + 36.0).max(56.0);
                    let est_lbl_w = (folder.name.chars().count() as f64 * 15.0 + 24.0)
                        .clamp(52.0, max_lbl_w);
                    let label_rect = CGRect::new(
                        CGPoint::new(
                            cell.origin.x + (cell.size.width - est_lbl_w) * 0.5,
                            cell.origin.y + label_y - 2.0,
                        ),
                        CGSize::new(est_lbl_w, label_h + 6.0),
                    );
                    if rect_contains(label_rect, pt) {
                        return HitTarget::GridFolderLabel { page, index: idx };
                    }
                }
                let hit_box = inset_rect(cell, (cell.size.width - gm.icon_size - 24.0).max(8.0) * 0.4, 6.0);
                if rect_contains(hit_box, pt) {
                    return HitTarget::GridCell { page, index: idx };
                }
            }
        }

        HitTarget::EmptyBackground
    }

    // ---- Interaction Handlers ----

    pub fn handle_blank_click(&self) {
        if self.ivars().state.borrow().settings_open {
            self.emit(LaunchpadAction::CloseSettings);
            return;
        }
        if self.ivars().state.borrow().editing_folder_title {
            self.commit_folder_title_edit();
            self.ivars().state.borrow_mut().just_ended_rename_at = None;
            return;
        }
        {
            let mut st = self.ivars().state.borrow_mut();
            if st
                .just_ended_rename_at
                .take()
                .is_some_and(|t| t.elapsed().as_millis() < 200)
            {
                return;
            }
        }
        self.handle_click(HitTarget::EmptyBackground);
    }

    pub fn set_can_undo_optimize(&self, can_undo: bool) {
        self.ivars().state.borrow_mut().can_undo_optimize = can_undo;
    }

    /// Returns `true` while the user is actively dragging a tile or renaming a folder so
    /// background filesystem sync never interrupts an in-progress interaction.
    pub fn is_busy_interacting(&self) -> bool {
        let st = self.ivars().state.borrow();
        st.drag.is_some() || st.rename_target.is_some()
    }

    /// Clears cached app icon textures (used on manual Refresh so updated app icons reload).
    pub fn clear_icon_cache(&self) {
        self.ivars().state.borrow_mut().icon_cache.clear();
    }

    fn handle_click(&self, hit: HitTarget) {
        let jiggle = self.ivars().state.borrow().jiggle_mode;
        match hit {
            HitTarget::EmptyBackground => {
                let (folder_open, has_search) = {
                    let st = self.ivars().state.borrow();
                    (
                        st.open_folder_id.is_some() && st.folder_target_anim > 0.5,
                        !st.search_query.trim().is_empty(),
                    )
                };
                if folder_open {
                    self.close_folder();
                } else if jiggle {
                    self.set_jiggle_mode(false);
                } else if has_search {
                    self.clear_search();
                } else {
                    self.emit(LaunchpadAction::Dismiss);
                }
            }
            HitTarget::FolderPanelBackground => {
                if jiggle {
                    self.set_jiggle_mode(false);
                }
            }
            HitTarget::PageDot(p) => self.go_to_page(p),
            HitTarget::SearchResult(idx) => {
                if jiggle {
                    return;
                }
                let path = self.ivars().state.borrow().search_results.get(idx).cloned();
                if let Some(path) = path {
                    self.launch_and_dismiss(path);
                }
            }
            HitTarget::FolderApp(idx) => {
                if jiggle {
                    return;
                }
                let path = {
                    let st = self.ivars().state.borrow();
                    st.open_folder_id
                        .as_ref()
                        .and_then(|fid| st.layout.find_folder(fid))
                        .and_then(|f| f.apps.get(idx))
                        .cloned()
                };
                if let Some(p) = path {
                    self.launch_and_dismiss(p);
                }
            }
            HitTarget::GridCell { page, index } => {
                let item = self
                    .ivars()
                    .state
                    .borrow()
                    .layout
                    .pages
                    .get(page)
                    .and_then(|p| p.get(index))
                    .cloned();
                match item {
                    Some(GridItem::App { path }) => {
                        if !jiggle {
                            self.launch_and_dismiss(path);
                        }
                    }
                    Some(GridItem::Folder(f)) => self.open_folder(f.id),
                    None => {}
                }
            }
            _ => {}
        }
    }

    fn launch_and_dismiss(&self, path: String) {
        // Dismiss Pano FIRST so level-19/26 windows yield immediately, then launch asynchronously
        // so Gatekeeper/quarantine prompts never trap or deadlock behind Pano.
        self.emit(LaunchpadAction::Dismiss);
        self.emit(LaunchpadAction::LaunchApp(path));
    }

    fn find_folder_plate_rect(&self, st: &ViewState, folder_id: &str) -> Option<CGRect> {
        let gm = self.grid_metrics(st);
        let page_w = self.bounds().size.width;
        for (p_idx, page) in st.layout.pages.iter().enumerate() {
            for (i_idx, item) in page.iter().enumerate() {
                if let GridItem::Folder(f) = item
                    && f.id == folder_id {
                        let cell = Self::cell_rect(&gm, i_idx);
                        let (icon_y, _, _, _) =
                            tile_layer::tile_vertical_layout(cell.size.height, gm.icon_size);
                        let plate_size = gm.icon_size * 0.88;
                        let screen_x = (p_idx as f64 - st.scroll_offset) * page_w
                            + cell.origin.x
                            + (cell.size.width - plate_size) * 0.5;
                        let screen_y = cell.origin.y + icon_y + (gm.icon_size - plate_size) * 0.5;
                        return Some(CGRect::new(
                            CGPoint::new(screen_x, screen_y),
                            CGSize::new(plate_size, plate_size),
                        ));
                    }
            }
        }
        None
    }

    fn open_folder(&self, folder_id: String) {
        {
            let mut st = self.ivars().state.borrow_mut();
            let origin = self.find_folder_plate_rect(&st, &folder_id);
            st.open_folder_id = Some(folder_id);
            st.folder_scroll_y = 0.0;
            st.folder_scroll_vel_y = 0.0;
            st.folder_scrolling = false;
            st.folder_anim = 0.0;
            st.folder_vel = 0.0;
            st.folder_target_anim = 1.0;
            st.folder_origin_rect = origin;
            st.selected_index = None;
        }
        self.position_embedded_fields();
        self.rebuild_folder_overlay_layers();
        self.sync_folder_overlay_anim();
        self.ensure_anim_timer();
    }

    fn close_folder(&self) {
        if self.ivars().state.borrow().editing_folder_title {
            self.commit_folder_title_edit();
        }
        {
            let mut st = self.ivars().state.borrow_mut();
            st.folder_target_anim = 0.0;
            st.selected_index = None;
        }
        self.ensure_anim_timer();
    }

    fn begin_open_folder_title_edit(&self) {
        let info = {
            let st = self.ivars().state.borrow();
            st.open_folder_id
                .as_ref()
                .and_then(|fid| st.layout.find_folder(fid))
                .map(|f| (f.id.clone(), f.name.clone()))
        };
        let Some((fid, name)) = info else {
            return;
        };
        self.start_inline_folder_rename(FolderRenameTarget::OpenHeader { folder_id: fid }, name);
    }

    fn begin_grid_folder_label_edit(&self, page: usize, index: usize) {
        let info = {
            let st = self.ivars().state.borrow();
            let gm = self.grid_metrics(&st);
            let b = self.bounds();
            let shift = (page as f64 - st.scroll_offset) * b.size.width;
            st.layout
                .pages
                .get(page)
                .and_then(|p| p.get(index))
                .and_then(|item| match item {
                    GridItem::Folder(f) => {
                        let mut cell = Self::cell_rect(&gm, index);
                        cell.origin.x += shift;
                        let (_, label_y, label_h, font_size) =
                            tile_layer::tile_vertical_layout(cell.size.height, gm.icon_size);
                        Some((
                            FolderRenameTarget::MainGridLabel {
                                folder_id: f.id.clone(),
                                page,
                                index,
                                center_x: cell.origin.x + cell.size.width * 0.5,
                                center_y: cell.origin.y + label_y + label_h * 0.5,
                                max_w: (cell.size.width - 8.0).max(110.0),
                                font_size,
                            },
                            f.name.clone(),
                        ))
                    }
                    _ => None,
                })
        };
        if let Some((target, name)) = info {
            self.start_inline_folder_rename(target, name);
        }
    }

    fn start_inline_folder_rename(&self, target: FolderRenameTarget, name: String) {
        let is_open_header = matches!(target, FolderRenameTarget::OpenHeader { .. });
        let main_grid_slot = match target {
            FolderRenameTarget::MainGridLabel { page, index, .. } => Some((page, index)),
            FolderRenameTarget::OpenHeader { .. } => None,
        };
        {
            let mut st = self.ivars().state.borrow_mut();
            st.editing_folder_title = true;
            st.rename_target = Some(target);
        }
        if is_open_header {
            self.rebuild_folder_overlay_layers();
        } else if let Some((p, idx)) = main_grid_slot
            && let Some(ref layers) = *self.ivars().layers.borrow()
                && let Some(node) = layers.main_tiles.get(p).and_then(|pg| pg.get(idx)) {
                    node.label_layer.setHidden(true);
                }

        let tf_opt = self.ivars().folder_title_field.borrow().clone();
        if let Some(tf) = tf_opt {
            tf.setStringValue(&NSString::from_str(&name));
            self.sync_title_edit_pill_geometry();
            tf.setHidden(false);
            if let Some(ref layers) = *self.ivars().layers.borrow() {
                layers.title_edit_pill_layer.setHidden(false);
            }
            if let Some(win) = self.window() {
                win.makeFirstResponder(Some(&tf));
            }
            if let Some(editor) = tf.currentEditor() {
                let len = name.encode_utf16().count();
                editor.setSelectedRange(NSRange::new(0, len));
            }
        }
    }

    /// Dynamically resizes the frosted rename capsule to hug the live text width (including IME
    /// composition text) and centers the transparent single-line `NSTextField` vertically so the
    /// cursor has equal top & bottom padding.
    fn sync_title_edit_pill_geometry(&self) {
        let target = self.ivars().state.borrow().rename_target.clone();
        let Some(target) = target else {
            return;
        };
        let tf_opt = self.ivars().folder_title_field.borrow().clone();
        let Some(tf) = tf_opt else {
            return;
        };

        let current_text = tf
            .currentEditor()
            .map(|ed| ed.string().to_string())
            .unwrap_or_else(|| tf.stringValue().to_string());

        let (font, center_x, center_y, pad_x, pad_y, min_w, max_w, radius) = match target {
            FolderRenameTarget::OpenHeader { .. } => {
                let Some(fm) = self.folder_overlay_metrics() else {
                    return;
                };
                let font_size = (self.bounds().size.height * 0.021).clamp(22.0, 30.0);
                let font = NSFont::systemFontOfSize_weight(font_size, unsafe { NSFontWeightMedium });
                let cx = fm.title_rect.origin.x + fm.title_rect.size.width * 0.5;
                let cy = fm.title_rect.origin.y + fm.title_rect.size.height * 0.5;
                let max_w = (fm.panel_rect.size.width * 0.72).clamp(280.0, 520.0);
                (font, cx, cy, 34.0, 12.0, 88.0, max_w, 10.0)
            }
            FolderRenameTarget::MainGridLabel {
                center_x,
                center_y,
                max_w,
                font_size,
                ..
            } => {
                let font = NSFont::systemFontOfSize_weight(font_size, unsafe {
                    objc2_app_kit::NSFontWeightRegular
                });
                (font, center_x, center_y, 20.0, 8.0, 58.0, max_w, 6.5)
            }
        };

        tf.setFont(Some(&font));
        let measured = tile_layer::measure_text_size(&current_text, &font);
        let pill_w = (measured.width.ceil() + pad_x).clamp(min_w, max_w);
        let line_h = measured.height.ceil().max(16.0);
        let pill_h = (line_h + pad_y).ceil();

        let pill_rect = CGRect::new(
            CGPoint::new(center_x - pill_w * 0.5, center_y - pill_h * 0.5),
            CGSize::new(pill_w, pill_h),
        );
        let tf_w = (pill_w - 10.0).max(36.0);
        let tf_rect = CGRect::new(
            CGPoint::new(center_x - tf_w * 0.5, center_y - line_h * 0.5),
            CGSize::new(tf_w, line_h),
        );

        self.ivars().state.borrow_mut().rename_pill_rect = pill_rect;
        tf.setFrame(tf_rect);
        if let Some(ref layers) = *self.ivars().layers.borrow() {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            layers.title_edit_pill_layer.setFrame(pill_rect);
            layers.title_edit_pill_layer.setCornerRadius(radius);
            CATransaction::commit();
        }
    }

    fn finish_inline_rename_visuals(&self, target: &Option<FolderRenameTarget>) {
        if let Some(ref tf) = *self.ivars().folder_title_field.borrow() {
            tf.setHidden(true);
        }
        if let Some(ref layers) = *self.ivars().layers.borrow() {
            layers.title_edit_pill_layer.setHidden(true);
            if let Some(FolderRenameTarget::MainGridLabel { page, index, .. }) = target
                && let Some(node) = layers.main_tiles.get(*page).and_then(|pg| pg.get(*index)) {
                    node.label_layer.setHidden(false);
                }
        }
    }

    fn commit_folder_title_edit(&self) {
        let (was_editing, target) = {
            let mut st = self.ivars().state.borrow_mut();
            let prev = st.editing_folder_title;
            st.editing_folder_title = false;
            if prev {
                st.just_ended_rename_at = Some(Instant::now());
            }
            (prev, st.rename_target.take())
        };
        if !was_editing {
            return;
        }
        let new_name = self
            .ivars()
            .folder_title_field
            .borrow()
            .as_ref()
            .map(|tf| tf.stringValue().to_string())
            .unwrap_or_default();

        self.finish_inline_rename_visuals(&target);

        let folder_id = match &target {
            Some(FolderRenameTarget::OpenHeader { folder_id })
            | Some(FolderRenameTarget::MainGridLabel { folder_id, .. }) => Some(folder_id.clone()),
            None => self.ivars().state.borrow().open_folder_id.clone(),
        };

        let mut renamed = false;
        if let Some(fid) = folder_id {
            renamed = self.ivars().state.borrow_mut().layout.rename_folder(&fid, &new_name);
        }
        self.focus_grid();
        if matches!(target, Some(FolderRenameTarget::OpenHeader { .. })) {
            self.rebuild_folder_overlay_layers();
        }
        if renamed {
            self.rebuild_all_grid_layers();
            self.emit(LaunchpadAction::LayoutChanged);
        }
    }

    fn cancel_folder_title_edit(&self) {
        let target = {
            let mut st = self.ivars().state.borrow_mut();
            if st.editing_folder_title {
                st.just_ended_rename_at = Some(Instant::now());
            }
            st.editing_folder_title = false;
            st.rename_target.take()
        };
        self.finish_inline_rename_visuals(&target);
        self.focus_grid();
        if matches!(target, Some(FolderRenameTarget::OpenHeader { .. })) {
            self.rebuild_folder_overlay_layers();
        }
    }

    fn update_search_query(&self, text: String) {
        {
            let mut st = self.ivars().state.borrow_mut();
            st.search_query = text;
            if !st.search_query.trim().is_empty() {
                st.open_folder_id = None;
                st.folder_anim = 0.0;
                st.folder_target_anim = 0.0;
                st.search_results = st.layout.search_apps(&st.search_query, &st.apps);
                st.selected_index = if st.search_results.is_empty() {
                    None
                } else {
                    Some(0)
                };
            } else {
                st.search_results.clear();
                st.selected_index = None;
            }
        }
        self.sync_search_pill_visuals();
        self.sync_folder_overlay_anim();
        self.rebuild_search_results_layers();
    }

    fn focus_search(&self) {
        if let Some(ref sf) = *self.ivars().search_field.borrow()
            && let Some(win) = self.window() {
                win.makeFirstResponder(Some(sf));
            }
        self.ivars().state.borrow_mut().search_focused = true;
        self.sync_search_pill_visuals();
    }

    fn focus_search_with_initial(&self, text: &str) {
        if let Some(ref sf) = *self.ivars().search_field.borrow() {
            let existing = sf.stringValue().to_string();
            let combined = format!("{existing}{text}");
            sf.setStringValue(&NSString::from_str(&combined));
            if let Some(win) = self.window() {
                win.makeFirstResponder(Some(sf));
            }
            if let Some(editor) = sf.currentEditor() {
                let len = combined.encode_utf16().count();
                editor.setSelectedRange(NSRange::new(len, 0));
            }
            self.ivars().state.borrow_mut().search_focused = true;
            self.update_search_query(combined);
        }
    }

    fn clear_search(&self) {
        let already_empty = self.ivars().state.borrow().search_query.is_empty()
            && self
                .ivars()
                .search_field
                .borrow()
                .as_ref()
                .is_none_or(|sf| sf.stringValue().is_empty());
        if already_empty {
            return;
        }
        if let Some(ref sf) = *self.ivars().search_field.borrow() {
            sf.setStringValue(&NSString::from_str(""));
        }
        self.update_search_query(String::new());
    }

    fn focus_grid(&self) {
        if let Some(win) = self.window() {
            win.makeFirstResponder(Some(self));
        }
        self.ivars().state.borrow_mut().search_focused = false;
        self.sync_search_pill_visuals();
    }

    fn handle_text_command(&self, control: &NSControl, command: Sel) -> bool {
        let is_search = self
            .ivars()
            .search_field
            .borrow()
            .as_ref()
            .is_some_and(|sf| {
                std::ptr::eq(
                    &**sf as *const _ as *const NSControl,
                    control as *const NSControl,
                )
            });

        let is_folder = self
            .ivars()
            .folder_title_field
            .borrow()
            .as_ref()
            .is_some_and(|tf| {
                std::ptr::eq(
                    &**tf as *const _ as *const NSControl,
                    control as *const NSControl,
                )
            });

        if is_folder {
            if command == sel!(insertNewline:) {
                self.commit_folder_title_edit();
                return true;
            }
            if command == sel!(cancelOperation:) {
                self.cancel_folder_title_edit();
                return true;
            }
            return false;
        }

        if is_search {
            if command == sel!(cancelOperation:) {
                if !self.ivars().state.borrow().search_query.is_empty() {
                    self.clear_search();
                    self.focus_grid();
                } else {
                    self.emit(LaunchpadAction::Dismiss);
                }
                return true;
            }
            if command == sel!(insertNewline:) {
                let target = {
                    let st = self.ivars().state.borrow();
                    if !st.search_results.is_empty() {
                        let idx = st
                            .selected_index
                            .unwrap_or(0)
                            .min(st.search_results.len() - 1);
                        Some(st.search_results[idx].clone())
                    } else {
                        None
                    }
                };
                if let Some(path) = target {
                    self.launch_and_dismiss(path);
                }
                return true;
            }
            if (command == sel!(moveLeft:)
                || command == sel!(moveRight:)
                || command == sel!(moveUp:)
                || command == sel!(moveDown:))
                && !self.ivars().state.borrow().search_results.is_empty() {
                    let dir = if command == sel!(moveLeft:) {
                        (-1, 0)
                    } else if command == sel!(moveRight:) {
                        (1, 0)
                    } else if command == sel!(moveUp:) {
                        (0, -1)
                    } else {
                        (0, 1)
                    };
                    self.move_search_selection(dir.0, dir.1);
                    return true;
                }
        }
        false
    }

    fn go_to_page(&self, target: usize) {
        {
            let mut st = self.ivars().state.borrow_mut();
            let max_p = st.layout.pages.len().saturating_sub(1);
            st.current_page = target.min(max_p);
            st.selected_index = None;
        }
        self.sync_page_dots();
        self.sync_selection_visuals();
        self.ensure_anim_timer();
    }

    fn step_page(&self, delta: isize) {
        let next = {
            let st = self.ivars().state.borrow();
            let max_p = st.layout.pages.len().saturating_sub(1) as isize;
            (st.current_page as isize + delta).clamp(0, max_p) as usize
        };
        self.go_to_page(next);
    }

    fn move_search_selection(&self, dx: isize, dy: isize) {
        {
            let mut st = self.ivars().state.borrow_mut();
            let total = st.search_results.len();
            if total == 0 {
                return;
            }
            let cols = st.settings.cols as isize;
            let cur = st.selected_index.unwrap_or(0) as isize;
            st.selected_index = Some((cur + dx + dy * cols).clamp(0, (total - 1) as isize) as usize);
        }
        self.sync_selection_visuals();
    }

    fn move_grid_selection(&self, dx: isize, dy: isize) {
        let mut need_timer = false;
        let mut need_folder_scroll = false;
        {
            let mut st = self.ivars().state.borrow_mut();
            if !st.search_query.trim().is_empty() {
                drop(st);
                self.move_search_selection(dx, dy);
                return;
            }
            if let Some(ref fid) = st.open_folder_id {
                if let (Some(folder), Some(fm)) = (
                    st.layout.find_folder(fid),
                    self.folder_overlay_metrics_for_state(&st),
                ) {
                    let count = folder.apps.len();
                    if count == 0 {
                        return;
                    }
                    let cols = fm.cols as isize;
                    let cur = st.selected_index.map(|i| i as isize).unwrap_or(-1);
                    let next = if cur < 0 {
                        0
                    } else {
                        (cur + dx + dy * cols).clamp(0, (count - 1) as isize) as usize
                    };
                    st.selected_index = Some(next);
                    // Auto-scroll folder vertically to keep keyboard-selected row comfortably visible
                    if fm.max_scroll_y > 0.5 {
                        let row_top = (next / fm.cols) as f64 * fm.cell_h;
                        let row_bot = row_top + fm.cell_h;
                        let vis_h = fm.visible_rows as f64 * fm.cell_h;
                        if row_top < st.folder_scroll_y {
                            st.folder_scroll_y = row_top;
                            need_folder_scroll = true;
                        } else if row_bot > st.folder_scroll_y + vis_h {
                            st.folder_scroll_y = (row_bot - vis_h).min(fm.max_scroll_y);
                            need_folder_scroll = true;
                        }
                    }
                }
                drop(st);
                if need_folder_scroll {
                    self.apply_folder_scroll_transform();
                }
                self.sync_selection_visuals();
                return;
            }

            let cols = st.settings.cols as isize;
            let page_count = st.layout.pages.len();
            let cur_page = st.current_page;
            let count = st.layout.pages.get(cur_page).map(|p| p.len()).unwrap_or(0);
            if count == 0 {
                return;
            }

            let Some(cur) = st.selected_index else {
                if dy == 0 && dx != 0 {
                    st.current_page =
                        (cur_page as isize + dx).clamp(0, page_count.saturating_sub(1) as isize)
                            as usize;
                    need_timer = true;
                } else {
                    st.selected_index = Some(0);
                }
                drop(st);
                self.sync_page_dots();
                self.sync_selection_visuals();
                if need_timer {
                    self.ensure_anim_timer();
                }
                return;
            };

            let next_raw = cur as isize + dx + dy * cols;
            if next_raw < 0 {
                if cur_page > 0 {
                    st.current_page -= 1;
                    st.selected_index = Some(st.layout.pages[st.current_page].len().saturating_sub(1));
                    need_timer = true;
                }
            } else if next_raw >= count as isize {
                if cur_page + 1 < page_count {
                    st.current_page += 1;
                    st.selected_index = Some(0);
                    need_timer = true;
                }
            } else {
                st.selected_index = Some(next_raw as usize);
            }
        }
        self.sync_page_dots();
        self.sync_selection_visuals();
        if need_timer {
            self.ensure_anim_timer();
        }
    }

    fn activate_selected_item(&self) {
        enum Act {
            Launch(String),
            OpenFolder(String),
            None,
        }
        let act = {
            let st = self.ivars().state.borrow();
            if !st.search_query.trim().is_empty() {
                if !st.search_results.is_empty() {
                    let idx = st.selected_index.unwrap_or(0).min(st.search_results.len() - 1);
                    Act::Launch(st.search_results[idx].clone())
                } else {
                    Act::None
                }
            } else if let Some(ref fid) = st.open_folder_id {
                st.layout
                    .find_folder(fid)
                    .and_then(|f| st.selected_index.and_then(|i| f.apps.get(i)))
                    .map(|p| Act::Launch(p.clone()))
                    .unwrap_or(Act::None)
            } else if let Some(idx) = st.selected_index {
                match st.layout.pages.get(st.current_page).and_then(|p| p.get(idx)) {
                    Some(GridItem::App { path }) => Act::Launch(path.clone()),
                    Some(GridItem::Folder(f)) => Act::OpenFolder(f.id.clone()),
                    None => Act::None,
                }
            } else {
                Act::None
            }
        };
        match act {
            Act::Launch(p) => self.launch_and_dismiss(p),
            Act::OpenFolder(fid) => self.open_folder(fid),
            Act::None => {}
        }
    }

    // ---- Drag & Drop Intent ----

    fn compute_drop_intent(
        &self,
        st: &ViewState,
        drag: &DragState,
        pt: CGPoint,
    ) -> Option<DropIntent> {
        match &drag.source {
            DragSource::FolderApp { folder_id, .. }
            | DragSource::MainIntoOpenFolder { folder_id, .. } => {
                let fm = self.folder_overlay_metrics_for_state(st)?;
                let folder = st.layout.find_folder(folder_id)?;
                if !rect_contains(fm.panel_rect, pt) {
                    // If this folder just spring-opened (e.g. a 1-row folder centered below an
                    // upper-row tile) and the user hasn't entered `panel_rect` yet, keep targeting
                    // append-to-folder so there is no premature "return to grid" badge and releasing
                    // immediately drops the app cleanly into the folder!
                    if matches!(drag.source, DragSource::MainIntoOpenFolder { .. })
                        && !drag.entered_open_folder
                    {
                        return Some(DropIntent::ReorderFolder {
                            insert_index: folder.apps.len(),
                        });
                    }
                    return Some(DropIntent::PullOutOfFolder);
                }
                let col = (((pt.x - fm.grid_rect.origin.x) / fm.cell_w).floor() as isize)
                    .clamp(0, fm.cols as isize - 1) as usize;
                let row = (((pt.y + st.folder_scroll_y - fm.grid_rect.origin.y) / fm.cell_h)
                    .floor() as isize)
                    .clamp(0, fm.total_rows as isize - 1) as usize;
                let global_slot = row * fm.cols + col;
                let insert_idx = if global_slot >= folder.apps.len() {
                    folder.apps.len()
                } else {
                    let cell_x = fm.grid_rect.origin.x + col as f64 * fm.cell_w;
                    if pt.x > cell_x + fm.cell_w * 0.58 {
                        (global_slot + 1).min(folder.apps.len())
                    } else {
                        global_slot
                    }
                };
                Some(DropIntent::ReorderFolder { insert_index: insert_idx })
            }
            DragSource::MainGrid {
                origin,
                item: src_item,
            } => {
                let gm = self.grid_metrics(st);
                let dst_page = st.current_page;
                let same_main_src = match origin {
                    DragOrigin::MainGrid { page, index } if *page == dst_page => Some(*index),
                    _ => None,
                };
                let col = (((pt.x - gm.grid_rect.origin.x) / gm.cell_w).floor() as isize)
                    .clamp(0, gm.cols as isize - 1) as usize;
                let row = (((pt.y - gm.grid_rect.origin.y) / gm.cell_h).floor() as isize)
                    .clamp(0, gm.rows as isize - 1) as usize;
                let slot = row * gm.cols + col;
                let page_items = st.layout.pages.get(dst_page);
                let page_len = page_items.map(|p| p.len()).unwrap_or(0);

                if matches!(src_item, GridItem::App { .. })
                    && let Some(items) = page_items {
                        let folder_merge_rect = |s: usize| -> CGRect {
                            let c = Self::cell_rect(&gm, s);
                            let ir = Self::icon_rect_in_cell(c, gm.icon_size);
                            // Generous drop target covering the entire folder bubble + label + halo
                            // so dragging an App directly onto a collapsed Folder feels effortless
                            // and never makes the folder dodge away before locking merge!
                            let half_pad_x = ((c.size.width - ir.size.width) * 0.30).clamp(16.0, 44.0);
                            let top_y = (ir.origin.y - 16.0).max(c.origin.y + 2.0);
                            let bot_y = (c.origin.y + c.size.height - 8.0).max(ir.origin.y + ir.size.height + 16.0);
                            CGRect::new(
                                CGPoint::new(ir.origin.x - half_pad_x, top_y),
                                CGSize::new(ir.size.width + half_pad_x * 2.0, bot_y - top_y),
                            )
                        };
                        let app_merge_rect = |s: usize| -> CGRect {
                            let c = Self::cell_rect(&gm, s);
                            let ir = Self::icon_rect_in_cell(c, gm.icon_size);
                            inset_rect(ir, gm.icon_size * 0.10, gm.icon_size * 0.10)
                        };

                        // 1. Sticky hysteresis for an already-locked merge target (prevents flicker!)
                        if let Some((pm_p, pm_i)) = st.prev_merge_target
                            && pm_p == dst_page
                                && pm_i < items.len()
                                && same_main_src != Some(pm_i)
                            {
                                let sticky = match items[pm_i] {
                                    GridItem::Folder(_) => inset_rect(folder_merge_rect(pm_i), -8.0, -8.0),
                                    GridItem::App { .. } => inset_rect(app_merge_rect(pm_i), -6.0, -6.0),
                                };
                                if rect_contains(sticky, pt) {
                                    return Some(DropIntent::MergeIntoFolder {
                                        page: dst_page,
                                        target_index: pm_i,
                                    });
                                }
                            }

                        // 2. Direct hit on the natural slot under cursor
                        if slot < items.len() && same_main_src != Some(slot) {
                            let mz = match items[slot] {
                                GridItem::Folder(_) => folder_merge_rect(slot),
                                GridItem::App { .. } => app_merge_rect(slot),
                            };
                            if rect_contains(mz, pt) {
                                return Some(DropIntent::MergeIntoFolder {
                                    page: dst_page,
                                    target_index: slot,
                                });
                            }
                        }

                        // 3. If reflow had temporarily shifted a Folder tile into the slot under cursor,
                        //    allow dropping directly onto that visually-displayed Folder bubble too!
                        if let Some((rp, land_slot)) = st.prev_reflow_slot
                            && rp == dst_page {
                                let per_page = st.settings.per_page();
                                for (i, item) in items.iter().enumerate() {
                                    if !matches!(item, GridItem::Folder(_)) || same_main_src == Some(i) {
                                        continue;
                                    }
                                    let vis_slot = if let Some(si) = same_main_src {
                                        let compacted = if i > si { i - 1 } else { i };
                                        if compacted >= land_slot {
                                            (compacted + 1).min(per_page.saturating_sub(1))
                                        } else {
                                            compacted
                                        }
                                    } else if i >= land_slot {
                                        (i + 1).min(per_page.saturating_sub(1))
                                    } else {
                                        i
                                    };
                                    if vis_slot == slot {
                                        let vis_cell = Self::cell_rect(&gm, vis_slot);
                                        let vis_ir = Self::icon_rect_in_cell(vis_cell, gm.icon_size);
                                        if rect_contains(inset_rect(vis_ir, -8.0, -8.0), pt) {
                                            return Some(DropIntent::MergeIntoFolder {
                                                page: dst_page,
                                                target_index: i,
                                            });
                                        }
                                    }
                                }
                            }
                    }

                let insert_idx = if slot >= page_len {
                    page_len
                } else {
                    let cell = Self::cell_rect(&gm, slot);
                    if pt.x > cell.origin.x + cell.size.width * 0.55 {
                        (slot + 1).min(page_len)
                    } else {
                        slot
                    }
                };
                Some(DropIntent::ReorderMain {
                    page: dst_page,
                    insert_index: insert_idx,
                })
            }
        }
    }

    fn finish_drag(
        &self,
        drag: DragState,
        drop_pt: CGPoint,
        floating_ghost: Option<Retained<CALayer>>,
        prev_page: usize,
        prev_main: HashMap<String, (CGPoint, Option<CGPoint>)>,
        prev_folder: HashMap<String, CGPoint>,
    ) {
        let Some(intent) = drag.intent else {
            // Cancelled drag: smoothly glide the original tile back from cursor -> original slot!
            if let Some(g) = floating_ghost {
                CATransaction::begin();
                CATransaction::setDisableActions(true);
                g.removeFromSuperlayer();
                CATransaction::commit();
            }
            match &drag.source {
                DragSource::MainGrid { item, .. } => {
                    let key = Self::grid_item_key(item);
                    self.apply_main_flip_animations(
                        prev_page,
                        &prev_main,
                        Some((&key, drop_pt)),
                        None,
                        false,
                    );
                }
                DragSource::FolderApp { app_path, .. } => {
                    self.apply_folder_flip_animations(
                        &prev_folder,
                        Some((app_path.as_str(), drop_pt)),
                        false,
                    );
                }
                _ => {}
            }
            return;
        };

        let mut changed = false;
        let mut folder_changed = false;
        let mut close_spring_folder_after_drop = false;
        let mut landed_main_key: Option<String> = None;
        let mut landed_folder_app: Option<String> = None;
        let mut absorbed_folder_id: Option<String> = None;

        {
            let mut st = self.ivars().state.borrow_mut();
            let per_page = st.settings.per_page();
            let entered_open_folder = drag.entered_open_folder;
            match (drag.source, intent) {
                (
                    DragSource::MainGrid { origin, item },
                    DropIntent::ReorderMain { page: dp, insert_index: di },
                ) => {
                    let item_key = Self::grid_item_key(&item);
                    changed = match origin {
                        DragOrigin::MainGrid { page: sp, index: si } => {
                            st.layout.move_item(sp, si, dp, di, per_page)
                        }
                        DragOrigin::Folder { folder_id, .. } => match item {
                            GridItem::App { path } => st.layout.extract_app_from_folder_to_main(
                                &folder_id, &path, dp, di, per_page,
                            ),
                            GridItem::Folder(_) => false,
                        },
                    };
                    if changed {
                        landed_main_key = Some(item_key);
                    }
                    let max_p = st.layout.pages.len().saturating_sub(1);
                    st.current_page = st.current_page.min(max_p);
                    st.scroll_offset = st.current_page as f64;
                }
                (
                    DragSource::MainGrid { origin, item },
                    DropIntent::MergeIntoFolder { page: dp, target_index: ti },
                ) => {
                    let merged_fid = match origin {
                        DragOrigin::MainGrid { page: sp, index: si } => {
                            st.layout.drop_app_onto_target(sp, si, dp, ti)
                        }
                        DragOrigin::Folder { folder_id, .. } => match item {
                            GridItem::App { path } => st
                                .layout
                                .move_app_from_folder_to_target(&folder_id, &path, dp, ti),
                            GridItem::Folder(_) => None,
                        },
                    };
                    if let Some(fid) = merged_fid {
                        changed = true;
                        absorbed_folder_id = Some(fid);
                        let max_p = st.layout.pages.len().saturating_sub(1);
                        st.current_page = st.current_page.min(max_p);
                        st.scroll_offset = st.current_page as f64;
                    }
                }
                (
                    DragSource::MainIntoOpenFolder {
                        origin,
                        app_path,
                        folder_id,
                    },
                    DropIntent::ReorderFolder { insert_index: di },
                ) => {
                    let moved = match origin {
                        DragOrigin::MainGrid { page: sp, index: si } => {
                            st.layout.insert_app_into_folder_at(sp, si, &folder_id, di)
                        }
                        DragOrigin::Folder {
                            folder_id: src_fid, ..
                        } => st
                            .layout
                            .move_app_between_folders(&src_fid, &app_path, &folder_id, di),
                    };
                    if moved {
                        changed = true;
                        folder_changed = true;
                        landed_folder_app = Some(app_path);
                        let max_p = st.layout.pages.len().saturating_sub(1);
                        st.current_page = st.current_page.min(max_p);
                        st.scroll_offset = st.current_page as f64;
                        // If the user dropped right as spring-open started without actually entering
                        // the folder to arrange a slot, silently absorb and close the folder back!
                        if !entered_open_folder && st.folder_anim < 0.65 {
                            close_spring_folder_after_drop = true;
                        }
                    }
                }
                (
                    DragSource::FolderApp { folder_id, index: si, app_path },
                    DropIntent::ReorderFolder { insert_index: di },
                ) => {
                    if st.layout.reorder_in_folder(&folder_id, si, di) {
                        changed = true;
                        folder_changed = true;
                        landed_folder_app = Some(app_path);
                    }
                }
                (
                    DragSource::FolderApp { folder_id, app_path, .. },
                    DropIntent::PullOutOfFolder,
                ) => {
                    if st.layout.remove_app_from_folder(&folder_id, &app_path, per_page) {
                        changed = true;
                        folder_changed = true;
                        if st.layout.find_folder(&folder_id).is_none() {
                            st.open_folder_id = None;
                            st.folder_anim = 0.0;
                            st.folder_vel = 0.0;
                            st.folder_target_anim = 0.0;
                        }
                    }
                }
                _ => {}
            }
        }

        // Consume floating drag ghost: either animate smooth suction into the collapsed folder
        // bubble, or dismiss immediately when the landed real tile itself glides smoothly into place!
        if let Some(ghost) = floating_ghost {
            let suction_center = absorbed_folder_id.as_deref().and_then(|fid| {
                let st = self.ivars().state.borrow();
                self.find_folder_plate_rect(&st, fid).map(|r| {
                    CGPoint::new(r.origin.x + r.size.width * 0.5, r.origin.y + r.size.height * 0.5)
                })
            });
            if let Some(dest_center) = suction_center {
                CATransaction::begin();
                CATransaction::setDisableActions(true);
                // `ghost` is already rendered at `DRAG_LIFT_SCALE`, so animate smoothly from `1.0`
                // (zero 1-frame jump!) into restrained `SUCTION_SCALE` at the folder center.
                tile_layer::animate_ghost_layer(
                    &ghost,
                    drop_pt,
                    dest_center,
                    1.0,
                    tile_layer::motion::SUCTION_SCALE,
                    1.0,
                    0.0,
                    tile_layer::motion::DUR_EXIT,
                );
                CATransaction::commit();
                Self::schedule_remove_ghost(ghost, tile_layer::motion::DUR_EXIT + 0.05);
            } else {
                CATransaction::begin();
                CATransaction::setDisableActions(true);
                ghost.removeFromSuperlayer();
                CATransaction::commit();
            }
        }

        if changed {
            self.rebuild_all_grid_layers();
            self.apply_main_flip_animations(
                prev_page,
                &prev_main,
                landed_main_key.as_deref().map(|k| (k, drop_pt)),
                absorbed_folder_id.as_deref(),
                false,
            );
            if folder_changed {
                self.rebuild_folder_overlay_layers();
                self.apply_folder_flip_animations(
                    &prev_folder,
                    landed_folder_app.as_deref().map(|p| (p, drop_pt)),
                    false,
                );
                self.sync_folder_overlay_anim();
            }
            if close_spring_folder_after_drop {
                self.close_folder();
            }
            self.emit(LaunchpadAction::LayoutChanged);
        }
    }

    // ---- 120Hz Critically-Damped Spring Animation Loop (Zero CPU at rest!) ----

    fn ensure_anim_timer(&self) {
        if self.ivars().anim_timer.borrow().is_some() {
            return;
        }
        self.ivars().state.borrow_mut().last_anim_tick = Some(Instant::now());
        let view_ref: Retained<PanoLaunchpadView> = self.retain();
        let block = RcBlock::new(move |_timer: std::ptr::NonNull<NSTimer>| {
            view_ref.tick_animation();
        });
        let timer = unsafe {
            NSTimer::scheduledTimerWithTimeInterval_repeats_block(1.0 / 120.0, true, &block)
        };
        // Register in NSRunLoopCommonModes so rapid clicks, mouse tracking, and gestures
        // NEVER pause or stutter the 120Hz animation loop!
        unsafe {
            NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
        }
        *self.ivars().anim_timer.borrow_mut() = Some(timer);
    }

    fn tick_animation(&self) {
        let mut still_running = false;
        let mut present_moved = false;
        let mut present_done_cb: Option<Box<dyn FnOnce()>> = None;
        let mut settings_moved: Option<(f64, bool)> = None;
        let mut page_moved = false;
        let mut folder_moved = false;
        let mut folder_scrolled = false;
        let mut folder_closed_cleanup = false;
        let mut trigger_jiggle = false;
        let mut release_pressed_for_jiggle: Option<HitTarget> = None;
        let mut added_trailing_page = false;
        let mut spring_open_folder: Option<String> = None;
        let mut spring_close_folder_back_to_main = false;
        let mut post_drag_pt: Option<CGPoint> = None;

        {
            let mut st = self.ivars().state.borrow_mut();
            let now = Instant::now();
            let dt = st
                .last_anim_tick
                .map(|t| now.duration_since(t).as_secs_f64().clamp(0.002, 0.032))
                .unwrap_or(1.0 / 120.0);
            st.last_anim_tick = Some(now);

            // 0. Unified Plan A critically-damped Apple spring for Launchpad open (~280ms) & close (~220ms)
            let pdiff = st.present_target - st.present_progress;
            if pdiff.abs() > 0.0025 || st.present_vel.abs() > 0.02 {
                let (stiffness, damping) = if st.present_target > 0.5 {
                    tile_layer::motion::SPRING_OPEN
                } else {
                    tile_layer::motion::SPRING_CLOSE
                };
                let accel = pdiff * stiffness - st.present_vel * damping;
                st.present_vel += accel * dt;
                st.present_progress = (st.present_progress + st.present_vel * dt).clamp(0.0, 1.0);
                present_moved = true;
                still_running = true;
            } else if pdiff.abs() > 0.0 || st.present_vel != 0.0 || st.present_done_cb.is_some() {
                st.present_progress = st.present_target;
                st.present_vel = 0.0;
                present_moved = true;
                present_done_cb = st.present_done_cb.take();
            }

            // 0b. Unified Plan A critically-damped spring for borderless Settings glass card
            let sdiff = st.settings_target_anim - st.settings_anim;
            if sdiff.abs() > 0.002 || st.settings_vel.abs() > 0.02 {
                let (stiffness, damping) = if st.settings_target_anim > 0.5 {
                    tile_layer::motion::SPRING_OPEN
                } else {
                    tile_layer::motion::SPRING_CLOSE
                };
                let accel = sdiff * stiffness - st.settings_vel * damping;
                st.settings_vel += accel * dt;
                st.settings_anim = (st.settings_anim + st.settings_vel * dt).clamp(0.0, 1.0);
                settings_moved = Some((st.settings_anim, st.settings_target_anim > 0.5));
                present_moved = true;
                still_running = true;
            } else if sdiff.abs() > 0.0 || st.settings_vel != 0.0 {
                st.settings_anim = st.settings_target_anim;
                st.settings_vel = 0.0;
                settings_moved = Some((st.settings_anim, st.settings_target_anim > 0.5));
                present_moved = true;
            }

            // 1. Unified Plan A critically-damped spring for horizontal page transitions
            if !st.swiping {
                let target = st.current_page as f64;
                let displacement = target - st.scroll_offset;
                if displacement.abs() > 0.0008 || st.scroll_vel.abs() > 0.015 {
                    let (stiffness, damping) = tile_layer::motion::SPRING_PAGE;
                    let accel = displacement * stiffness - st.scroll_vel * damping;
                    st.scroll_vel += accel * dt;
                    st.scroll_offset += st.scroll_vel * dt;
                    page_moved = true;
                    still_running = true;
                } else {
                    if (st.scroll_offset - target).abs() > 0.0 {
                        st.scroll_offset = target;
                        page_moved = true;
                    }
                    st.scroll_vel = 0.0;
                }
            }

            // 2. Unified Plan A critically-damped spring for folder Hero morph open & close
            let fdisp = st.folder_target_anim - st.folder_anim;
            if fdisp.abs() > 0.002 || st.folder_vel.abs() > 0.02 {
                let (stiffness, damping) = if st.folder_target_anim > 0.5 {
                    tile_layer::motion::SPRING_OPEN
                } else {
                    tile_layer::motion::SPRING_CLOSE
                };
                let accel = fdisp * stiffness - st.folder_vel * damping;
                st.folder_vel += accel * dt;
                st.folder_anim = (st.folder_anim + st.folder_vel * dt).clamp(0.0, 1.0);
                folder_moved = true;
                still_running = true;
            } else if (st.folder_anim - st.folder_target_anim).abs() > 0.0 || st.folder_vel != 0.0 {
                st.folder_anim = st.folder_target_anim;
                st.folder_vel = 0.0;
                folder_moved = true;
                if st.folder_anim <= 0.001 {
                    st.open_folder_id = None;
                    st.folder_origin_rect = None;
                    folder_closed_cleanup = true;
                }
            }

            // 2b. Long-press (~500ms stationary hold) enters iOS jiggle edit mode!
            if let Some(since) = st.long_press_since {
                let dragging = st.drag.as_ref().is_some_and(|d| d.active);
                if dragging {
                    st.long_press_since = None;
                } else if since.elapsed().as_millis() >= 500 {
                    st.long_press_since = None;
                    release_pressed_for_jiggle = st.pressed.take();
                    trigger_jiggle = true;
                } else {
                    still_running = true;
                }
            }

            // 2c. Smooth 120Hz vertical inertial scroll & rubber-band spring inside overflowing folders
            if st.open_folder_id.is_some() && !st.folder_scrolling
                && let Some(fm) = self.folder_overlay_metrics_for_state(&st)
                    && fm.max_scroll_y > 0.5 {
                        if st.folder_scroll_y < 0.0 || st.folder_scroll_y > fm.max_scroll_y {
                            let target = st.folder_scroll_y.clamp(0.0, fm.max_scroll_y);
                            let disp = target - st.folder_scroll_y;
                            let accel = disp * 320.0 - st.folder_scroll_vel_y * 34.0;
                            st.folder_scroll_vel_y += accel * dt;
                            st.folder_scroll_y += st.folder_scroll_vel_y * dt;
                            if disp.abs() < 0.3 && st.folder_scroll_vel_y.abs() < 2.0 {
                                st.folder_scroll_y = target;
                                st.folder_scroll_vel_y = 0.0;
                            } else {
                                still_running = true;
                            }
                            folder_scrolled = true;
                        } else if st.folder_scroll_vel_y.abs() > 4.0 {
                            st.folder_scroll_y = (st.folder_scroll_y + st.folder_scroll_vel_y * dt)
                                .clamp(0.0, fm.max_scroll_y);
                            st.folder_scroll_vel_y *= (-8.5 * dt).exp();
                            if st.folder_scroll_y <= 0.0 || st.folder_scroll_y >= fm.max_scroll_y {
                                st.folder_scroll_vel_y = 0.0;
                            } else if st.folder_scroll_vel_y.abs() > 4.0 {
                                still_running = true;
                            }
                            folder_scrolled = true;
                        }
                    }

            // 3. Drag timers: main-grid edge-flip, iOS spring-loaded folder open,
            //    in-folder smooth vertical auto-scroll, and spring-close back to main grid!
            let mut edge_flip: Option<i32> = None;
            let mut in_folder_scroll_dir: i32 = 0;
            let mut trigger_spring_open: Option<String> = None;
            let mut trigger_spring_close = false;

            if let Some(ref mut drag) = st.drag
                && drag.active {
                    post_drag_pt = Some(drag.current_point);
                    if drag.edge_hover_dir != 0 {
                        still_running = true;
                        match drag.source {
                            DragSource::MainGrid { .. } => {
                                if let Some(since) = drag.edge_hover_since
                                    && since.elapsed().as_millis() >= 440 {
                                        edge_flip = Some(drag.edge_hover_dir);
                                        drag.edge_hover_since = Some(now);
                                    }
                            }
                            DragSource::MainIntoOpenFolder { .. }
                            | DragSource::FolderApp { .. } => {
                                in_folder_scroll_dir = drag.edge_hover_dir;
                            }
                        }
                    }

                    // Deliberate spring-load open (~1.1s hover): normal quick drops (< 1.1s) onto a
                    // collapsed folder absorb silently WITHOUT popping the folder open, while
                    // intentionally holding over the folder for > 1.1s opens it for exact slot order.
                    if let Some((ref fid, since)) = drag.spring_folder_hover {
                        still_running = true;
                        if since.elapsed().as_millis() >= 1100 {
                            trigger_spring_open = Some(fid.clone());
                        }
                    }

                    // iOS Spring-close back to main grid whenever ANY dragged app is pulled outside
                    // the open folder card:
                    // - `FolderApp` (pulled out of its own folder): crisp 220ms auto-close so the user
                    //   can place it anywhere on the main grid or directly into another folder!
                    // - `MainIntoOpenFolder` (pulled back out after entering): 420ms dwell to return.
                    if let Some(since) = drag.outside_folder_since {
                        match drag.source {
                            DragSource::FolderApp { .. } => {
                                still_running = true;
                                if since.elapsed().as_millis() >= 220 {
                                    trigger_spring_close = true;
                                }
                            }
                            DragSource::MainIntoOpenFolder { .. } => {
                                still_running = true;
                                if since.elapsed().as_millis() >= 420 {
                                    trigger_spring_close = true;
                                }
                            }
                            _ => {}
                        }
                    }
                }

            if let Some(fid) = trigger_spring_open
                && let Some(ref mut drag) = st.drag
                    && let DragSource::MainGrid {
                        origin,
                        item: GridItem::App { path },
                    } = drag.source.clone()
                    {
                        drag.source = DragSource::MainIntoOpenFolder {
                            origin,
                            app_path: path,
                            folder_id: fid.clone(),
                        };
                        drag.spring_folder_hover = None;
                        drag.outside_folder_since = None;
                        drag.entered_open_folder = false;
                        drag.spring_opened_at = Some(now);
                        drag.edge_hover_dir = 0;
                        drag.edge_hover_since = None;
                        spring_open_folder = Some(fid);
                        still_running = true;
                    }

            if trigger_spring_close
                && let Some(ref mut drag) = st.drag {
                    let transitioned = match drag.source.clone() {
                        DragSource::MainIntoOpenFolder {
                            origin, app_path, ..
                        } => Some(DragSource::MainGrid {
                            origin,
                            item: GridItem::app(app_path),
                        }),
                        DragSource::FolderApp {
                            folder_id,
                            index,
                            app_path,
                        } => Some(DragSource::MainGrid {
                            origin: DragOrigin::Folder { folder_id, index },
                            item: GridItem::app(app_path),
                        }),
                        _ => None,
                    };
                    if let Some(next_source) = transitioned {
                        drag.source = next_source;
                        drag.outside_folder_since = None;
                        drag.entered_open_folder = false;
                        drag.spring_opened_at = None;
                        drag.edge_hover_dir = 0;
                        drag.edge_hover_since = None;
                        spring_close_folder_back_to_main = true;
                        still_running = true;
                    }
                }

            if in_folder_scroll_dir != 0
                && let Some(fm) = self.folder_overlay_metrics_for_state(&st)
                    && fm.max_scroll_y > 0.5 {
                        let next_y = (st.folder_scroll_y + in_folder_scroll_dir as f64 * 360.0 * dt)
                            .clamp(0.0, fm.max_scroll_y);
                        if (next_y - st.folder_scroll_y).abs() > 0.05 {
                            st.folder_scroll_y = next_y;
                            folder_scrolled = true;
                            still_running = true;
                        }
                    }

            if let Some(dir) = edge_flip {
                if dir < 0 && st.current_page > 0 {
                    st.current_page -= 1;
                    still_running = true;
                } else if dir > 0 {
                    if st.current_page + 1 >= st.layout.pages.len() {
                        if st
                            .layout
                            .pages
                            .get(st.current_page)
                            .is_some_and(|p| p.len() > 1)
                        {
                            st.layout.pages.push(Vec::new());
                            st.current_page += 1;
                            added_trailing_page = true;
                            still_running = true;
                        }
                    } else {
                        st.current_page += 1;
                        still_running = true;
                    }
                }
            }
        }

        if let Some(fid) = spring_open_folder {
            // Clear main-grid merge halo cleanly, then bloom the folder open right under cursor!
            if let Some(pt) = post_drag_pt {
                self.update_drag_visual(pt, None);
            }
            self.open_folder(fid);
            if let Some(pt) = post_drag_pt {
                let next_intent = {
                    let mut st = self.ivars().state.borrow_mut();
                    let already_inside = self
                        .folder_overlay_metrics_for_state(&st)
                        .is_some_and(|fm| rect_contains(fm.panel_rect, pt));
                    if let Some(ref mut d) = st.drag {
                        d.entered_open_folder = already_inside;
                    }
                    let computed = st
                        .drag
                        .as_ref()
                        .and_then(|d| self.compute_drop_intent(&st, d, pt));
                    if let Some(ref mut d) = st.drag {
                        d.intent = computed.clone();
                    }
                    computed
                };
                self.update_drag_visual(pt, next_intent.as_ref());
            }
        }

        if spring_close_folder_back_to_main {
            self.close_folder();
            if let Some(pt) = post_drag_pt {
                let next_intent = {
                    let mut st = self.ivars().state.borrow_mut();
                    let computed = st
                        .drag
                        .as_ref()
                        .and_then(|d| self.compute_drop_intent(&st, d, pt));
                    if let Some(ref mut d) = st.drag {
                        d.intent = computed.clone();
                    }
                    computed
                };
                self.update_drag_visual(pt, next_intent.as_ref());
            }
        }

        if trigger_jiggle {
            if let Some(hit) = release_pressed_for_jiggle {
                self.set_tile_pressed(&hit, false);
            }
            self.set_jiggle_mode(true);
        }

        if folder_scrolled {
            self.apply_folder_scroll_transform();
            if let Some(pt) = post_drag_pt {
                let next_intent = {
                    let mut st = self.ivars().state.borrow_mut();
                    let computed = st
                        .drag
                        .as_ref()
                        .and_then(|d| self.compute_drop_intent(&st, d, pt));
                    if let Some(ref mut d) = st.drag {
                        d.intent = computed.clone();
                    }
                    computed
                };
                self.update_drag_visual(pt, next_intent.as_ref());
            }
        }

        if added_trailing_page {
            self.rebuild_all_grid_layers();
        }
        if page_moved {
            self.apply_page_strip_transform();
            self.sync_page_dots();
        }
        if let Some((s_val, s_opening)) = settings_moved
            && let Some(ref hook) = *self.ivars().on_settings_sync.borrow() {
                hook(s_val, s_opening);
            }
        if folder_moved {
            self.sync_folder_overlay_layers_only();
        }
        if present_moved || folder_moved {
            self.apply_present_frame();
        }
        if folder_closed_cleanup {
            // Only clears lightweight CALayer tiles; keeps the pooled NSGlassEffectView warm!
            self.rebuild_folder_overlay_layers();
        }

        if !still_running
            && let Some(timer) = self.ivars().anim_timer.borrow_mut().take() {
                timer.invalidate();
            }
        if let Some(cb) = present_done_cb {
            cb();
        }
    }

    fn emit(&self, action: LaunchpadAction) {
        let cb = self.ivars().state.borrow_mut().on_action.take();
        if let Some(ref f) = cb {
            f(action);
        }
        self.ivars().state.borrow_mut().on_action = cb;
    }

    fn context_folder_id(&self) -> Option<String> {
        match &self.ivars().state.borrow().context_subject {
            Some(ContextSubject::Folder { folder_id }) => Some(folder_id.clone()),
            _ => None,
        }
    }

    fn build_context_menu(&self, event: &NSEvent) -> Option<Retained<NSMenu>> {
        if self.ivars().state.borrow().settings_open {
            self.emit(LaunchpadAction::CloseSettings);
            return None;
        }
        if self.ivars().state.borrow().editing_folder_title {
            self.commit_folder_title_edit();
            return None;
        }
        let mtm = MainThreadMarker::from(self);
        let pt = self.convertPoint_fromView(event.locationInWindow(), None);
        let hit = self.hit_test(pt);

        let (subject, settings) = {
            let st = self.ivars().state.borrow();
            let subj = match hit {
                HitTarget::GridCell { page, index } => st
                    .layout
                    .pages
                    .get(page)
                    .and_then(|p| p.get(index))
                    .map(|item| match item {
                        GridItem::App { path } => ContextSubject::App {
                            path: path.clone(),
                            in_folder: None,
                        },
                        GridItem::Folder(f) => ContextSubject::Folder {
                            folder_id: f.id.clone(),
                        },
                    })
                    .unwrap_or(ContextSubject::Background),
                HitTarget::SearchResult(idx) => st
                    .search_results
                    .get(idx)
                    .map(|path| ContextSubject::App {
                        path: path.clone(),
                        in_folder: None,
                    })
                    .unwrap_or(ContextSubject::Background),
                HitTarget::FolderApp(idx) => st
                    .open_folder_id
                    .as_ref()
                    .and_then(|fid| {
                        st.layout
                            .find_folder(fid)
                            .and_then(|f| f.apps.get(idx))
                            .map(|path| ContextSubject::App {
                                path: path.clone(),
                                in_folder: Some(fid.clone()),
                            })
                    })
                    .unwrap_or(ContextSubject::Background),
                _ => ContextSubject::Background,
            };
            (subj, st.settings.clone())
        };

        self.ivars().state.borrow_mut().context_subject = Some(subject.clone());

        let lang = settings.language.resolve();
        let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Pano"));
        match subject {
            ContextSubject::App { in_folder, .. } => {
                self.add_menu_item(&menu, lang.pick("打开", "Open"), sel!(ctxOpenApp:), 0, false, mtm);
                self.add_menu_item(&menu, lang.pick("在访达中显示", "Show in Finder"), sel!(ctxRevealApp:), 0, false, mtm);
                if in_folder.is_some() {
                    self.add_menu_item(&menu, lang.pick("移出文件夹", "Remove from Folder"), sel!(ctxRemoveFromFolder:), 0, false, mtm);
                }
                self.add_menu_item(&menu, lang.pick("隐藏此应用", "Hide App"), sel!(ctxHideApp:), 0, false, mtm);
                menu.addItem(&NSMenuItem::separatorItem(mtm));
                self.add_menu_item(&menu, lang.pick("移到废纸篓…", "Move to Trash…"), sel!(ctxTrashApp:), 0, false, mtm);
            }
            ContextSubject::Folder { .. } => {
                self.add_menu_item(&menu, lang.pick("打开文件夹", "Open Folder"), sel!(ctxOpenFolder:), 0, false, mtm);
                self.add_menu_item(&menu, lang.pick("重命名文件夹", "Rename Folder"), sel!(ctxRenameFolder:), 0, false, mtm);
                menu.addItem(&NSMenuItem::separatorItem(mtm));
                self.add_menu_item(&menu, lang.pick("解散文件夹", "Dissolve Folder"), sel!(ctxDissolveFolder:), 0, false, mtm);
            }
            ContextSubject::Background => {
                let can_undo = self.ivars().state.borrow().can_undo_optimize;
                self.add_menu_item(&menu, lang.pick("刷新应用列表", "Refresh Apps"), sel!(ctxRefreshApps:), 0, false, mtm);
                self.add_menu_item(&menu, lang.pick("一键优化排版…", "Smart Organize…"), sel!(ctxOptimizeLayout:), 0, false, mtm);
                if can_undo {
                    self.add_menu_item(&menu, lang.pick("撤销上次整理", "Undo Last Organize"), sel!(ctxUndoOptimize:), 0, false, mtm);
                }
                menu.addItem(&NSMenuItem::separatorItem(mtm));

                let grid_title = lang.pick("网格布局", "Grid Layout");
                let grid_item = self.add_menu_item(&menu, grid_title, sel!(ctxNoop:), 0, false, mtm);
                let grid_sub = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(grid_title));
                self.add_menu_item(&grid_sub, lang.pick("6 × 4（大图标）", "6 × 4 (Large Icons)"), sel!(ctxGridPreset:), 0, settings.cols == 6 && settings.rows == 4, mtm);
                self.add_menu_item(&grid_sub, lang.pick("7 × 5（经典默认）", "7 × 5 (Classic Default)"), sel!(ctxGridPreset:), 1, settings.cols == 7 && settings.rows == 5, mtm);
                self.add_menu_item(&grid_sub, lang.pick("8 × 5（宽屏推荐）", "8 × 5 (Widescreen)"), sel!(ctxGridPreset:), 2, settings.cols == 8 && settings.rows == 5, mtm);
                self.add_menu_item(&grid_sub, lang.pick("8 × 6（高密度）", "8 × 6 (Compact)"), sel!(ctxGridPreset:), 3, settings.cols == 8 && settings.rows == 6, mtm);
                grid_item.setSubmenu(Some(&grid_sub));

                let corner_title = lang.pick("屏幕触发角", "Hot Corner");
                let corner_item = self.add_menu_item(&menu, corner_title, sel!(ctxNoop:), 0, false, mtm);
                let corner_sub = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(corner_title));
                self.add_menu_item(&corner_sub, lang.pick("关闭", "Off"), sel!(ctxHotCorner:), 0, settings.hot_corner == HotCorner::None, mtm);
                self.add_menu_item(&corner_sub, lang.pick("左上角", "Top Left"), sel!(ctxHotCorner:), 1, settings.hot_corner == HotCorner::TopLeft, mtm);
                self.add_menu_item(&corner_sub, lang.pick("右上角", "Top Right"), sel!(ctxHotCorner:), 2, settings.hot_corner == HotCorner::TopRight, mtm);
                self.add_menu_item(&corner_sub, lang.pick("左下角", "Bottom Left"), sel!(ctxHotCorner:), 3, settings.hot_corner == HotCorner::BottomLeft, mtm);
                self.add_menu_item(&corner_sub, lang.pick("右下角", "Bottom Right"), sel!(ctxHotCorner:), 4, settings.hot_corner == HotCorner::BottomRight, mtm);
                corner_item.setSubmenu(Some(&corner_sub));

                let lang_title = lang.pick("界面语言", "Language");
                let lang_item = self.add_menu_item(&menu, lang_title, sel!(ctxNoop:), 0, false, mtm);
                let lang_sub = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(lang_title));
                self.add_menu_item(&lang_sub, lang.pick("跟随系统（自动）", "Auto (Follow System)"), sel!(ctxLanguage:), 0, settings.language == AppLanguage::Auto, mtm);
                self.add_menu_item(&lang_sub, "简体中文", sel!(ctxLanguage:), 1, settings.language == AppLanguage::Zh, mtm);
                self.add_menu_item(&lang_sub, "English", sel!(ctxLanguage:), 2, settings.language == AppLanguage::En, mtm);
                lang_item.setSubmenu(Some(&lang_sub));

                menu.addItem(&NSMenuItem::separatorItem(mtm));
                self.add_menu_item(&menu, lang.pick("偏好设置…", "Settings…"), sel!(ctxOpenSettings:), 0, false, mtm);
                self.add_menu_item(&menu, lang.pick("导入原版启动台布局", "Import Classic Launchpad Layout"), sel!(ctxImportLegacy:), 0, false, mtm);
                self.add_menu_item(&menu, lang.pick("恢复默认布局", "Reset to Default Layout"), sel!(ctxResetLayout:), 0, false, mtm);
                menu.addItem(&NSMenuItem::separatorItem(mtm));
                self.add_menu_item(&menu, lang.pick("检查更新…", "Check for Updates…"), sel!(ctxCheckForUpdates:), 0, false, mtm);
                let auto_check_on = crate::ui::updater_ui::load_auto_check_pref();
                self.add_menu_item(
                    &menu,
                    lang.pick("自动检查更新（每天）", "Check for Updates Automatically (Daily)"),
                    sel!(ctxToggleAutoCheckUpdates:),
                    0,
                    auto_check_on,
                    mtm,
                );
                let ver = crate::ui::updater_ui::app_short_version();
                let about_title = match lang {
                    Lang::Zh => format!("关于 Pano (v{ver})…"),
                    Lang::En => format!("About Pano (v{ver})…"),
                };
                self.add_menu_item(&menu, &about_title, sel!(ctxAboutPano:), 0, false, mtm);
                menu.addItem(&NSMenuItem::separatorItem(mtm));
                self.add_menu_item(&menu, lang.pick("退出 Pano", "Quit Pano"), sel!(ctxQuit:), 0, false, mtm);
            }
        }

        Some(menu)
    }

    fn add_menu_item(
        &self,
        menu: &NSMenu,
        title: &str,
        action: Sel,
        tag: isize,
        checked: bool,
        mtm: MainThreadMarker,
    ) -> Retained<NSMenuItem> {
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(title),
                Some(action),
                &NSString::from_str(""),
            )
        };
        unsafe {
            item.setTarget(Some(self));
        }
        item.setTag(tag);
        if checked {
            item.setState(objc2_app_kit::NSControlStateValueOn);
        }
        menu.addItem(&item);
        item
    }
}

/// Returns a `CATransform3D` that scales uniformly about `(cx, cy)` even when a macOS
/// view-backed `CALayer` has `anchorPoint = (0, 0)`.
fn scale_about_point(scale: f64, cx: f64, cy: f64) -> CATransform3D {
    let t1 = CATransform3D::new_translation(-cx, -cy, 0.0);
    let s = CATransform3D::new_scale(scale, scale, 1.0);
    let t2 = CATransform3D::new_translation(cx, cy, 0.0);
    t1.concat(s).concat(t2)
}

#[inline]
fn smoothstep(edge0: f64, edge1: f64, x: f64) -> f64 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn rect_contains(r: CGRect, pt: CGPoint) -> bool {
    pt.x >= r.origin.x
        && pt.x <= r.origin.x + r.size.width
        && pt.y >= r.origin.y
        && pt.y <= r.origin.y + r.size.height
}

fn inset_rect(r: CGRect, dx: f64, dy: f64) -> CGRect {
    CGRect::new(
        CGPoint::new(r.origin.x + dx, r.origin.y + dy),
        CGSize::new(
            (r.size.width - dx * 2.0).max(0.0),
            (r.size.height - dy * 2.0).max(0.0),
        ),
    )
}

fn union_rect(a: CGRect, b: CGRect) -> CGRect {
    let min_x = a.origin.x.min(b.origin.x);
    let min_y = a.origin.y.min(b.origin.y);
    let max_x = (a.origin.x + a.size.width).max(b.origin.x + b.size.width);
    let max_y = (a.origin.y + a.size.height).max(b.origin.y + b.size.height);
    CGRect::new(
        CGPoint::new(min_x, min_y),
        CGSize::new((max_x - min_x).max(0.0), (max_y - min_y).max(0.0)),
    )
}
