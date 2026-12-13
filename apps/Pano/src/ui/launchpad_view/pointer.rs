use super::*;

impl PanoLaunchpadView {
    pub(super) fn handle_mouse_down(&self, event: &NSEvent) {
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

        let track_long_press = matches!(hit, HitTarget::GridCell { .. } | HitTarget::FolderApp(_));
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

    pub(super) fn handle_mouse_dragged(&self, event: &NSEvent) {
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
                    && rect_contains(fm.panel_rect, pt)
                {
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
                    DragSource::MainIntoOpenFolder { .. } | DragSource::FolderApp { .. } => {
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
                                    && pt.y
                                        > fm.panel_rect.origin.y + fm.panel_rect.size.height
                                            - edge_h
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
                                let approaching_spring_folder =
                                    matches!(drag.source, DragSource::MainIntoOpenFolder { .. })
                                        && !drag.entered_open_folder;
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

    pub(super) fn handle_scroll_wheel(&self, event: &NSEvent) {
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

                if phase.contains(NSEventPhase::Ended) || phase.contains(NSEventPhase::Cancelled) {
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
}
