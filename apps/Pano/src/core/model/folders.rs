use super::*;

impl LayoutData {
    /// Moves an item from `(src_page, src_idx)` to `(dst_page, dst_idx)`.
    pub fn move_item(
        &mut self,
        src_page: usize,
        src_idx: usize,
        dst_page: usize,
        dst_idx: usize,
        per_page: usize,
    ) -> bool {
        if src_page >= self.pages.len() || src_idx >= self.pages[src_page].len() {
            return false;
        }
        while self.pages.len() <= dst_page {
            self.pages.push(Vec::new());
        }
        if src_page == dst_page && src_idx == dst_idx {
            return false;
        }
        let item = self.pages[src_page].remove(src_idx);
        let adjusted_dst = if src_page == dst_page && dst_idx > src_idx {
            (dst_idx - 1).min(self.pages[dst_page].len())
        } else {
            dst_idx.min(self.pages[dst_page].len())
        };
        self.pages[dst_page].insert(adjusted_dst, item);
        self.enforce_page_capacity(per_page);
        true
    }

    /// Drops an app item `(src_page, src_idx)` onto target `(dst_page, dst_idx)`:
    /// - If target is an App, creates a new Folder containing `[target_app, dragged_app]`.
    /// - If target is a Folder, appends `dragged_app` into that Folder.
    ///
    /// Returns the folder ID if a folder was created or updated.
    pub fn drop_app_onto_target(
        &mut self,
        src_page: usize,
        src_idx: usize,
        dst_page: usize,
        dst_idx: usize,
    ) -> Option<String> {
        if src_page >= self.pages.len()
            || src_idx >= self.pages[src_page].len()
            || dst_page >= self.pages.len()
            || dst_idx >= self.pages[dst_page].len()
        {
            return None;
        }
        if src_page == dst_page && src_idx == dst_idx {
            return None;
        }

        // Only single Apps can be dropped into folders.
        let dragged_path = match &self.pages[src_page][src_idx] {
            GridItem::App { path } => path.clone(),
            GridItem::Folder(_) => return None,
        };

        // Remove source first and adjust destination index if on same page.
        self.pages[src_page].remove(src_idx);
        let adj_dst = if src_page == dst_page && dst_idx > src_idx {
            dst_idx - 1
        } else {
            dst_idx
        };

        let folder_id = match &mut self.pages[dst_page][adj_dst] {
            GridItem::Folder(folder) => {
                if !folder.apps.contains(&dragged_path) {
                    folder.apps.push(dragged_path);
                }
                folder.id.clone()
            }
            GridItem::App { path: target_path } => {
                let target = target_path.clone();
                let id = self.allocate_folder_id();
                self.pages[dst_page][adj_dst] = GridItem::Folder(FolderItem {
                    id: id.clone(),
                    name: "新文件夹".to_string(),
                    apps: vec![target, dragged_path],
                });
                id
            }
        };

        self.compact_pages();
        Some(folder_id)
    }

    /// Moves an app from main grid `(src_page, src_idx)` directly into `folder_id` at `insert_idx`
    /// (used when spring-loading an app into an automatically opened folder).
    pub fn insert_app_into_folder_at(
        &mut self,
        src_page: usize,
        src_idx: usize,
        folder_id: &str,
        insert_idx: usize,
    ) -> bool {
        if src_page >= self.pages.len() || src_idx >= self.pages[src_page].len() {
            return false;
        }
        let app_path = match &self.pages[src_page][src_idx] {
            GridItem::App { path } => path.clone(),
            GridItem::Folder(_) => return false,
        };
        if self.find_folder(folder_id).is_none() {
            return false;
        }
        self.pages[src_page].remove(src_idx);
        if let Some(folder) = self.find_folder_mut(folder_id) {
            folder.apps.retain(|p| p != &app_path);
            let pos = insert_idx.min(folder.apps.len());
            folder.apps.insert(pos, app_path);
        }
        self.compact_pages();
        true
    }

