use super::*;

impl PanoLaunchpadView {
    pub(super) fn find_folder_plate_rect(&self, st: &ViewState, folder_id: &str) -> Option<CGRect> {
        let gm = self.grid_metrics(st);
        let page_w = self.bounds().size.width;
        for (p_idx, page) in st.layout.pages.iter().enumerate() {
            for (i_idx, item) in page.iter().enumerate() {
                if let GridItem::Folder(f) = item
                    && f.id == folder_id
                {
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

    pub(super) fn open_folder(&self, folder_id: String) {
        self.cancel_pending_click();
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

    pub(super) fn close_folder(&self) {
        self.cancel_pending_click();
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

    pub(super) fn begin_open_folder_title_edit(&self) {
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

    pub(super) fn begin_grid_folder_label_edit(&self, page: usize, index: usize) {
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

    pub(super) fn start_inline_folder_rename(&self, target: FolderRenameTarget, name: String) {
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
            && let Some(node) = layers.page_tiles(p).and_then(|pg| pg.get(idx))
        {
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
    pub(super) fn sync_title_edit_pill_geometry(&self) {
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
                let font =
                    NSFont::systemFontOfSize_weight(font_size, unsafe { NSFontWeightMedium });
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

    pub(super) fn finish_inline_rename_visuals(&self, target: &Option<FolderRenameTarget>) {
        if let Some(ref tf) = *self.ivars().folder_title_field.borrow() {
            tf.setHidden(true);
        }
        if let Some(ref layers) = *self.ivars().layers.borrow() {
            layers.title_edit_pill_layer.setHidden(true);
            if let Some(FolderRenameTarget::MainGridLabel { page, index, .. }) = target
                && let Some(node) = layers.page_tiles(*page).and_then(|pg| pg.get(*index))
            {
                node.label_layer.setHidden(false);
            }
        }
    }

    pub(super) fn commit_folder_title_edit(&self) {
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
            renamed = self
                .ivars()
                .state
                .borrow_mut()
                .layout
                .rename_folder(&fid, &new_name);
        }
        self.focus_grid();
        if matches!(target, Some(FolderRenameTarget::OpenHeader { .. })) {
            self.rebuild_folder_overlay_layers();
        }
        if renamed {
            self.rebuild_grid();
            self.emit(LaunchpadAction::LayoutChanged);
        }
    }

    pub(super) fn cancel_folder_title_edit(&self) {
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
}
