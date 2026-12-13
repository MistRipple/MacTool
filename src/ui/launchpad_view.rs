use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::time::Instant;

use block2::RcBlock;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{
    AnyThread, DeclaredClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send,
    sel,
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
    CAGradientLayer, CALayer, CAMediaTimingFunction, CATransaction, CATransform3D,
    kCACornerCurveContinuous, kCAMediaTimingFunctionEaseOut,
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
    MainGrid { origin: DragOrigin, item: GridItem },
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
            DragSource::FolderApp {
                folder_id, index, ..
            } if folder_id == open_id => Some(*index),
            DragSource::MainIntoOpenFolder {
                origin:
                    DragOrigin::Folder {
                        folder_id: src_fid,
                        index,
                    },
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

mod animation;
mod drag;
mod folders;
mod geometry;
mod menu;
mod navigation;
mod presentation;
mod scene;
mod tiles;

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
                && st.layout.find_folder(fid).is_none()
            {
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
            (
                !st.search_query.trim().is_empty(),
                st.open_folder_id.is_some(),
            )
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

    fn emit(&self, action: LaunchpadAction) {
        let cb = self.ivars().state.borrow_mut().on_action.take();
        if let Some(ref f) = cb {
            f(action);
        }
        self.ivars().state.borrow_mut().on_action = cb;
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
