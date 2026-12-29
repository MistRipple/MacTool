use super::*;

/// A page owns its layer and any glass views attached to the native strip.
pub(super) struct GridPage {
    root: Retained<CALayer>,
    pub(super) nodes: Vec<TileNode>,
}

impl Drop for GridPage {
    fn drop(&mut self) {
        for node in &self.nodes {
            if let Some(glass) = &node.glass_view {
                glass.removeFromSuperview();
            }
        }
        self.root.removeFromSuperlayer();
    }
}

impl SceneLayers {
    pub(super) fn tile_style(&self, scale: f64) -> TileStyle {
        TileStyle {
            scale,
            theme: self.backdrop.theme(),
        }
    }

    pub(super) fn refresh_tile_styles(&self, scale: f64) {
        let style = self.tile_style(scale);
        for node in self
            .grid_pages
            .values()
            .flat_map(|page| &page.nodes)
            .chain(&self.search_tiles)
            .chain(self.folder_tiles.values())
        {
            node.refresh_style(style);
        }
        for label in self.folder_title.iter().chain(&self.empty_search_label) {
            label.redraw(style);
        }
    }

    fn color_page_dots(&self, current: usize) {
        let theme = self.backdrop.theme();
        for (index, dot) in self.dot_layers.iter().enumerate() {
            let alpha = if index == current { 0.96 } else { 0.34 };
            dot.setBackgroundColor(Some(&tile_layer::foreground(theme, alpha).CGColor()));
        }
    }

    fn page_ready(&self, state: &ViewState, index: usize) -> bool {
        self.grid_pages
            .get(&index)
            .is_some_and(|page| page.nodes.len() == state.layout.pages[index].len())
    }

    pub(super) fn page_tiles(&self, index: usize) -> Option<&[TileNode]> {
        self.grid_pages
            .get(&index)
            .map(|page| page.nodes.as_slice())
    }
}

/// The strip can overscroll at either edge. A fractional offset exposes two pages.
/// Include one row outside each edge, even while the content bounces.
fn folder_window(offset: f64, rows: usize, cols: usize, len: usize) -> std::ops::Range<usize> {
    let first = (offset.floor() as usize).saturating_sub(1);
    let end = (offset.ceil() as usize).saturating_add(rows + 1);
    first.saturating_mul(cols).min(len)..end.saturating_mul(cols).min(len)
}

#[test]
fn folder_window_handles_bounce_and_partial_last_rows() {
    assert_eq!(folder_window(-0.25, 5, 7, 300), 0..42);
    assert_eq!(folder_window(7.2, 5, 7, 300), 42..98);
    assert_eq!(folder_window(38., 5, 7, 300), 259..300);
    assert_eq!(folder_window(0., 5, 7, 0), 0..0);
}

fn visible_pages(offset: f64, count: usize) -> std::ops::Range<usize> {
    if count == 0 {
        return 0..0;
    }
    let x = offset.clamp(0.0, (count - 1) as f64);
    x.floor() as usize..x.ceil() as usize + 1
}

impl PanoLaunchpadView {
    pub(super) fn resize_tiles(&self, grid: &GridMetrics) {
        let width = self.bounds().size.width;
        let state = self.ivars().state.borrow();
        let has_folder = state.open_folder_id.is_some();
        let mut scene = self.ivars().layers.borrow_mut();
        let Some(layers) = scene.as_mut() else { return };
        let style = layers.tile_style(state.backing_scale);
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        let resize = |nodes: &mut [TileNode], page: usize| {
            let offset = page as f64 * width;
            for (index, node) in nodes.iter_mut().enumerate() {
                node.resize(Self::cell_rect(grid, index), offset, grid.icon_size, style);
                if state.jiggle_mode && node.glass_view.is_some() {
                    node.set_jiggle(true, page * 40 + index);
                }
            }
        };
        for (&page, tiles) in &mut layers.grid_pages {
            resize(&mut tiles.nodes, page);
        }
        resize(&mut layers.search_tiles, 0);
        drop(scene);
        drop(state);
        if has_folder {
            self.update_folder_overlay_layers(true);
            self.sync_folder_overlay_layers_only();
        }
        CATransaction::commit();
    }

