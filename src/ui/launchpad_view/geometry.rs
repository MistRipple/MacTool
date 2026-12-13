use super::*;

impl PanoLaunchpadView {
    pub(super) fn find_folder_grid_slot(st: &ViewState, folder_id: &str) -> Option<(usize, usize)> {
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

    pub(super) fn search_pill_rect(&self) -> CGRect {
        let b = self.bounds();
        let w = (b.size.width * 0.125)
            .clamp(240.0, 304.0)
            .min((b.size.width - 80.0).max(160.0));
        let h = 34.0;
        // Comfortable vertical breathing space from top edge (safely clears MacBook notches & feels balanced on 5K)
        let y = (b.size.height * 0.045).clamp(44.0, 68.0);
        CGRect::new(CGPoint::new((b.size.width - w) * 0.5, y), CGSize::new(w, h))
    }

    pub(super) fn search_right_btn_rect(&self, pill: CGRect) -> CGRect {
        CGRect::new(
            CGPoint::new(pill.origin.x + pill.size.width - 30.0, pill.origin.y + 5.0),
            CGSize::new(24.0, 24.0),
        )
    }

    pub(super) fn grid_metrics(&self, st: &ViewState) -> GridMetrics {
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

    pub(super) fn cell_rect(m: &GridMetrics, index: usize) -> CGRect {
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

    pub(super) fn icon_rect_in_cell(cell: CGRect, icon_size: f64) -> CGRect {
        let (icon_y_local, _, _, _) = tile_layer::tile_vertical_layout(cell.size.height, icon_size);
        let ix = cell.origin.x + (cell.size.width - icon_size) * 0.5;
        let iy = cell.origin.y + icon_y_local;
        CGRect::new(CGPoint::new(ix, iy), CGSize::new(icon_size, icon_size))
    }

    pub(super) fn page_dot_rects(&self, page_count: usize) -> Vec<CGRect> {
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

    pub(super) fn folder_overlay_metrics(&self) -> Option<FolderOverlayMetrics> {
        let st = self.ivars().state.borrow();
        self.folder_overlay_metrics_for_state(&st)
    }

    /// LaunchOS-grade adaptive folder panel geometry:
    /// - Width & column count match the main grid (`cols = settings.cols`, e.g. 7 columns)
    /// - Height adapts cleanly to actual rows (`1..=settings.rows`, e.g. 1-row bar for 4 apps,
    ///   full 5-row viewport card for 29–35 apps), with smooth vertical scroll for > 35 apps!
    pub(super) fn folder_overlay_metrics_for_state(
        &self,
        st: &ViewState,
    ) -> Option<FolderOverlayMetrics> {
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
                (py - title_h.round() - title_gap_to_panel)
                    .max(min_title_y)
                    .round(),
            ),
            CGSize::new(title_w, title_h.round()),
        );

        let grid_rect = CGRect::new(
            CGPoint::new(px + inner_pad_x, py + pad_y),
            CGSize::new(grid_w_exact, visible_rows as f64 * cell_h),
        );
        let avail_h = (cell_h - 32.0).max(46.0);
        let avail_w = (cell_w - 20.0).max(46.0);
        let icon_size = gm
            .icon_size
            .min(avail_w.min(avail_h) * 0.62)
            .max(52.0)
            .round();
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

    pub(super) fn hit_test(&self, pt: CGPoint) -> HitTarget {
        let st = self.ivars().state.borrow();
        let b = self.bounds();

        // Only intercept input for folder overlay while logically open (`folder_target_anim > 0.5`),
        // so clicking outside to close makes the main grid IMMEDIATELY clickable with zero lag!
        if st.folder_target_anim > 0.5
            && let Some(ref fid) = st.open_folder_id
            && let (Some(folder), Some(fm)) = (
                st.layout.find_folder(fid),
                self.folder_overlay_metrics_for_state(&st),
            )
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
                    && let Some(ref layers) = *self.ivars().layers.borrow()
                {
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
                && let Some(ref layers) = *self.ivars().layers.borrow()
            {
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
                    let est_lbl_w =
                        (folder.name.chars().count() as f64 * 15.0 + 24.0).clamp(52.0, max_lbl_w);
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
                let hit_box = inset_rect(
                    cell,
                    (cell.size.width - gm.icon_size - 24.0).max(8.0) * 0.4,
                    6.0,
                );
                if rect_contains(hit_box, pt) {
                    return HitTarget::GridCell { page, index: idx };
                }
            }
        }

        HitTarget::EmptyBackground
    }

    // ---- Interaction Handlers ----
}
