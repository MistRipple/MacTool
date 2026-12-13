use super::*;

impl PanoLaunchpadView {
    pub(super) fn start_drag_visual(&self, source: &DragSource, pt: CGPoint) {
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
            DragSource::FolderApp {
                folder_id, index, ..
            }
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
            && let Some(node) = layers.main_tiles.get(fp).and_then(|p| p.get(fi))
        {
            node.set_mini_icon_hidden(mini_idx, true);
        }
        CATransaction::commit();
    }

    pub(super) fn update_drag_visual(&self, pt: CGPoint, intent: Option<&DropIntent>) {
        let (
            gm,
            fm_opt,
            prev_merge,
            prev_reflow,
            prev_freflow,
            scale,
            drag_src,
            open_fid,
            per_page,
        ) = {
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
            Some(DropIntent::MergeIntoFolder { page, target_index }) => {
                Some((*page, *target_index))
            }
            _ => None,
        };
        let new_reflow = match intent {
            Some(DropIntent::ReorderMain { page, insert_index }) => {
                let land = match &drag_src {
                    Some(DragSource::MainGrid {
                        origin:
                            DragOrigin::MainGrid {
                                page: sp,
                                index: si,
                            },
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
                    && let Some(node) = layers.main_tiles.get(op).and_then(|p| p.get(oi))
                {
                    node.set_merge_target(false);
                }
                if let Some((np, ni)) = new_merge
                    && let Some(node) = layers.main_tiles.get(np).and_then(|p| p.get(ni))
                {
                    node.set_merge_target(true);
                }
            }

            if let Some((old_p, _)) = prev_reflow
                && new_reflow.is_none_or(|(np, _)| np != old_p)
                && let Some(page_nodes) = layers.main_tiles.get(old_p)
            {
                for node in page_nodes {
                    node.set_drag_shift(0.0, 0.0, true);
                }
            }

            if let Some((dst_page, land_slot)) = new_reflow {
                if let Some(page_nodes) = layers.main_tiles.get(dst_page) {
                    let same_page_src = match &drag_src {
                        Some(DragSource::MainGrid {
                            origin:
                                DragOrigin::MainGrid {
                                    page: sp,
                                    index: si,
                                },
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
                let (icon_y_local, _, _, _) =
                    tile_layer::tile_vertical_layout(cell.size.height, gm.icon_size);
                let plate_size = gm.icon_size * 0.88;
                let plate_x = cell.origin.x + (cell.size.width - plate_size) * 0.5;
                let plate_y = cell.origin.y + icon_y_local + (gm.icon_size - plate_size) * 0.5;
                layers.insertion_bar_layer.setFrame(CGRect::new(
                    CGPoint::new(plate_x, plate_y),
                    CGSize::new(plate_size, plate_size),
                ));
                layers
                    .insertion_bar_layer
                    .setCornerRadius(plate_size * 0.225);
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
                let (icon_y_local, _, _, _) =
                    tile_layer::tile_vertical_layout(fm.cell_h, fm.icon_size);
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

    pub(super) fn clear_drag_visual_taking_ghost(
        &self,
        source: &DragSource,
    ) -> Option<Retained<CALayer>> {
        let (prev_merge, prev_reflow, folder_mini_restore) = {
            let mut st = self.ivars().state.borrow_mut();
            st.prev_folder_reflow = None;
            let restore = match source {
                DragSource::FolderApp {
                    folder_id, index, ..
                }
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
            (
                st.prev_merge_target.take(),
                st.prev_reflow_slot.take(),
                restore,
            )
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
            && let Some(node) = layers.main_tiles.get(op).and_then(|p| p.get(oi))
        {
            node.set_merge_target(false);
        }
        if let Some((rp, _)) = prev_reflow
            && let Some(page_nodes) = layers.main_tiles.get(rp)
        {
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
            && let Some(node) = layers.main_tiles.get(fp).and_then(|p| p.get(fi))
        {
            node.set_mini_icon_hidden(mini_idx, false);
        }
        CATransaction::commit();
        floating
    }

    pub(super) fn grid_item_key(item: &GridItem) -> String {
        match item {
            GridItem::App { path } => format!("a:{path}"),
            GridItem::Folder(f) => format!("f:{}", f.id),
        }
    }

    /// Snapshots live onscreen GPU positions of every tile on the active page (sampling
    /// `presentationLayer` so in-flight reflows transition seamlessly with zero snap-back).
    pub(super) fn capture_main_tile_positions(
        &self,
    ) -> (usize, HashMap<String, (CGPoint, Option<CGPoint>)>) {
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
    pub(super) fn capture_folder_tile_positions(&self) -> HashMap<String, CGPoint> {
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
    pub(super) fn apply_main_flip_animations(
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
                && lk == key
            {
                let cell = Self::cell_rect(&gm, idx);
                let icon_rect = Self::icon_rect_in_cell(cell, gm.icon_size);
                let icon_cx = icon_rect.origin.x + icon_rect.size.width * 0.5;
                let icon_cy = icon_rect.origin.y + icon_rect.size.height * 0.5;
                let dx = drop_pt.x - icon_cx;
                let dy = drop_pt.y - icon_cy;
                let from_root = CGPoint::new(node.root_base_pos.x + dx, node.root_base_pos.y + dy);
                let from_glass = node.glass_base_pos.map(|gb| {
                    CGPoint::new(
                        gb.x + dx + (page as f64 - st.scroll_offset) * page_w,
                        gb.y + dy,
                    )
                });
                node.animate_flip_from(from_root, from_glass, tile_layer::motion::DUR_REFLOW);
                node.animate_land_scale(
                    tile_layer::motion::DRAG_LIFT_SCALE,
                    tile_layer::motion::DUR_REFLOW,
                );
                continue;
            }
            if let Some(afid) = absorb_folder_id
                && matches!(item, GridItem::Folder(f) if f.id == afid)
            {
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
    pub(super) fn apply_folder_flip_animations(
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
        for (idx, (path, node)) in folder
            .apps
            .iter()
            .zip(layers.folder_tiles.iter())
            .enumerate()
        {
            if let Some((lp, drop_pt)) = landed_app
                && lp == path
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
                let icon_rect = Self::icon_rect_in_cell(cell, fm.icon_size);
                let dx = drop_pt.x - (icon_rect.origin.x + icon_rect.size.width * 0.5);
                let dy = drop_pt.y - (icon_rect.origin.y + icon_rect.size.height * 0.5);
                let from_root = CGPoint::new(node.root_base_pos.x + dx, node.root_base_pos.y + dy);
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

    pub(super) fn schedule_remove_ghost(ghost: Retained<CALayer>, delay_secs: f64) {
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
                ) && let Some(idx) = st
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
            && let Some(dl) = layers.drag_host_view.layer()
        {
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

    pub(super) fn compute_drop_intent(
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
                let row = (((pt.y + st.folder_scroll_y - fm.grid_rect.origin.y) / fm.cell_h).floor()
                    as isize)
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
                Some(DropIntent::ReorderFolder {
                    insert_index: insert_idx,
                })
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
                    && let Some(items) = page_items
                {
                    let folder_merge_rect = |s: usize| -> CGRect {
                        let c = Self::cell_rect(&gm, s);
                        let ir = Self::icon_rect_in_cell(c, gm.icon_size);
                        // Generous drop target covering the entire folder bubble + label + halo
                        // so dragging an App directly onto a collapsed Folder feels effortless
                        // and never makes the folder dodge away before locking merge!
                        let half_pad_x = ((c.size.width - ir.size.width) * 0.30).clamp(16.0, 44.0);
                        let top_y = (ir.origin.y - 16.0).max(c.origin.y + 2.0);
                        let bot_y = (c.origin.y + c.size.height - 8.0)
                            .max(ir.origin.y + ir.size.height + 16.0);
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
                        && rp == dst_page
                    {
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

    pub(super) fn finish_drag(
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
                    DropIntent::ReorderMain {
                        page: dp,
                        insert_index: di,
                    },
                ) => {
                    let item_key = Self::grid_item_key(&item);
                    changed = match origin {
                        DragOrigin::MainGrid {
                            page: sp,
                            index: si,
                        } => st.layout.move_item(sp, si, dp, di, per_page),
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
                    DropIntent::MergeIntoFolder {
                        page: dp,
                        target_index: ti,
                    },
                ) => {
                    let merged_fid = match origin {
                        DragOrigin::MainGrid {
                            page: sp,
                            index: si,
                        } => st.layout.drop_app_onto_target(sp, si, dp, ti),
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
                        DragOrigin::MainGrid {
                            page: sp,
                            index: si,
                        } => st.layout.insert_app_into_folder_at(sp, si, &folder_id, di),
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
                    DragSource::FolderApp {
                        folder_id,
                        index: si,
                        app_path,
                    },
                    DropIntent::ReorderFolder { insert_index: di },
                ) => {
                    if st.layout.reorder_in_folder(&folder_id, si, di) {
                        changed = true;
                        folder_changed = true;
                        landed_folder_app = Some(app_path);
                    }
                }
                (
                    DragSource::FolderApp {
                        folder_id,
                        app_path,
                        ..
                    },
                    DropIntent::PullOutOfFolder,
                ) => {
                    if st
                        .layout
                        .remove_app_from_folder(&folder_id, &app_path, per_page)
                    {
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
                    CGPoint::new(
                        r.origin.x + r.size.width * 0.5,
                        r.origin.y + r.size.height * 0.5,
                    )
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
}