    /// Internal helper: removes `app_path` from `folder_id`.
    /// Unwraps the folder in-place if 1 app remains, or removes the slot if 0 apps remain.
    /// Returns `Some((folder_page, folder_pos, removed_slot))`.
    pub(super) fn take_app_from_folder(
        &mut self,
        folder_id: &str,
        app_path: &str,
    ) -> Option<(usize, usize, bool)> {
        for page_idx in 0..self.pages.len() {
            if let Some(pos) = self.pages[page_idx]
                .iter()
                .position(|it| matches!(it, GridItem::Folder(f) if f.id == folder_id))
            {
                let mut extracted = false;
                let mut remaining_single: Option<String> = None;
                let mut remove_slot = false;

                if let GridItem::Folder(folder) = &mut self.pages[page_idx][pos]
                    && let Some(app_pos) = folder.apps.iter().position(|p| p == app_path)
                {
                    folder.apps.remove(app_pos);
                    extracted = true;
                    if folder.apps.is_empty() {
                        remove_slot = true;
                    } else if folder.apps.len() == 1 {
                        remaining_single = Some(folder.apps[0].clone());
                    }
                }

                if !extracted {
                    return None;
                }
                if remove_slot {
                    self.pages[page_idx].remove(pos);
                } else if let Some(last_app) = remaining_single {
                    self.pages[page_idx][pos] = GridItem::app(last_app);
                }
                return Some((page_idx, pos, remove_slot));
            }
        }
        None
    }

    /// Extracts an app from `folder_id` directly to an exact `(dst_page, insert_idx)` slot on the main grid.
    pub fn extract_app_from_folder_to_main(
        &mut self,
        folder_id: &str,
        app_path: &str,
        dst_page: usize,
        mut insert_idx: usize,
        per_page: usize,
    ) -> bool {
        let Some((src_page, src_pos, removed_slot)) =
            self.take_app_from_folder(folder_id, app_path)
        else {
            return false;
        };
        if removed_slot && src_page == dst_page && insert_idx > src_pos {
            insert_idx -= 1;
        }
        while self.pages.len() <= dst_page {
            self.pages.push(Vec::new());
        }
        let pos = insert_idx.min(self.pages[dst_page].len());
        self.pages[dst_page].insert(pos, GridItem::app(app_path));
        self.enforce_page_capacity(per_page);
        self.compact_pages();
        true
    }

    /// Moves an app extracted from `src_folder_id` directly onto main-grid target `(dst_page, target_idx)`
    /// (appending into another Folder, or forming a new Folder with a standalone App).
    pub fn move_app_from_folder_to_target(
        &mut self,
        src_folder_id: &str,
        app_path: &str,
        dst_page: usize,
        mut target_idx: usize,
    ) -> Option<String> {
        if dst_page >= self.pages.len() || target_idx >= self.pages[dst_page].len() {
            return None;
        }
        // Dropping back onto the exact same source folder is a clean no-op.
        if matches!(&self.pages[dst_page][target_idx], GridItem::Folder(f) if f.id == src_folder_id)
        {
            return Some(src_folder_id.to_string());
        }
        let (src_page, src_pos, removed_slot) =
            self.take_app_from_folder(src_folder_id, app_path)?;
        if removed_slot && src_page == dst_page && target_idx > src_pos {
            target_idx -= 1;
        }
        if dst_page >= self.pages.len() || target_idx >= self.pages[dst_page].len() {
            return None;
        }
        let folder_id = match &mut self.pages[dst_page][target_idx] {
            GridItem::Folder(folder) => {
                if !folder.apps.iter().any(|p| p == app_path) {
                    folder.apps.push(app_path.to_string());
                }
                folder.id.clone()
            }
            GridItem::App { path: target_path } => {
                let target = target_path.clone();
                let id = self.allocate_folder_id();
                self.pages[dst_page][target_idx] = GridItem::Folder(FolderItem {
                    id: id.clone(),
                    name: "新文件夹".to_string(),
                    apps: vec![target, app_path.to_string()],
                });
                id
            }
        };
        self.compact_pages();
        Some(folder_id)
    }

    /// Moves an app from `src_folder_id` directly into `dst_folder_id` at `insert_idx`.
    pub fn move_app_between_folders(
        &mut self,
        src_folder_id: &str,
        app_path: &str,
        dst_folder_id: &str,
        insert_idx: usize,
    ) -> bool {
        if src_folder_id == dst_folder_id {
            if let Some(folder) = self.find_folder(src_folder_id)
                && let Some(cur_idx) = folder.apps.iter().position(|p| p == app_path)
            {
                return self.reorder_in_folder(src_folder_id, cur_idx, insert_idx);
            }
            return false;
        }
        if self.find_folder(dst_folder_id).is_none() {
            return false;
        }
        if self.take_app_from_folder(src_folder_id, app_path).is_none() {
            return false;
        }
        if let Some(dst) = self.find_folder_mut(dst_folder_id) {
            dst.apps.retain(|p| p != app_path);
            let pos = insert_idx.min(dst.apps.len());
            dst.apps.insert(pos, app_path.to_string());
        }
        self.compact_pages();
        true
    }