    pub fn finish_icon_scale_preview(&self) {
        let mut state = self.ivars().state.borrow_mut();
        if !matches!(state.icon_refresh, IconRefresh::Preview) {
            return;
        }
        state.icon_refresh = IconRefresh::Rendering;
        if state.present_target >= 0.5 {
            drop(state);
            self.ensure_anim_timer();
        }
    }

    pub(super) fn refresh_scaled_icons(&self) -> bool {
        let mut state = self.ivars().state.borrow_mut();
        if !matches!(state.icon_refresh, IconRefresh::Rendering) || state.present_target < 0.5 {
            return false;
        }
        let mut scene = self.ivars().layers.borrow_mut();
        let Some(layers) = scene.as_mut() else {
            return false;
        };
        let size = self.grid_metrics(&state).icon_size;
        let target = size * state.backing_scale;
        let deadline = Instant::now() + std::time::Duration::from_millis(2);
        let mut pages: Vec<_> = layers.grid_pages.iter_mut().collect();
        pages.sort_unstable_by_key(|(index, _)| index.abs_diff(state.current_page));
        let mut more = false;
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        for node in layers
            .folder_tiles
            .values_mut()
            .chain(&mut layers.search_tiles)
            .chain(pages.into_iter().flat_map(|(_, page)| &mut page.nodes))
        {
            let TileId::App(path) = &node.id else {
                continue;
            };
            if node.raster_size == size {
                continue;
            }
            if let Some(icon) = state.icon_cache.cgimage_for_app(path, target) {
                tile_layer::set_layer_cgimage_exact(&node.icon_holder, &icon);
            }
            node.raster_size = size;
            if Instant::now() >= deadline {
                more = true;
                break;
            }
        }
        if !more {
            state.icon_refresh = IconRefresh::Idle;
        }
        CATransaction::commit();
        more
    }

    /// Replace grid geometry and the currently visible page layers in a single transaction.
    pub(super) fn rebuild_grid(&self) {
        autoreleasepool(|_| self.rebuild_grid_inner());
    }

    fn rebuild_grid_inner(&self) {
        let bounds = self.bounds();
        let mut st = self.ivars().state.borrow_mut();
        let scale = st.backing_scale;
        st.grid_dirty = false;
        st.last_grid_bounds = bounds.size;
        st.last_grid_scale = scale;
        let page_count = st.layout.pages.len().max(1);

        let mut layers_opt = self.ivars().layers.borrow_mut();
        let Some(ref mut layers) = *layers_opt else {
            return;
        };

        CATransaction::begin();
        CATransaction::setDisableActions(true);

        layers.grid_pages.clear();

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

        self.mount_visible_pages(&mut st, layers, bounds);

        // Rebuild bottom page dots
        if let Some(old) = unsafe { layers.page_dots_layer.sublayers() } {
            let to_remove: Vec<Retained<CALayer>> = old.iter().collect();
            for sub in to_remove {
                sub.removeFromSuperlayer();
            }
        }
        layers.dot_layers.clear();
        for dr in self.page_dot_rects(st.layout.pages.len()) {
            let dot = CALayer::layer();
            dot.setFrame(dr);
            dot.setCornerRadius(dr.size.width * 0.5);
            layers.page_dots_layer.addSublayer(&dot);
            layers.dot_layers.push(dot);
        }
        layers.color_page_dots(st.current_page);

        CATransaction::commit();
    }

