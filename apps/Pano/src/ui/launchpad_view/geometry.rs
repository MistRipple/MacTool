use super::*;
use crate::core::model::{MAX_ICON_SCALE, MIN_ICON_SCALE};

fn search_pill(size: CGSize) -> CGRect {
    let width = (size.width * 0.125)
        .clamp(240.0, 304.0)
        .min((size.width - 80.0).max(160.0));
    let top = (size.height * 0.045).clamp(44.0, 68.0);
    CGRect::new(
        CGPoint::new((size.width - width) * 0.5, top),
        CGSize::new(width, 34.0),
    )
}

fn page_dot_y(height: f64) -> f64 {
    height - (height * 0.075).clamp(78.0, 118.0)
}

fn preferred_cell_width(width: f64, cols: usize) -> f64 {
    let side_ratio = match cols {
        0..=6 => 0.165,
        7 => 0.145,
        _ => 0.115,
    };
    let side = (width * side_ratio).max(52.0);
    (width - side * 2.0) / cols as f64
}

fn label_and_padding(icon_size: f64) -> f64 {
    let (gap, height, _) = tile_layer::tile_label_metrics(icon_size);
    (gap + height).ceil() + 8.0
}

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

    pub(in crate::ui) fn search_pill_top(size: CGSize) -> f64 {
        search_pill(size).origin.y
    }

    pub(super) fn search_pill_rect(&self) -> CGRect {
        search_pill(self.bounds().size)
    }

    pub(super) fn search_right_btn_rect(&self, pill: CGRect) -> CGRect {
        CGRect::new(
            CGPoint::new(pill.origin.x + pill.size.width - 30.0, pill.origin.y + 5.0),
            CGSize::new(24.0, 24.0),
        )
    }

    pub(super) fn grid_metrics(&self, st: &ViewState) -> GridMetrics {
        Self::grid_for_size(
            self.bounds().size,
            st.settings.cols,
            st.settings.rows,
            st.settings.icon_scale,
        )
    }

    fn grid_for_size(size: CGSize, cols: usize, rows: usize, icon_scale: u8) -> GridMetrics {
        let cols = cols.clamp(5, 9);
        let rows = rows.clamp(4, 7);
        let pill = search_pill(size);
        let pill_bottom = pill.origin.y + pill.size.height;
        let top = pill_bottom + (size.height * 0.036).clamp(28.0, 56.0);
        let bottom = (size.height * 0.115).clamp(88.0, 168.0);
        let grid_h = size.height - top - bottom;

        let classic_cell_w = preferred_cell_width(size.width, 7);
        let classic_cell_h = grid_h / 5.0;
        let classic_icon = ((classic_cell_w - 20.0).min(classic_cell_h - 32.0) * 0.57)
            .clamp(52.0, 110.0)
            .round();
        let percent = icon_scale.clamp(MIN_ICON_SCALE, MAX_ICON_SCALE);
        let preferred_icon = (classic_icon * f64::from(percent) / 100.0).round();
        let label_space = label_and_padding(preferred_icon);

        let min_top = (pill_bottom + 12.0).ceil();
        let max_bottom = (page_dot_y(size.height) - 8.0).floor();
        let column_padding = 16.0;
        let cell_w = preferred_cell_width(size.width, cols)
            .max(preferred_icon + column_padding)
            .min((size.width - 48.0) / cols as f64)
            .floor()
            .max(1.0);
        let cell_h = (grid_h / rows as f64)
            .max(preferred_icon + label_space)
            .min((max_bottom - min_top) / rows as f64)
            .floor()
            .max(1.0);
        let mut icon_size = preferred_icon
            .min(cell_w - column_padding)
            .min(cell_h - label_and_padding(1.0))
            .max(1.0);
        while icon_size > 1.0 && icon_size + label_and_padding(icon_size) > cell_h {
            icon_size -= 1.0;
        }
        let grid_w_exact = cell_w * cols as f64;
        let grid_h_exact = cell_h * rows as f64;
        let side_exact = ((size.width - grid_w_exact) * 0.5).round();
        let top_exact = (top + (grid_h - grid_h_exact) * 0.5)
            .round()
            .min(max_bottom - grid_h_exact)
            .max(min_top);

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
        let y = page_dot_y(b.size.height);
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

    pub(super) fn folder_overlay_metrics_for_state(
        &self,
        st: &ViewState,
    ) -> Option<FolderOverlayMetrics> {
        let app_count = st
            .open_folder_id
            .as_ref()
            .and_then(|fid| st.layout.find_folder(fid))
            .map(|f| f.apps.len())
            .unwrap_or(1);
        Some(Self::folder_for_grid(
            self.bounds().size,
            &self.grid_metrics(st),
            app_count,
        ))
    }

    fn folder_for_grid(size: CGSize, grid: &GridMetrics, app_count: usize) -> FolderOverlayMetrics {
        let cols = grid.cols;
        let total_rows = app_count.div_ceil(cols).max(1);

        let pill = search_pill(size);
        let title_h = (size.height * 0.030).clamp(34.0, 44.0);
        let pill_gap_to_title = (size.height * 0.014).clamp(14.0, 22.0);
        let title_gap_to_panel = 14.0;
        // Guarantee folder title & panel ALWAYS stay cleanly below the top search pill with zero overlap.
        let top_clearance =
            pill.origin.y + pill.size.height + pill_gap_to_title + title_h + title_gap_to_panel;
        let bottom_clearance = (size.height * 0.090).clamp(84.0, 128.0);
        let max_panel_h = (size.height - top_clearance - bottom_clearance).max(240.0);

        let grid_w = grid.grid_rect.size.width;
        let pad_x = (grid_w * 0.032).clamp(24.0, 44.0).round();
        let pad_y = (size.height * 0.020).clamp(18.0, 28.0).round();
        let panel_w = (grid_w + pad_x * 2.0).min(size.width - 24.0);
        let inner_h = max_panel_h - pad_y * 2.0;
        let min_row_h = grid.icon_size + label_and_padding(grid.icon_size);
        let max_visible_rows = ((inner_h / min_row_h).floor() as usize).clamp(1, grid.rows);
        let visible_rows = total_rows.min(max_visible_rows);
        let cell_h = grid.cell_h.min((inner_h / max_visible_rows as f64).floor());

        let panel_h = (visible_rows as f64 * cell_h + pad_y * 2.0)
            .min(max_panel_h)
            .round();
        let px = ((size.width - panel_w) * 0.5).round();
        let avail_center_y = top_clearance + max_panel_h * 0.5;
        let py = (avail_center_y - panel_h * 0.5).max(top_clearance).round();
        let panel_rect = CGRect::new(CGPoint::new(px, py), CGSize::new(panel_w, panel_h));

        let title_w = (panel_w * 0.60).clamp(240.0, 480.0).round();
        let min_title_y = (pill.origin.y + pill.size.height + pill_gap_to_title).round();
        let title_rect = CGRect::new(
            CGPoint::new(
                ((size.width - title_w) * 0.5).round(),
                (py - title_h.round() - title_gap_to_panel)
                    .max(min_title_y)
                    .round(),
            ),
            CGSize::new(title_w, title_h.round()),
        );

        let grid_rect = CGRect::new(
            CGPoint::new(grid.grid_rect.origin.x, py + pad_y),
            CGSize::new(grid_w, visible_rows as f64 * cell_h),
        );
        let max_scroll_y = ((total_rows as f64 - visible_rows as f64) * cell_h).max(0.0);

        FolderOverlayMetrics {
            panel_rect,
            title_rect,
            grid_rect,
            cols,
            visible_rows,
            total_rows,
            cell_w: grid.cell_w,
            cell_h,
            icon_size: grid.icon_size,
            max_scroll_y,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_keep_the_classic_icon_size_and_change_spacing() {
        for (width, height, expected) in [
            (1280.0, 720.0, 52.0),
            (1280.0, 800.0, 52.0),
            (1440.0, 900.0, 60.0),
            (1920.0, 1080.0, 77.0),
            (2560.0, 1440.0, 110.0),
        ] {
            let size = CGSize::new(width, height);
            let [spacious, classic, wide, compact] = [(6, 4), (7, 5), (8, 5), (8, 6)]
                .map(|(cols, rows)| PanoLaunchpadView::grid_for_size(size, cols, rows, 100));
            for grid in [spacious, classic, wide, compact] {
                assert_eq!(grid.icon_size, expected, "{width} × {height}");
            }
            assert!(spacious.cell_w > classic.cell_w && classic.cell_w > wide.cell_w);
            assert!(spacious.cell_h > classic.cell_h && classic.cell_h > compact.cell_h);
        }
    }

    #[test]
    fn grid_uses_outer_margins_before_shrinking_icons() {
        let size = CGSize::new(640.0, 680.0);
        let compact = PanoLaunchpadView::grid_for_size(size, 8, 6, 100);
        assert_eq!(compact.icon_size, 52.0);
        assert!(compact.cell_w > preferred_cell_width(size.width, 8));
        assert!(compact.grid_rect.origin.y < 106.0);
        let narrow = PanoLaunchpadView::grid_for_size(CGSize::new(560.0, 680.0), 8, 6, 100);
        let short = PanoLaunchpadView::grid_for_size(CGSize::new(640.0, 600.0), 8, 6, 100);
        assert!(narrow.icon_size < compact.icon_size);
        assert!(short.icon_size < compact.icon_size);
    }

    #[test]
    fn icon_scale_changes_size_not_capacity_and_never_reverses_when_space_runs_out() {
        for (cols, rows) in [(6, 4), (7, 5), (8, 5), (8, 6)] {
            let size = CGSize::new(1440.0, 900.0);
            for (percent, expected) in [(75, 45.0), (100, 60.0), (125, 75.0)] {
                let grid = PanoLaunchpadView::grid_for_size(size, cols, rows, percent);
                assert_eq!((grid.cols, grid.rows), (cols, rows));
                assert_eq!(grid.icon_size, expected);
            }
        }
        for size in [CGSize::new(640.0, 680.0), CGSize::new(1280.0, 720.0)] {
            let mut last = 0.0;
            for percent in MIN_ICON_SCALE..=MAX_ICON_SCALE {
                let grid = PanoLaunchpadView::grid_for_size(size, 8, 6, percent);
                assert!(grid.icon_size >= last);
                assert!(grid.icon_size + label_and_padding(grid.icon_size) <= grid.cell_h);
                assert!(grid.icon_size + 16.0 <= grid.cell_w);
                last = grid.icon_size;
            }
        }
    }

    #[test]
    fn dense_grids_clear_controls_and_folders_scroll_to_the_last_row() {
        for (width, height) in [(800.0, 600.0), (1280.0, 800.0), (1920.0, 1080.0)] {
            let size = CGSize::new(width, height);
            let pill = search_pill(size);
            for cols in 5..=9 {
                for rows in 4..=7 {
                    let grid = PanoLaunchpadView::grid_for_size(size, cols, rows, MAX_ICON_SCALE);
                    assert!(grid.grid_rect.origin.y > pill.origin.y + pill.size.height);
                    let last = PanoLaunchpadView::cell_rect(&grid, cols * rows - 1);
                    assert!(last.origin.x + grid.cell_w <= width);
                    assert!(last.origin.y + grid.cell_h <= page_dot_y(height) - 8.0);
                    let folder = PanoLaunchpadView::folder_for_grid(size, &grid, cols * rows + 1);
                    assert_eq!(folder.icon_size, grid.icon_size);
                    assert_eq!(folder.cell_w, grid.cell_w);
                    assert!(folder.title_rect.origin.y > pill.origin.y + pill.size.height);
                    assert!(folder.max_scroll_y > 0.0);
                    let last_bottom = folder.grid_rect.origin.y
                        + folder.total_rows as f64 * folder.cell_h
                        - folder.max_scroll_y;
                    assert!(
                        last_bottom < folder.panel_rect.origin.y + folder.panel_rect.size.height
                    );
                    for height in [grid.cell_h, folder.cell_h] {
                        let (icon_y, label_y, label_h, _) =
                            tile_layer::tile_vertical_layout(height, grid.icon_size);
                        assert!(icon_y > 0.0 && icon_y + grid.icon_size < label_y);
                        assert!(label_y + label_h <= height);
                    }
                }
            }
        }
    }
}