    /// Removes an app from a folder and places it back onto the folder's page.
    /// If the folder becomes empty, removes it; if only 1 app remains, unwraps it cleanly.
    pub fn remove_app_from_folder(
        &mut self,
        folder_id: &str,
        app_path: &str,
        per_page: usize,
    ) -> bool {
        for page_idx in 0..self.pages.len() {
            if let Some(pos) = self.pages[page_idx]
                .iter()
                .position(|it| matches!(it, GridItem::Folder(f) if f.id == folder_id))
            {
                let mut extracted = false;
                let mut remaining_single: Option<String> = None;
                let mut remove_folder = false;

                if let GridItem::Folder(folder) = &mut self.pages[page_idx][pos]
                    && let Some(app_pos) = folder.apps.iter().position(|p| p == app_path)
                {
                    folder.apps.remove(app_pos);
                    extracted = true;
                    if folder.apps.is_empty() {
                        remove_folder = true;
                    } else if folder.apps.len() == 1 {
                        remaining_single = Some(folder.apps[0].clone());
                    }
                }

                if !extracted {
                    return false;
                }

                if remove_folder {
                    self.pages[page_idx].remove(pos);
                    self.pages[page_idx].insert(pos, GridItem::app(app_path));
                } else if let Some(last_app) = remaining_single {
                    self.pages[page_idx][pos] = GridItem::app(last_app);
                    self.pages[page_idx].insert(pos + 1, GridItem::app(app_path));
                } else {
                    self.pages[page_idx].insert(pos + 1, GridItem::app(app_path));
                }

                self.enforce_page_capacity(per_page);
                return true;
            }
        }
        false
    }

    /// Moves an app inside a folder to another index within that same folder.
    pub fn reorder_in_folder(&mut self, folder_id: &str, src_idx: usize, dst_idx: usize) -> bool {
        if let Some(folder) = self.find_folder_mut(folder_id) {
            if src_idx >= folder.apps.len() || src_idx == dst_idx {
                return false;
            }
            let app = folder.apps.remove(src_idx);
            let adj = if dst_idx > src_idx {
                (dst_idx - 1).min(folder.apps.len())
            } else {
                dst_idx.min(folder.apps.len())
            };
            folder.apps.insert(adj, app);
            return true;
        }
        false
    }

    /// Unpacks all apps from a folder back onto its page and removes the folder.
    pub fn dissolve_folder(&mut self, folder_id: &str, per_page: usize) -> bool {
        for page_idx in 0..self.pages.len() {
            if let Some(pos) = self.pages[page_idx]
                .iter()
                .position(|it| matches!(it, GridItem::Folder(f) if f.id == folder_id))
                && let GridItem::Folder(folder) = self.pages[page_idx].remove(pos)
            {
                for (offset, app_path) in folder.apps.into_iter().enumerate() {
                    self.pages[page_idx].insert(pos + offset, GridItem::app(app_path));
                }
                self.enforce_page_capacity(per_page);
                return true;
            }
        }
        false
    }

    pub fn rename_folder(&mut self, folder_id: &str, new_name: &str) -> bool {
        let trimmed = new_name.trim();
        if trimmed.is_empty() {
            return false;
        }
        if let Some(folder) = self.find_folder_mut(folder_id) {
            folder.name = trimmed.to_string();
            return true;
        }
        false
    }

    pub fn find_folder(&self, folder_id: &str) -> Option<&FolderItem> {
        for page in &self.pages {
            for item in page {
                if let GridItem::Folder(f) = item
                    && f.id == folder_id
                {
                    return Some(f);
                }
            }
        }
        None
    }

    pub fn find_folder_mut(&mut self, folder_id: &str) -> Option<&mut FolderItem> {
        for page in &mut self.pages {
            for item in page {
                if let GridItem::Folder(f) = item
                    && f.id == folder_id
                {
                    return Some(f);
                }
            }
        }
        None
    }
}