    /// Retain at most the nearest three pages during a swipe. Fully populate
    /// both visible pages before committing the translation, even on a jump.
    fn mount_visible_pages(&self, st: &mut ViewState, layers: &mut SceneLayers, bounds: CGRect) {
        let center =
            (st.scroll_offset.round() as usize).min(st.layout.pages.len().saturating_sub(1));
        layers
            .grid_pages
            .retain(|&index, _| index.abs_diff(center) <= 1);
        for index in visible_pages(st.scroll_offset, st.layout.pages.len()) {
            if !layers.page_ready(st, index) {
                self.fill_page(st, layers, index, bounds, None);
            }
        }
    }

    /// Memory pressure can discard adjacent pages without interrupting an active swipe.
    pub(in crate::ui) fn discard_offscreen_pages(&self) {
        let st = self.ivars().state.borrow();
        let visible = visible_pages(st.scroll_offset, st.layout.pages.len());
        if let Some(layers) = self.ivars().layers.borrow_mut().as_mut() {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            layers.grid_pages.retain(|index, _| visible.contains(index));
            CATransaction::commit();
        }
    }

    /// Use a small portion of the existing opening animation to prepare neighbors.
    /// Never start a timer or render the rest of the catalog in the background.
    pub(super) fn prepare_adjacent_tiles(&self) {
        let mut st = self.ivars().state.borrow_mut();
        if st.present_target < 0.5 || st.swiping || st.drag.is_some() || st.layout.pages.len() < 2 {
            return;
        }
        let mut scene = self.ivars().layers.borrow_mut();
        let Some(layers) = scene.as_mut() else { return };
        let center =
            (st.scroll_offset.round() as usize).min(st.layout.pages.len().saturating_sub(1));
        let deadline = Instant::now() + std::time::Duration::from_millis(2);
        for index in center.saturating_sub(1)..=(center + 1).min(st.layout.pages.len() - 1) {
            if layers.page_ready(&st, index) {
                continue;
            }
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            self.fill_page(&mut st, layers, index, self.bounds(), Some(deadline));
            CATransaction::commit();
            if Instant::now() >= deadline {
                break;
            }
        }
    }

