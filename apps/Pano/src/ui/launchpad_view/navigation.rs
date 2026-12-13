use super::*;

impl PanoLaunchpadView {
    pub(super) fn update_search_query(&self, text: String) {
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

    pub(super) fn focus_search(&self) {
        if let Some(ref sf) = *self.ivars().search_field.borrow()
            && let Some(win) = self.window()
        {
            win.makeFirstResponder(Some(sf));
        }
        self.ivars().state.borrow_mut().search_focused = true;
        self.sync_search_pill_visuals();
    }

    pub(super) fn focus_search_with_initial(&self, text: &str) {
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

    pub(super) fn clear_search(&self) {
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

    pub(super) fn focus_grid(&self) {
        if let Some(win) = self.window() {
            win.makeFirstResponder(Some(self));
        }
        self.ivars().state.borrow_mut().search_focused = false;
        self.sync_search_pill_visuals();
    }

    pub(super) fn handle_text_command(&self, control: &NSControl, command: Sel) -> bool {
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
                && !self.ivars().state.borrow().search_results.is_empty()
            {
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

    pub(super) fn go_to_page(&self, target: usize) {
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

    pub(super) fn step_page(&self, delta: isize) {
        let next = {
            let st = self.ivars().state.borrow();
            let max_p = st.layout.pages.len().saturating_sub(1) as isize;
            (st.current_page as isize + delta).clamp(0, max_p) as usize
        };
        self.go_to_page(next);
    }

    pub(super) fn move_search_selection(&self, dx: isize, dy: isize) {
        {
            let mut st = self.ivars().state.borrow_mut();
            let total = st.search_results.len();
            if total == 0 {
                return;
            }
            let cols = st.settings.cols as isize;
            let cur = st.selected_index.unwrap_or(0) as isize;
            st.selected_index =
                Some((cur + dx + dy * cols).clamp(0, (total - 1) as isize) as usize);
        }
        self.sync_selection_visuals();
    }

    pub(super) fn move_grid_selection(&self, dx: isize, dy: isize) {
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
                    st.current_page = (cur_page as isize + dx)
                        .clamp(0, page_count.saturating_sub(1) as isize)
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
                    st.selected_index =
                        Some(st.layout.pages[st.current_page].len().saturating_sub(1));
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

    pub(super) fn activate_selected_item(&self) {
        enum Act {
            Launch(String),
            OpenFolder(String),
            None,
        }
        let act = {
            let st = self.ivars().state.borrow();
            if !st.search_query.trim().is_empty() {
                if !st.search_results.is_empty() {
                    let idx = st
                        .selected_index
                        .unwrap_or(0)
                        .min(st.search_results.len() - 1);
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
                match st
                    .layout
                    .pages
                    .get(st.current_page)
                    .and_then(|p| p.get(idx))
                {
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
}