    fn fill_page(
        &self,
        st: &mut ViewState,
        layers: &mut SceneLayers,
        page_idx: usize,
        bounds: CGRect,
        deadline: Option<Instant>,
    ) {
        let mtm = MainThreadMarker::from(self);
        let gm = self.grid_metrics(st);
        let scale = st.backing_scale;
        let style = layers.tile_style(scale);
        let items = &st.layout.pages[page_idx];
        let page_offset_x = page_idx as f64 * bounds.size.width;
        let page = layers.grid_pages.entry(page_idx).or_insert_with(|| {
            let root = CALayer::layer();
            root.setFrame(CGRect::new(CGPoint::new(page_offset_x, 0.0), bounds.size));
            if let Some(sl) = layers.pages_strip_view.layer() {
                sl.addSublayer(&root);
            }
            GridPage {
                root,
                nodes: Vec::with_capacity(items.len()),
            }
        });
        for (idx, item) in items.iter().enumerate().skip(page.nodes.len()) {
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
                        path,
                        cell,
                        gm.icon_size,
                        icon_cg.as_ref(),
                        name,
                        tile_layer::is_uninstallable_app(path),
                        style,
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
                        folder,
                        style,
                        Some(&layers.pages_strip_view),
                        mtm,
                    )
                }
            };
            if let Some(ref d) = st.drag
                && d.active
            {
                match &d.source {
                    DragSource::MainGrid {
                        origin:
                            DragOrigin::MainGrid {
                                page: sp,
                                index: si,
                            },
                        ..
                    }
                    | DragSource::MainIntoOpenFolder {
                        origin:
                            DragOrigin::MainGrid {
                                page: sp,
                                index: si,
                            },
                        ..
                    } if *sp == page_idx && *si == idx => {
                        node.set_hidden_for_drag(true);
                    }
                    DragSource::FolderApp {
                        folder_id,
                        index: mi,
                        ..
                    }
                    | DragSource::MainGrid {
                        origin:
                            DragOrigin::Folder {
                                folder_id,
                                index: mi,
                            },
                        ..
                    }
                    | DragSource::MainIntoOpenFolder {
                        origin:
                            DragOrigin::Folder {
                                folder_id,
                                index: mi,
                            },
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
            if st.current_page == page_idx && st.selected_index == Some(idx) {
                node.set_selected(true);
            }
            page.root.addSublayer(&node.root);
            page.nodes.push(node);
            if deadline.is_some_and(|limit| Instant::now() >= limit) {
                break;
            }
        }
    }

    pub(super) fn rebuild_search_results_layers(&self) {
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
        layers.empty_search_label = None;

        layers.pages_viewport_view.setHidden(searching);
        layers.page_dots_layer.setHidden(searching);
        layers.search_results_layer.setHidden(!searching);

        if searching {
            let style = layers.tile_style(scale);
            if results.is_empty() {
                let b = self.bounds();
                let empty_rect = CGRect::new(
                    CGPoint::new(0.0, b.size.height * 0.44),
                    CGSize::new(b.size.width, 32.0),
                );
                let msg = TileLabel::new(
                    i18n::t("未找到匹配的应用", "No matching apps").to_owned(),
                    empty_rect,
                    18.0,
                    LabelWeight::Regular,
                    style,
                );
                msg.layer.setOpacity(0.68);
                layers.search_results_layer.addSublayer(&msg.layer);
                layers.empty_search_label = Some(msg);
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
                        path,
                        cell,
                        gm.icon_size,
                        icon_cg.as_ref(),
                        name,
                        false,
                        style,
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

    pub(super) fn rebuild_folder_overlay_layers(&self) {
        self.update_folder_overlay_layers(false);
    }

    fn update_folder_overlay_layers(&self, resizing: bool) {
        let mut st = self.ivars().state.borrow_mut();
        let scale = st.backing_scale;
        let editing_title = st.editing_folder_title;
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
        if let Some(old_title) = layers.folder_title.take() {
            old_title.layer.removeFromSuperlayer();
        }
        if !resizing {
            for (_, node) in std::mem::take(&mut layers.folder_tiles) {
                node.root.removeFromSuperlayer();
            }
        }
        layers.folder_drop_slot_layer.setHidden(true);

        if let Some(fm) = fm_opt
            && let Some(folder) = st
                .open_folder_id
                .as_ref()
                .and_then(|id| st.layout.find_folder(id))
        {
            if !editing_title {
                let title_font = (self.bounds().size.height * 0.021).clamp(22.0, 30.0);
                let title = TileLabel::new(
                    folder.name.clone(),
                    fm.title_rect,
                    title_font,
                    LabelWeight::Medium,
                    layers.tile_style(scale),
                );
                if let Some(host_l) = layers.folder_host_view.layer() {
                    host_l.addSublayer(&title.layer);
                }
                layers.folder_title = Some(title);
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
                    layers
                        .folder_content_layer
                        .setFrame(CGRect::new(CGPoint::new(0.0, 0.0), fm.panel_rect.size));
                }
                layers.folder_panel_rect_cached = fm.panel_rect;
            }

            let pad_y = (fm.grid_rect.origin.y - fm.panel_rect.origin.y).max(0.0);
            let content_h =
                (fm.total_rows as f64 * fm.cell_h + pad_y * 2.0).max(fm.panel_rect.size.height);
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

            if resizing {
                let style = layers.tile_style(scale);
                for (&index, node) in &mut layers.folder_tiles {
                    node.resize(Self::folder_cell(&fm, index), 0.0, fm.icon_size, style);
                }
            }
            Self::mount_folder_rows(&mut st, layers, &fm);
            Self::sync_folder_edge_fade_mask(layers, &fm, scroll_y);
        }

        CATransaction::commit();
    }

    fn folder_cell(fm: &FolderOverlayMetrics, index: usize) -> CGRect {
        CGRect::new(
            CGPoint::new(
                fm.grid_rect.origin.x - fm.panel_rect.origin.x
                    + (index % fm.cols) as f64 * fm.cell_w,
                fm.grid_rect.origin.y - fm.panel_rect.origin.y
                    + (index / fm.cols) as f64 * fm.cell_h,
            ),
            CGSize::new(fm.cell_w, fm.cell_h),
        )
    }

    fn mount_folder_rows(st: &mut ViewState, layers: &mut SceneLayers, fm: &FolderOverlayMetrics) {
        let active_folder_drag_idx = st.drag.as_ref().and_then(|d| {
            if d.active {
                d.source
                    .same_open_folder_index(st.open_folder_id.as_deref())
            } else {
                None
            }
        });

        let selected_idx = st.selected_index;
        let jiggle = st.jiggle_mode;
        let scale = st.backing_scale;
        let style = layers.tile_style(scale);
        let Some(folder) = st
            .open_folder_id
            .as_ref()
            .and_then(|id| st.layout.find_folder(id))
        else {
            return;
        };
        let range = folder_window(
            st.folder_scroll_y / fm.cell_h,
            fm.visible_rows,
            fm.cols,
            folder.apps.len(),
        );
        layers.folder_tiles.retain(|idx, node| {
            let keep = range.contains(idx) || Some(*idx) == active_folder_drag_idx;
            if !keep {
                node.root.removeFromSuperlayer();
            }
            keep
        });
        for idx in range {
            if layers.folder_tiles.contains_key(&idx) {
                continue;
            }
            let path = &folder.apps[idx];
            let cell = Self::folder_cell(fm, idx);
            let name = st
                .apps
                .get(path)
                .map(|a| a.effective_name(&st.layout.custom_names).to_string())
                .unwrap_or_default();
            let icon_cg = st.icon_cache.cgimage_for_app(path, fm.icon_size * scale);
            let node = tile_layer::build_app_tile_cg(
                path,
                cell,
                fm.icon_size,
                icon_cg.as_ref(),
                name,
                tile_layer::is_uninstallable_app(path),
                style,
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
            layers.folder_tiles.insert(idx, node);
        }
    }

    pub(super) fn sync_folder_edge_fade_mask(
        layers: &SceneLayers,
        fm: &FolderOverlayMetrics,
        scroll_y: f64,
    ) {
        if fm.max_scroll_y <= 0.5 {
            unsafe {
                layers.folder_content_layer.setMask(None);
            }
            return;
        }
        let mask = &layers.folder_scroll_mask_layer;
        mask.setFrame(CGRect::new(CGPoint::new(0.0, 0.0), fm.panel_rect.size));
        let top_a = if scroll_y > 2.0 { 0.0 } else { 1.0 };
        let bot_a = if scroll_y < fm.max_scroll_y - 2.0 {
            0.0
        } else {
            1.0
        };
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

    pub(super) fn apply_folder_scroll_transform(&self) {
        let (scroll_y, scale, fm_opt) = {
            let st = self.ivars().state.borrow();
            (
                st.folder_scroll_y,
                st.backing_scale.max(1.0),
                self.folder_overlay_metrics_for_state(&st),
            )
        };
        if let Some(ref mut layers) = *self.ivars().layers.borrow_mut() {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            layers
                .folder_scroll_layer
                .setPosition(CGPoint::new(0.0, tile_layer::snap_px(-scroll_y, scale)));
            if let Some(fm) = fm_opt {
                Self::mount_folder_rows(&mut self.ivars().state.borrow_mut(), layers, &fm);
                Self::sync_folder_edge_fade_mask(layers, &fm, scroll_y);
            }
            CATransaction::commit();
        }
    }

    pub(super) fn set_jiggle_mode(&self, active: bool) {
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
            for (&p_idx, page) in &layers.grid_pages {
                for (i_idx, node) in page.nodes.iter().enumerate() {
                    node.set_jiggle(active, p_idx * 40 + i_idx);
                }
            }
            for (&idx, node) in &layers.folder_tiles {
                node.set_jiggle(active, idx);
            }
            CATransaction::commit();
        }
    }

    pub(super) fn confirm_uninstall_app(&self, path: String) {
        self.emit(LaunchpadAction::UninstallApp(path));
    }

    /// Translate the strip without relaying out already mounted tiles.
    pub(super) fn apply_page_strip_transform(&self) {
        let bounds = self.bounds();
        let mut st = self.ivars().state.borrow_mut();
        let tx = tile_layer::snap_px(
            -st.scroll_offset * bounds.size.width,
            st.backing_scale.max(1.0),
        );
        if let Some(ref mut layers) = *self.ivars().layers.borrow_mut() {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            self.mount_visible_pages(&mut st, layers, bounds);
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

    pub(super) fn sync_page_dots(&self) {
        let cur = self.ivars().state.borrow().current_page;
        if let Some(ref layers) = *self.ivars().layers.borrow() {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            layers.color_page_dots(cur);
            CATransaction::commit();
        }
    }

    pub(super) fn sync_folder_overlay_anim(&self) {
        self.sync_folder_overlay_layers_only();
        self.apply_present_frame();
    }

    pub(super) fn sync_folder_overlay_layers_only(&self) {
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
        let panel_opacity = if raw_panel_op > 0.998 {
            1.0
        } else {
            raw_panel_op
        };
        let title_op = smoothstep(0.18, 0.78, anim) as f32;

        if let Some(ref layers) = *self.ivars().layers.borrow() {
            CATransaction::begin();
            CATransaction::setDisableActions(true);

            layers.folder_dim_layer.setHidden(!dim_visible);
            layers.folder_host_view.setHidden(!visible);
            layers
                .folder_dim_layer
                .setOpacity((dim_level * backdrop_op) as f32);

            if let Some(ref title) = layers.folder_title {
                title
                    .layer
                    .setOpacity(if title_op > 0.998 { 1.0 } else { title_op });
            }
            if let Some(fl) = layers.folder_host_view.layer() {
                fl.setOpacity(panel_opacity);
                fl.setTransform(morph_transform);
            }
            CATransaction::commit();
        }
    }

    pub(super) fn sync_selection_visuals(&self) {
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
            for (&i, node) in &layers.folder_tiles {
                node.set_selected(st.selected_index == Some(i));
            }
        } else {
            for (&p, page) in &layers.grid_pages {
                for (i, node) in page.nodes.iter().enumerate() {
                    node.set_selected(p == st.current_page && st.selected_index == Some(i));
                }
            }
        }
        CATransaction::commit();
    }

    pub(super) fn set_tile_pressed(&self, target: &TileTarget, pressed: bool) {
        let layers = self.ivars().layers.borrow();
        let Some(node) = layers.as_ref().and_then(|l| l.node(target.slot)) else {
            return;
        };
        if node.id == target.id {
            CATransaction::begin();
            CATransaction::setAnimationDuration(0.06);
            node.set_pressed(pressed);
            CATransaction::commit();
        }
    }

    // ---- Drag Visuals on GPU ----
}

#[cfg(test)]
mod tests {
    use super::visible_pages;

    #[test]
    fn page_window_tracks_swipes_jumps_and_bounce() {
        assert_eq!(visible_pages(1.0, 0), 0..0);
        assert_eq!(visible_pages(-0.125, 6), 0..1);
        assert_eq!(visible_pages(1.0, 6), 1..2);
        assert_eq!(visible_pages(2.25, 6), 2..4);
        assert_eq!(visible_pages(5.2, 6), 5..6);
        assert_eq!(visible_pages(432.5, 1000), 432..434);
    }
}
