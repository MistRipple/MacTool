use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::core::i18n::{AppLanguage, Lang};

/// Metadata for a discovered macOS `.app` bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppEntry {
    /// Canonical filesystem path to the `.app` bundle (primary key).
    pub path: String,
    /// `CFBundleIdentifier` (or fallback derived from path).
    pub bundle_id: String,
    /// Localized macOS display name (e.g. "备忘录", "Safari浏览器").
    pub display_name: String,
    /// English / bundle filename stem (e.g. "Notes", "Safari") for bilingual search.
    pub english_name: String,
    /// Whether this app lives in a macOS Utilities folder.
    pub is_utility: bool,
    /// Apple `LSApplicationCategoryType` from `Info.plist` (e.g. `public.app-category.developer-tools`).
    pub category: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptimizeMode {
    /// Keep all existing user folders, eliminate empty gaps/pages, and sort cleanly.
    CompactExisting,
    /// Auto-classify all visible apps into neat category folders using macOS metadata + offline rules.
    SmartCategorize,
}

#[derive(Debug, Clone)]
pub struct OptimizeSummary {
    pub folder_count: usize,
    pub total_apps: usize,
    pub total_pages: usize,
}

impl AppEntry {
    pub fn effective_name<'a>(&'a self, custom_names: &'a HashMap<String, String>) -> &'a str {
        custom_names
            .get(&self.path)
            .map(|s| s.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.display_name)
    }

    /// Case-insensitive substring & acronym search across localized name, English name, custom name, and bundle id.
    /// Uses a zero-allocation ASCII fast path so typing in the search bar does zero heap allocations per app.
    pub fn matches_query(&self, query_lower: &str, custom_names: &HashMap<String, String>) -> bool {
        if query_lower.is_empty() {
            return true;
        }
        let eff = self.effective_name(custom_names);
        if contains_ci_with_lower_needle(eff, query_lower) {
            return true;
        }
        if !std::ptr::eq(eff, self.display_name.as_str())
            && contains_ci_with_lower_needle(&self.display_name, query_lower)
        {
            return true;
        }
        if contains_ci_with_lower_needle(&self.english_name, query_lower) {
            return true;
        }
        // Acronym / camel-case initials matching on English name (e.g. "vsc" -> "Visual Studio Code")
        if initials_contain_lower_needle(&self.english_name, query_lower) {
            return true;
        }
        // Fuzzy subsequence match for short ASCII queries (e.g. "sfri" -> "safari")
        if query_lower.is_ascii()
            && query_lower.len() >= 2
            && is_subsequence_ascii_ci(query_lower.as_bytes(), self.english_name.as_bytes())
        {
            return true;
        }
        false
    }
}

#[inline]
fn contains_ci_with_lower_needle(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_ascii() {
        let nb = needle_lower.as_bytes();
        let hb = haystack.as_bytes();
        if nb.len() > hb.len() {
            return false;
        }
        hb.windows(nb.len()).any(|w| {
            w.iter()
                .zip(nb.iter())
                .all(|(&h, &n)| h.to_ascii_lowercase() == n)
        })
    } else {
        haystack.to_lowercase().contains(needle_lower)
    }
}

fn initials_contain_lower_needle(name: &str, needle_lower: &str) -> bool {
    if needle_lower.is_ascii() {
        // Stack buffer avoids heap allocation for virtually all macOS app names (< 64 words).
        let mut buf = [0u8; 64];
        let mut len = 0usize;
        let mut prev_sep = true;
        for ch in name.chars() {
            if ch.is_alphanumeric() {
                if prev_sep || ch.is_uppercase() {
                    if ch.is_ascii() && len < buf.len() {
                        buf[len] = (ch as u8).to_ascii_lowercase();
                        len += 1;
                    } else {
                        return extract_initials(name).contains(needle_lower);
                    }
                }
                prev_sep = false;
            } else {
                prev_sep = true;
            }
        }
        let nb = needle_lower.as_bytes();
        return len >= nb.len() && buf[..len].windows(nb.len()).any(|w| w == nb);
    }
    let initials = extract_initials(name);
    !initials.is_empty() && initials.contains(needle_lower)
}

fn extract_initials(name: &str) -> String {
    let mut out = String::new();
    let mut prev_sep = true;
    for ch in name.chars() {
        if ch.is_alphanumeric() {
            if prev_sep || ch.is_uppercase() {
                for lc in ch.to_lowercase() {
                    out.push(lc);
                }
            }
            prev_sep = false;
        } else {
            prev_sep = true;
        }
    }
    out
}

#[inline]
fn is_subsequence_ascii_ci(needle_lower: &[u8], haystack: &[u8]) -> bool {
    let mut hi = 0usize;
    for &nc in needle_lower {
        let mut found = false;
        while hi < haystack.len() {
            let hc = haystack[hi].to_ascii_lowercase();
            hi += 1;
            if hc == nc {
                found = true;
                break;
            }
        }
        if !found {
            return false;
        }
    }
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FolderItem {
    pub id: String,
    pub name: String,
    pub apps: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GridItem {
    App { path: String },
    Folder(FolderItem),
}

impl GridItem {
    pub fn app(path: impl Into<String>) -> Self {
        Self::App { path: path.into() }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LayoutData {
    pub pages: Vec<Vec<GridItem>>,
    #[serde(default)]
    pub hidden_apps: Vec<String>,
    #[serde(default)]
    pub custom_names: HashMap<String, String>,
    #[serde(default)]
    pub next_folder_seq: u64,
}

impl LayoutData {
    /// Builds a clean classic macOS Launchpad first-run layout:
    /// - Core Apple apps & regular apps on pages
    /// - Utilities neatly grouped into an "其他" folder (just like stock macOS Launchpad)
    pub fn build_default(installed: &[AppEntry], per_page: usize) -> Self {
        let per_page = per_page.max(1);
        let mut regular: Vec<&AppEntry> = Vec::new();
        let mut utilities: Vec<&AppEntry> = Vec::new();

        for app in installed {
            if app.is_utility {
                utilities.push(app);
            } else {
                regular.push(app);
            }
        }

        // Put classic Apple first-party apps first (matching muscle memory), then user apps sorted naturally.
        let priority = |app: &AppEntry| -> (u8, String) {
            let order: &[&str] = &[
                "com.apple.Safari",
                "com.apple.MobileSMS",
                "com.apple.mail",
                "com.apple.Maps",
                "com.apple.Photos",
                "com.apple.FaceTime",
                "com.apple.iCal",
                "com.apple.AddressBook",
                "com.apple.reminders",
                "com.apple.Notes",
                "com.apple.Music",
                "com.apple.TV",
                "com.apple.AppStore",
                "com.apple.systempreferences",
                "com.apple.calculator",
                "com.apple.Preview",
                "com.apple.TextEdit",
                "com.apple.weather",
                "com.apple.clock",
            ];
            if let Some(pos) = order.iter().position(|id| *id == app.bundle_id) {
                (0, format!("{pos:03}"))
            } else if app.path.starts_with("/System/Applications") {
                (1, app.display_name.to_lowercase())
            } else {
                (2, app.display_name.to_lowercase())
            }
        };

        regular.sort_by(|a, b| {
            let (pa, ka) = priority(a);
            let (pb, kb) = priority(b);
            pa.cmp(&pb).then_with(|| natord::compare(&ka, &kb))
        });

        utilities.sort_by(|a, b| {
            natord::compare(
                &a.display_name.to_lowercase(),
                &b.display_name.to_lowercase(),
            )
        });

        let mut items: Vec<GridItem> = regular
            .into_iter()
            .map(|a| GridItem::app(&a.path))
            .collect();
        let mut next_folder_seq = 1;
        if !utilities.is_empty() {
            let folder = FolderItem {
                id: format!("folder-{next_folder_seq}"),
                name: "其他".to_string(),
                apps: utilities.into_iter().map(|a| a.path.clone()).collect(),
            };
            next_folder_seq += 1;
            // Place "其他" folder at the end of page 1 if page 1 has room, else at the end.
            if items.len() >= per_page {
                items.insert(per_page - 1, GridItem::Folder(folder));
            } else {
                items.push(GridItem::Folder(folder));
            }
        }

        let mut pages = Vec::new();
        for chunk in items.chunks(per_page) {
            pages.push(chunk.to_vec());
        }
        if pages.is_empty() {
            pages.push(Vec::new());
        }

        Self {
            pages,
            hidden_apps: Vec::new(),
            custom_names: HashMap::new(),
            next_folder_seq,
        }
    }

    /// Returns `true` when every currently installed app is accounted for (either placed on a page
    /// or explicitly hidden) and no uninstalled/duplicate apps remain in the layout.
    pub fn is_synced_with_installed(&self, installed: &[AppEntry]) -> bool {
        let installed_set: HashSet<&str> = installed.iter().map(|a| a.path.as_str()).collect();
        let mut hidden_set: HashSet<&str> = HashSet::with_capacity(self.hidden_apps.len());
        for p in &self.hidden_apps {
            if !installed_set.contains(p.as_str()) {
                return false;
            }
            hidden_set.insert(p.as_str());
        }

        let mut placed: HashSet<&str> = HashSet::with_capacity(installed.len());
        for page in &self.pages {
            for item in page {
                match item {
                    GridItem::App { path } => {
                        let p = path.as_str();
                        if !installed_set.contains(p) || hidden_set.contains(p) || !placed.insert(p)
                        {
                            return false;
                        }
                    }
                    GridItem::Folder(folder) => {
                        if folder.apps.is_empty() {
                            return false;
                        }
                        for path in &folder.apps {
                            let p = path.as_str();
                            if !installed_set.contains(p)
                                || hidden_set.contains(p)
                                || !placed.insert(p)
                            {
                                return false;
                            }
                        }
                    }
                }
            }
        }

        installed
            .iter()
            .all(|a| placed.contains(a.path.as_str()) || hidden_set.contains(a.path.as_str()))
    }

    /// Reconciles persisted layout against the currently installed applications.
    /// Removes uninstalled apps, drops empty folders, and appends newly installed apps.
    pub fn reconcile_with_installed(&mut self, installed: &[AppEntry], per_page: usize) {
        let per_page = per_page.max(1);
        let installed_set: HashSet<&str> = installed.iter().map(|a| a.path.as_str()).collect();
        let hidden_set: HashSet<String> = self
            .hidden_apps
            .iter()
            .filter(|p| installed_set.contains(p.as_str()))
            .cloned()
            .collect();
        self.hidden_apps = hidden_set.iter().cloned().collect();
        self.hidden_apps.sort();

        let mut seen: HashSet<String> = HashSet::new();

        for page in &mut self.pages {
            let mut next_page = Vec::with_capacity(page.len());
            for item in page.drain(..) {
                match item {
                    GridItem::App { path } => {
                        if installed_set.contains(path.as_str())
                            && !hidden_set.contains(&path)
                            && seen.insert(path.clone())
                        {
                            next_page.push(GridItem::App { path });
                        }
                    }
                    GridItem::Folder(mut folder) => {
                        folder.apps.retain(|p| {
                            installed_set.contains(p.as_str())
                                && !hidden_set.contains(p)
                                && seen.insert(p.clone())
                        });
                        if !folder.apps.is_empty() {
                            next_page.push(GridItem::Folder(folder));
                        }
                    }
                }
            }
            *page = next_page;
        }

        // Remove empty trailing/middle pages (keep at least 1 page).
        self.compact_pages();

        // Append newly discovered apps that are neither placed nor hidden.
        let mut newly_added: Vec<&AppEntry> = installed
            .iter()
            .filter(|a| !seen.contains(&a.path) && !hidden_set.contains(&a.path))
            .collect();
        newly_added.sort_by(|a, b| {
            natord::compare(
                &a.display_name.to_lowercase(),
                &b.display_name.to_lowercase(),
            )
        });

        for app in newly_added {
            self.append_item(GridItem::app(&app.path), per_page);
        }

        // Ensure no page exceeds current grid capacity after settings changes.
        self.enforce_page_capacity(per_page);
    }

    pub fn append_item(&mut self, item: GridItem, per_page: usize) {
        let per_page = per_page.max(1);
        if self.pages.is_empty() {
            self.pages.push(vec![item]);
            return;
        }
        if let Some(last) = self.pages.last_mut()
            && last.len() < per_page
        {
            last.push(item);
            return;
        }
        self.pages.push(vec![item]);
    }

    /// Removes empty pages while keeping at least one page.
    pub fn compact_pages(&mut self) {
        self.pages.retain(|p| !p.is_empty());
        if self.pages.is_empty() {
            self.pages.push(Vec::new());
        }
    }

    /// Spills overflow items onto subsequent pages when grid capacity shrinks.
    pub fn enforce_page_capacity(&mut self, per_page: usize) {
        let per_page = per_page.max(1);
        let mut i = 0;
        while i < self.pages.len() {
            if self.pages[i].len() > per_page {
                let overflow: Vec<GridItem> = self.pages[i].drain(per_page..).collect();
                if i + 1 == self.pages.len() {
                    self.pages.push(overflow);
                } else {
                    for (offset, item) in overflow.into_iter().enumerate() {
                        self.pages[i + 1].insert(offset, item);
                    }
                }
            }
            i += 1;
        }
        self.compact_pages();
    }

    pub fn allocate_folder_id(&mut self) -> String {
        self.next_folder_seq = self.next_folder_seq.saturating_add(1);
        format!("folder-{}", self.next_folder_seq)
    }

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
    fn take_app_from_folder(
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

    pub fn hide_app(&mut self, app_path: &str) {
        if !self.hidden_apps.iter().any(|p| p == app_path) {
            self.hidden_apps.push(app_path.to_string());
        }
        for page in &mut self.pages {
            page.retain_mut(|item| match item {
                GridItem::App { path } => path != app_path,
                GridItem::Folder(folder) => {
                    folder.apps.retain(|p| p != app_path);
                    !folder.apps.is_empty()
                }
            });
        }
        self.compact_pages();
    }

    pub fn unhide_app(&mut self, app_path: &str, per_page: usize) {
        self.hidden_apps.retain(|p| p != app_path);
        self.append_item(GridItem::app(app_path), per_page);
    }

    /// Searches across all visible apps (both top-level and inside folders).
    pub fn search_apps(&self, query: &str, app_map: &HashMap<String, AppEntry>) -> Vec<String> {
        let q = query.trim().to_lowercase();
        let mut results = Vec::new();
        for page in &self.pages {
            for item in page {
                match item {
                    GridItem::App { path } => {
                        if let Some(entry) = app_map.get(path)
                            && entry.matches_query(&q, &self.custom_names)
                        {
                            results.push(path.clone());
                        }
                    }
                    GridItem::Folder(folder) => {
                        for path in &folder.apps {
                            if let Some(entry) = app_map.get(path)
                                && entry.matches_query(&q, &self.custom_names)
                            {
                                results.push(path.clone());
                            }
                        }
                    }
                }
            }
        }
        // Rank prefix matches above substring matches for instant Launchpad accuracy.
        let custom = &self.custom_names;
        results.sort_by(|a, b| {
            let rank = |p: &String| -> (u8, String) {
                if let Some(entry) = app_map.get(p) {
                    let eff = entry.effective_name(custom).to_lowercase();
                    let eng = entry.english_name.to_lowercase();
                    if eff.starts_with(&q) || eng.starts_with(&q) {
                        (0, eff)
                    } else if eff.contains(&q) || eng.contains(&q) {
                        (1, eff)
                    } else {
                        (2, eff)
                    }
                } else {
                    (3, p.clone())
                }
            };
            let (ra, na) = rank(a);
            let (rb, nb) = rank(b);
            ra.cmp(&rb).then_with(|| natord::compare(&na, &nb))
        });
        results
    }

    /// Mode 1: Preserves all existing user folders (sorting apps inside each folder),
    /// removes empty folders & scattered gaps, and packs folders + standalone apps tightly into pages.
    pub fn compact_and_sort(
        &mut self,
        apps: &HashMap<String, AppEntry>,
        page_capacity: usize,
    ) -> OptimizeSummary {
        let cap = page_capacity.max(1);
        let custom_names = self.custom_names.clone();
        let name_of = |path: &str| -> String {
            apps.get(path)
                .map(|a| a.effective_name(&custom_names).to_string())
                .unwrap_or_else(|| path.to_string())
        };

        let mut folders: Vec<FolderItem> = Vec::new();
        let mut standalone: Vec<String> = Vec::new();
        let mut total_apps = 0usize;

        for page in self.pages.drain(..) {
            for item in page {
                match item {
                    GridItem::Folder(mut f) => {
                        f.apps.retain(|p| apps.contains_key(p));
                        if !f.apps.is_empty() {
                            f.apps.sort_by(|a, b| {
                                natord::compare_ignore_case(&name_of(a), &name_of(b))
                            });
                            total_apps += f.apps.len();
                            folders.push(f);
                        }
                    }
                    GridItem::App { path } => {
                        if apps.contains_key(&path) {
                            total_apps += 1;
                            standalone.push(path);
                        }
                    }
                }
            }
        }

        folders.sort_by(|a, b| natord::compare_ignore_case(&a.name, &b.name));
        standalone.sort_by(|a, b| natord::compare_ignore_case(&name_of(a), &name_of(b)));

        let folder_count = folders.len();
        let mut all_items: Vec<GridItem> = Vec::with_capacity(folder_count + standalone.len());
        all_items.extend(folders.into_iter().map(GridItem::Folder));
        all_items.extend(standalone.into_iter().map(GridItem::app));

        let mut pages = Vec::new();
        for chunk in all_items.chunks(cap) {
            pages.push(chunk.to_vec());
        }
        if pages.is_empty() {
            pages.push(Vec::new());
        }
        self.pages = pages;

        OptimizeSummary {
            folder_count,
            total_apps,
            total_pages: self.pages.len(),
        }
    }

    /// Mode 2: Offline smart auto-organization using Apple `LSApplicationCategoryType` + curated rules.
    /// Buckets with >= 2 apps become clean named folders; single-app buckets stay on top-level grid.
    pub fn smart_auto_organize(
        &mut self,
        apps: &HashMap<String, AppEntry>,
        page_capacity: usize,
    ) -> OptimizeSummary {
        self.smart_auto_organize_in_lang(apps, page_capacity, Lang::Zh)
    }

    /// Bilingual variant of `smart_auto_organize` naming generated folders in `lang`.
    pub fn smart_auto_organize_in_lang(
        &mut self,
        apps: &HashMap<String, AppEntry>,
        page_capacity: usize,
        lang: Lang,
    ) -> OptimizeSummary {
        let cap = page_capacity.max(1);
        let hidden: HashSet<&str> = self.hidden_apps.iter().map(|s| s.as_str()).collect();
        let custom_names = self.custom_names.clone();

        const BUCKETS: [(&str, &str, &str); 15] = [
            ("macos-apps", "系统应用", "System Apps"),
            ("macos-utilities", "系统工具", "System Utilities"),
            ("security-plugins", "安全插件", "Security & Plugins"),
            ("office-docs", "文档办公", "Office & Docs"),
            ("hardware-eda", "硬件 EDA", "Hardware & EDA"),
            ("image-creative", "图像创作", "Creative & Design"),
            ("media-entertainment", "影音娱乐", "Media & Fun"),
            ("network-remote", "网络与远程", "Network & Remote"),
            ("cloud-download", "云盘下载", "Cloud & Downloads"),
            ("practical-utilities", "实用工具", "Utilities"),
            ("browsers", "浏览器", "Browsers"),
            ("social-comm", "社交沟通", "Social & Mail"),
            ("dev-tools", "开发工具", "Developer Tools"),
            ("ai-tools", "AI 工具", "AI Tools"),
            ("other", "其他", "Other"),
        ];

        let mut grouped: Vec<Vec<&AppEntry>> = vec![Vec::new(); BUCKETS.len()];
        let mut total_apps = 0usize;
        for app in apps.values() {
            if hidden.contains(app.path.as_str()) {
                continue;
            }
            let idx = classify_app_bucket(app);
            grouped[idx].push(app);
            total_apps += 1;
        }

        let mut folder_items: Vec<GridItem> = Vec::new();
        let mut single_apps: Vec<&AppEntry> = Vec::new();

        for (b_idx, mut list) in grouped.into_iter().enumerate() {
            if list.is_empty() {
                continue;
            }
            list.sort_by(|a, b| {
                natord::compare_ignore_case(
                    a.effective_name(&custom_names),
                    b.effective_name(&custom_names),
                )
            });
            // Keep uncategorized fallback apps (`other`) and single-app buckets as clean top-level icons.
            if b_idx == BUCKETS.len() - 1 || list.len() == 1 {
                single_apps.extend(list);
            } else {
                let (id, zh_title, en_title) = BUCKETS[b_idx];
                let title = lang.pick(zh_title, en_title);
                let paths: Vec<String> = list.into_iter().map(|a| a.path.clone()).collect();
                folder_items.push(GridItem::Folder(FolderItem {
                    id: id.to_string(),
                    name: title.to_string(),
                    apps: paths,
                }));
            }
        }

        single_apps.sort_by(|a, b| {
            natord::compare_ignore_case(
                a.effective_name(&custom_names),
                b.effective_name(&custom_names),
            )
        });

        let folder_count = folder_items.len();
        let mut all_items = folder_items;
        all_items.extend(
            single_apps
                .into_iter()
                .map(|a| GridItem::app(a.path.clone())),
        );

        let mut pages = Vec::new();
        for chunk in all_items.chunks(cap) {
            pages.push(chunk.to_vec());
        }
        if pages.is_empty() {
            pages.push(Vec::new());
        }
        self.pages = pages;

        OptimizeSummary {
            folder_count,
            total_apps,
            total_pages: self.pages.len(),
        }
    }
}

/// Maps an `AppEntry` to a bucket index in the curated 14-category Launchpad taxonomy:
/// - Row 1: `0: 系统应用`, `1: 系统工具`, `2: 安全插件`, `3: 文档办公`, `4: 硬件 EDA`, `5: 图像创作`, `6: 影音娱乐`
/// - Row 2: `7: 网络与远程`, `8: 云盘下载`, `9: 实用工具`, `10: 浏览器`, `11: 社交沟通`, `12: 开发工具`, `13: AI 工具`
/// - Fallback: `14: 其他` (placed as standalone top-level icons).
fn classify_app_bucket(app: &AppEntry) -> usize {
    const SYS_APPS: usize = 0;
    const SYS_UTILS: usize = 1;
    const SECURITY: usize = 2;
    const OFFICE: usize = 3;
    const HARDWARE_EDA: usize = 4;
    const IMAGE_CREATIVE: usize = 5;
    const MEDIA: usize = 6;
    const NETWORK_REMOTE: usize = 7;
    const CLOUD_DOWNLOAD: usize = 8;
    const PRACTICAL_UTILS: usize = 9;
    const BROWSERS: usize = 10;
    const SOCIAL: usize = 11;
    const DEV_TOOLS: usize = 12;
    const AI_TOOLS: usize = 13;
    const OTHER: usize = 14;

    let name = format!(
        "{} {} {} {}",
        app.display_name.to_ascii_lowercase(),
        app.english_name.to_ascii_lowercase(),
        app.bundle_id.to_ascii_lowercase(),
        app.path.to_ascii_lowercase(),
    );
    let disp = app.display_name.as_str();
    let cat = app.category.to_ascii_lowercase();
    let is_system_path =
        app.path.starts_with("/System/Applications/") || app.path.starts_with("/System/Cryptexes/");

    // 1. Security plugins / banking controls / certificate helpers (checked first so e.g.
    //    "微信支付商户平台证书工具" never leaks into Social)
    if name.contains("securekeyboard")
        || name.contains("abcgotherlinfo")
        || name.contains("ccbmac")
        || name.contains("icbc")
        || name.contains("bocmac")
        || name.contains("cmbsecurity")
        || name.contains("alipaysecurity")
        || name.contains("certtool")
        || disp.contains("证书")
        || disp.contains("安全控件")
        || disp.contains("安全键盘")
        || disp.contains("网银")
        || disp.contains("密码控件")
    {
        return SECURITY;
    }

    // 2. Browsers (including Safari from /System/Cryptexes and multi-profile browsers)
    if name.contains("safari.app")
        || name.contains("com.apple.safari")
        || name.contains("google chrome")
        || name.contains("com.google.chrome")
        || name.contains("msedge")
        || name.contains("microsoft edge")
        || name.contains("firefox")
        || name.contains("browser.arc")
        || name.contains("company.thebrowser")
        || name.contains("brave browser")
        || name.contains("vivaldi")
        || name.contains("opera")
        || name.contains("orion")
        || name.contains("zen browser")
        || name.contains("adspower")
        || disp.contains("浏览器")
    {
        return BROWSERS;
    }

    // 3. AI Tools (chatbots, LLM harnesses, agentic IDEs, local model runners)
    if !is_system_path
        && (name.contains("antigravity")
            || name.contains("claude")
            || name.contains("chatgpt")
            || name.contains("openai")
            || name.contains("gemini")
            || name.contains("deepseek")
            || name.contains("cursor")
            || name.contains("windsurf")
            || name.contains("trae")
            || name.contains("cherry studio")
            || name.contains("cherrystudio")
            || name.contains("chatbox")
            || name.contains("lm studio")
            || name.contains("ollama")
            || name.contains("perplexity")
            || name.contains("poe.app")
            || disp.contains("豆包")
            || disp.contains("通义")
            || disp.contains("元宝")
            || disp.contains("智谱")
            || disp.contains("文心"))
    {
        return AI_TOOLS;
    }

    // 4. Hardware & EDA (PCB design, embedded & electronics tooling)
    if name.contains("jlc-assistant")
        || name.contains("lceda")
        || name.contains("easyeda")
        || name.contains("kicad")
        || name.contains("altium")
        || name.contains("arduino")
        || name.contains("stm32cube")
        || name.contains("saleae")
        || name.contains("logic 2")
        || name.contains("serial.app")
        || disp.contains("嘉立创")
        || disp.contains("立创")
        || disp.contains("eda")
        || disp.contains("EDA")
    {
        return HARDWARE_EDA;
    }

    // 5. Network, Proxy & Remote Desktop / File Transfer
    if name.contains("clash")
        || name.contains("mihomo")
        || name.contains("surge")
        || name.contains("sing-box")
        || name.contains("shadowrocket")
        || name.contains("quantumult")
        || name.contains("v2ray")
        || name.contains("tailscale")
        || name.contains("wireguard")
        || name.contains("zerotier")
        || name.contains("openvpn")
        || name.contains("tunnelblick")
        || name.contains("remote desktop")
        || name.contains("windows app")
        || name.contains("todesk")
        || name.contains("sunlogin")
        || name.contains("anydesk")
        || name.contains("teamviewer")
        || name.contains("rustdesk")
        || name.contains("parsec")
        || name.contains("filezilla")
        || name.contains("cyberduck")
        || name.contains("transmit")
        || name.contains("wireshark")
        || name.contains("egressguard")
        || disp.contains("向日葵")
        || disp.contains("远程桌面")
    {
        return NETWORK_REMOTE;
    }

    // 6. Cloud Drives & Download Managers
    if name.contains("adrive")
        || name.contains("alidrive")
        || name.contains("baidunetdisk")
        || name.contains("quarkclouddrive")
        || name.contains("clouddrive")
        || name.contains("netdisk")
        || name.contains("onedrive")
        || name.contains("dropbox")
        || name.contains("googledrive")
        || name.contains("google drive")
        || name.contains("motrix")
        || name.contains("aria2")
        || name.contains("qbittorrent")
        || name.contains("transmission")
        || name.contains("downie")
        || name.contains("folx")
        || name.contains("thunder.app")
        || name.contains("synology")
        || name.contains("ugreen")
        || disp.contains("网盘")
        || disp.contains("云盘")
        || disp.contains("智能存储")
        || disp.contains("迅雷")
        || disp.contains("极空间")
    {
        return CLOUD_DOWNLOAD;
    }

    // 7. Developer Tools (IDEs, Terminal, containers, API/DB/SSH/mini-program tools)
    if name.contains("terminal.app")
        || name.contains("com.apple.terminal")
        || name.contains("wechatwebdevtools")
        || name.contains("xcode")
        || name.contains("vscode")
        || name.contains("visual studio code")
        || name.contains("jetbrains")
        || name.contains("intellij")
        || name.contains("pycharm")
        || name.contains("webstorm")
        || name.contains("goland")
        || name.contains("clion")
        || name.contains("datagrip")
        || name.contains("rustrover")
        || name.contains("android studio")
        || name.contains("zed.app")
        || name.contains("sublime text")
        || name.contains("iterm")
        || name.contains("warp.app")
        || name.contains("ghostty")
        || name.contains("alacritty")
        || name.contains("kitty.app")
        || name.contains("termius")
        || name.contains("finalshell")
        || name.contains("jumpserver")
        || name.contains("docker")
        || name.contains("orbstack")
        || name.contains("podman")
        || name.contains("postman")
        || name.contains("apifox")
        || name.contains("insomnia")
        || name.contains("reqable")
        || name.contains("proxyman")
        || name.contains("charles")
        || name.contains("github desktop")
        || name.contains("tableplus")
        || name.contains("navicat")
        || name.contains("dbeaver")
        || name.contains("tiny rdm")
        || name.contains("fork.app")
        || name.contains("sourcetree")
        || (!is_system_path && cat == "public.app-category.developer-tools")
    {
        return DEV_TOOLS;
    }

    // 8. Social & Communication (including Mail.app)
    if name.contains("com.apple.mail")
        || app.path == "/System/Applications/Mail.app"
        || name.contains("wechat")
        || name.contains("xinwechat")
        || name.contains("wework")
        || name.contains("tencent.qq")
        || name.contains("/qq.app")
        || name.contains("dingtalk")
        || name.contains("lark")
        || name.contains("feishu")
        || name.contains("telegram")
        || name.contains("discord")
        || name.contains("slack")
        || name.contains("zoom")
        || name.contains("teams")
        || name.contains("whatsapp")
        || name.contains("spark")
        || name.contains("foxmail")
        || name.contains("thunderbird")
        || (disp.contains("微信") && !disp.contains("证书") && !disp.contains("开发者"))
        || disp.contains("钉钉")
        || disp.contains("飞书")
        || disp.contains("腾讯会议")
        || (!is_system_path && cat == "public.app-category.social-networking")
    {
        return SOCIAL;
    }

    // 9. Image & Creative Design (including Velo, Blender, Figma, Adobe, video editors)
    if name.contains("dev.velo.viewer")
        || name.contains("/velo.app")
        || name.contains("blender")
        || name.contains("figma")
        || name.contains("sketch")
        || name.contains("photoshop")
        || name.contains("illustrator")
        || name.contains("premiere")
        || name.contains("after effects")
        || name.contains("lightroom")
        || name.contains("davinci")
        || name.contains("final cut")
        || name.contains("pixelmator")
        || name.contains("affinity")
        || name.contains("capcut")
        || name.contains("gimp")
        || name.contains("inkscape")
        || name.contains("canva")
        || name.contains("cleanshot")
        || name.contains("pixpin")
        || disp.contains("剪映")
        || (!is_system_path
            && matches!(
                cat.as_str(),
                "public.app-category.graphics-design" | "public.app-category.photography"
            ))
    {
        return IMAGE_CREATIVE;
    }

    // 10. Media & Entertainment (music, video players, streaming, games)
    if !is_system_path
        && (matches!(
            cat.as_str(),
            "public.app-category.music"
                | "public.app-category.video"
                | "public.app-category.entertainment"
                | "public.app-category.games"
        ) || cat.ends_with("-games")
            || name.contains("spotify")
            || name.contains("neteasemusic")
            || name.contains("qqmusic")
            || name.contains("iina")
            || name.contains("vlc")
            || name.contains("infuse")
            || name.contains("bilibili")
            || name.contains("iqiyi")
            || name.contains("youku")
            || name.contains("steam")
            || disp.contains("音乐")
            || disp.contains("视频")
            || disp.contains("一起看")
            || disp.contains("哔哩哔哩"))
    {
        return MEDIA;
    }

    // 11. Office & Document Editing
    if !is_system_path
        && (name.contains("wps")
            || name.contains("notepadnext")
            || name.contains("microsoft word")
            || name.contains("microsoft excel")
            || name.contains("microsoft powerpoint")
            || name.contains("microsoft onenote")
            || name.contains("pages.app")
            || name.contains("numbers.app")
            || name.contains("keynote.app")
            || name.contains("notion")
            || name.contains("obsidian")
            || name.contains("typora")
            || name.contains("yuque")
            || name.contains("xmind")
            || name.contains("bear.app")
            || name.contains("craft.app")
            || name.contains("libreoffice")
            || disp.contains("语雀")
            || disp.contains("印象笔记")
            || disp.contains("有道云笔记")
            || matches!(
                cat.as_str(),
                "public.app-category.productivity"
                    | "public.app-category.business"
                    | "public.app-category.finance"
                    | "public.app-category.education"
                    | "public.app-category.books"
                    | "public.app-category.reference"
                    | "public.app-category.news"
            ))
    {
        return OFFICE;
    }

    // 12. Practical Utilities (including System Settings & App Store + everyday helper tools)
    if app.path == "/System/Applications/System Settings.app"
        || app.path == "/System/Applications/App Store.app"
        || name.contains("adguard")
        || name.contains("1password")
        || name.contains("bitwarden")
        || name.contains("keepass")
        || name.contains("raycast")
        || name.contains("alfred")
        || name.contains("keka")
        || name.contains("unarchiver")
        || name.contains("bartender")
        || name.contains("betterdisplay")
        || name.contains("cleanmymac")
        || name.contains("appcleaner")
        || name.contains("pearcleaner")
        || name.contains("magpie")
        || name.contains("vorssaint")
        || name.contains("switchhosts")
        || name.contains("rectangle")
        || name.contains("magnet")
        || name.contains("karabiner")
        || name.contains("maccy")
        || name.contains("istat")
        || name.contains("bob.app")
        || name.contains("meno.app")
        || name.contains("misthub.app")
        || disp.contains("压缩")
        || (!is_system_path && cat == "public.app-category.utilities")
    {
        return PRACTICAL_UTILS;
    }

    // 13. macOS System Utilities (`/System/Applications/Utilities/*` + admin system apps)
    if is_system_path
        && (app.is_utility
            || app.path == "/System/Applications/Time Machine.app"
            || app.path == "/System/Applications/Mission Control.app"
            || app.path == "/System/Applications/Automator.app"
            || app.path == "/System/Applications/Image Capture.app")
    {
        // Keep Activity Monitor in System Apps if preferred? Standard macOS puts Utilities in System Tools.
        return SYS_UTILS;
    }

    // 14. Remaining built-in macOS System Apps
    if is_system_path {
        return SYS_APPS;
    }

    OTHER
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum HotCorner {
    #[default]
    None,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppSettings {
    #[serde(default = "default_cols")]
    pub cols: usize,
    #[serde(default = "default_rows")]
    pub rows: usize,
    #[serde(default = "default_true")]
    pub launch_at_login: bool,
    #[serde(default)]
    pub hot_corner: HotCorner,
    #[serde(default)]
    pub language: AppLanguage,
}

fn default_cols() -> usize {
    7
}
fn default_rows() -> usize {
    5
}
fn default_true() -> bool {
    true
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            cols: default_cols(),
            rows: default_rows(),
            launch_at_login: true,
            hot_corner: HotCorner::None,
            language: AppLanguage::Auto,
        }
    }
}

impl AppSettings {
    pub fn per_page(&self) -> usize {
        self.cols.clamp(5, 9) * self.rows.clamp(4, 7)
    }

    pub fn sanitized(mut self) -> Self {
        self.cols = self.cols.clamp(5, 9);
        self.rows = self.rows.clamp(4, 7);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_apps() -> Vec<AppEntry> {
        vec![
            AppEntry {
                path: "/Applications/Safari.app".into(),
                bundle_id: "com.apple.Safari".into(),
                display_name: "Safari浏览器".into(),
                english_name: "Safari".into(),
                is_utility: false,
                category: "public.app-category.productivity".into(),
            },
            AppEntry {
                path: "/Applications/Visual Studio Code.app".into(),
                bundle_id: "com.microsoft.VSCode".into(),
                display_name: "Visual Studio Code".into(),
                english_name: "Visual Studio Code".into(),
                is_utility: false,
                category: "public.app-category.developer-tools".into(),
            },
            AppEntry {
                path: "/System/Applications/Utilities/Terminal.app".into(),
                bundle_id: "com.apple.Terminal".into(),
                display_name: "终端".into(),
                english_name: "Terminal".into(),
                is_utility: true,
                category: "public.app-category.utilities".into(),
            },
        ]
    }

    #[test]
    fn default_layout_groups_utilities_into_other_folder() {
        let apps = sample_apps();
        let layout = LayoutData::build_default(&apps, 35);
        assert_eq!(layout.pages.len(), 1);
        assert_eq!(layout.pages[0].len(), 3);
        assert!(matches!(
            &layout.pages[0][2],
            GridItem::Folder(f) if f.name == "其他" && f.apps.len() == 1
        ));
    }

    #[test]
    fn drop_app_onto_app_creates_folder_and_remove_unwraps() {
        let apps = sample_apps();
        let mut layout = LayoutData::build_default(&apps, 35);
        let fid = layout
            .drop_app_onto_target(0, 1, 0, 0)
            .expect("folder should be created");
        assert_eq!(layout.pages[0].len(), 2);
        assert!(matches!(&layout.pages[0][0], GridItem::Folder(f) if f.apps.len() == 2));

        assert!(layout.remove_app_from_folder(&fid, "/Applications/Visual Studio Code.app", 35));
        assert_eq!(layout.pages[0].len(), 3);
        assert!(matches!(&layout.pages[0][0], GridItem::App { .. }));
    }

    #[test]
    fn bilingual_and_acronym_search_works() {
        let apps = sample_apps();
        let map: HashMap<String, AppEntry> =
            apps.iter().map(|a| (a.path.clone(), a.clone())).collect();
        let layout = LayoutData::build_default(&apps, 35);

        assert_eq!(
            layout.search_apps("vsc", &map),
            vec!["/Applications/Visual Studio Code.app"]
        );
        assert_eq!(
            layout.search_apps("终端", &map),
            vec!["/System/Applications/Utilities/Terminal.app"]
        );
        assert_eq!(
            layout.search_apps("term", &map),
            vec!["/System/Applications/Utilities/Terminal.app"]
        );
    }

    #[test]
    fn insert_app_into_folder_at_exact_index() {
        let apps = sample_apps();
        let mut layout = LayoutData::build_default(&apps, 35);
        let folder_id = match &layout.pages[0][2] {
            GridItem::Folder(f) => f.id.clone(),
            _ => panic!("expected folder"),
        };
        assert!(layout.insert_app_into_folder_at(0, 0, &folder_id, 0));
        let folder = layout.find_folder(&folder_id).unwrap();
        assert_eq!(folder.apps.len(), 2);
        assert_eq!(folder.apps[0], "/Applications/Safari.app");
    }

    #[test]
    fn grid_density_roundtrip_preserves_all_items_without_overflow() {
        let apps: Vec<AppEntry> = (0..60)
            .map(|i| AppEntry {
                path: format!("/Applications/App{i:02}.app"),
                bundle_id: format!("dev.test.app{i:02}"),
                display_name: format!("App {i:02}"),
                english_name: format!("App {i:02}"),
                is_utility: i >= 54,
                category: String::new(),
            })
            .collect();

        let mut layout = LayoutData::build_default(&apps, 35); // 7x5
        let count_all = |l: &LayoutData| -> usize {
            l.pages
                .iter()
                .flat_map(|p| p.iter())
                .map(|it| match it {
                    GridItem::App { .. } => 1,
                    GridItem::Folder(f) => f.apps.len(),
                })
                .sum()
        };
        assert_eq!(count_all(&layout), 60);

        for cap in [24usize, 48, 35, 40, 24] {
            layout.enforce_page_capacity(cap);
            assert_eq!(count_all(&layout), 60);
            for page in &layout.pages {
                assert!(page.len() <= cap, "page overflowed capacity {cap}");
            }
        }
    }

    #[test]
    fn smart_auto_organize_and_compact_preserve_all_apps() {
        let apps = vec![
            AppEntry {
                path: "/Applications/Google Chrome.app".into(),
                bundle_id: "com.google.Chrome".into(),
                display_name: "Google Chrome".into(),
                english_name: "Google Chrome".into(),
                is_utility: false,
                category: String::new(),
            },
            AppEntry {
                path: "/Applications/Microsoft Edge.app".into(),
                bundle_id: "com.microsoft.edgemac".into(),
                display_name: "Microsoft Edge".into(),
                english_name: "Microsoft Edge".into(),
                is_utility: false,
                category: String::new(),
            },
            AppEntry {
                path: "/Applications/Visual Studio Code.app".into(),
                bundle_id: "com.microsoft.VSCode".into(),
                display_name: "Visual Studio Code".into(),
                english_name: "Visual Studio Code".into(),
                is_utility: false,
                category: "public.app-category.developer-tools".into(),
            },
            AppEntry {
                path: "/System/Applications/Utilities/Terminal.app".into(),
                bundle_id: "com.apple.Terminal".into(),
                display_name: "终端".into(),
                english_name: "Terminal".into(),
                is_utility: true,
                category: "public.app-category.utilities".into(),
            },
            AppEntry {
                path: "/Applications/Blender.app".into(),
                bundle_id: "org.blenderfoundation.blender".into(),
                display_name: "Blender".into(),
                english_name: "Blender".into(),
                is_utility: false,
                category: String::new(),
            },
        ];
        let map: HashMap<String, AppEntry> =
            apps.iter().map(|a| (a.path.clone(), a.clone())).collect();

        let mut layout = LayoutData::build_default(&apps, 35);
        let summary = layout.smart_auto_organize(&map, 35);
        assert_eq!(summary.total_apps, 5);
        assert_eq!(summary.folder_count, 2); // 浏览器 (2), 开发工具 (2); Blender (1) stays standalone!
        assert_eq!(layout.pages.len(), 1);
        assert_eq!(layout.pages[0].len(), 3);

        // Now scatter across 2 pages and verify compact_and_sort preserves the 2 folders & packs to 1 page
        let moved = layout.pages[0].pop().unwrap();
        layout.pages.push(vec![moved]);
        let compact = layout.compact_and_sort(&map, 35);
        assert_eq!(compact.total_apps, 5);
        assert_eq!(compact.folder_count, 2);
        assert_eq!(compact.total_pages, 1);
    }

    #[test]
    fn smart_auto_organize_curated_categories_order_and_routing() {
        let mk = |path: &str, bid: &str, disp: &str, eng: &str, util: bool| AppEntry {
            path: path.into(),
            bundle_id: bid.into(),
            display_name: disp.into(),
            english_name: eng.into(),
            is_utility: util,
            category: String::new(),
        };
        let apps = vec![
            // 系统应用
            mk(
                "/System/Applications/Notes.app",
                "com.apple.Notes",
                "备忘录",
                "Notes",
                false,
            ),
            mk(
                "/System/Applications/Calendar.app",
                "com.apple.iCal",
                "日历",
                "Calendar",
                false,
            ),
            // 系统工具
            mk(
                "/System/Applications/Utilities/Disk Utility.app",
                "com.apple.DiskUtility",
                "磁盘工具",
                "Disk Utility",
                true,
            ),
            mk(
                "/System/Applications/Time Machine.app",
                "com.apple.backup.launcher",
                "时间机器",
                "Time Machine",
                false,
            ),
            // 安全插件 (must NOT leak into Social!)
            mk(
                "/Applications/微信支付商户平台证书工具.app",
                "com.wxpay.cert",
                "微信支付商户平台证书工具",
                "wxpay",
                false,
            ),
            mk(
                "/Applications/CCBMacSecureKeyboard.app",
                "com.ccb.sec",
                "CCBMacSecureKeyboard",
                "CCBMacSecureKeyboard",
                false,
            ),
            // 文档办公
            mk(
                "/Applications/wpsoffice.app",
                "com.kingsoft.wpsoffice.mac",
                "WPS Office",
                "wpsoffice",
                false,
            ),
            mk(
                "/Applications/Notepadnext.app",
                "com.notepadnext",
                "Notepadnext",
                "Notepadnext",
                false,
            ),
            // 硬件 EDA
            mk(
                "/Applications/嘉立创EDA(专业版).app",
                "com.jlc.eda",
                "嘉立创EDA(专业版)",
                "lceda",
                false,
            ),
            mk(
                "/Applications/jlc-assistant.app",
                "com.jlc.assistant",
                "嘉立创下单助手",
                "jlc-assistant",
                false,
            ),
            // 图像创作
            mk(
                "/Applications/Velo.app",
                "dev.velo.viewer",
                "Velo",
                "Velo",
                false,
            ),
            mk(
                "/Applications/Blender.app",
                "org.blenderfoundation.blender",
                "Blender",
                "Blender",
                false,
            ),
            // 影音娱乐
            mk(
                "/Applications/NeteaseMusic.app",
                "com.netease.163music",
                "网易云音乐",
                "NeteaseMusic",
                false,
            ),
            mk(
                "/Applications/VLC.app",
                "org.videolan.vlc",
                "VLC",
                "VLC",
                false,
            ),
            // 网络与远程
            mk(
                "/Applications/Clash Verge.app",
                "io.github.clash-verge-rev",
                "Clash Verge",
                "Clash Verge",
                false,
            ),
            mk(
                "/Applications/ToDesk.app",
                "com.youqu.todesk",
                "ToDesk",
                "ToDesk",
                false,
            ),
            // 云盘下载
            mk(
                "/Applications/BaiduNetdisk.app",
                "com.baidu.BaiduNetdisk-mac",
                "百度网盘",
                "BaiduNetdisk",
                false,
            ),
            mk(
                "/Applications/Motrix.app",
                "net.agalwood.Motrix",
                "Motrix",
                "Motrix",
                false,
            ),
            // 实用工具
            mk(
                "/System/Applications/System Settings.app",
                "com.apple.systempreferences",
                "系统设置",
                "System Settings",
                false,
            ),
            mk(
                "/System/Applications/App Store.app",
                "com.apple.AppStore",
                "App Store",
                "App Store",
                false,
            ),
            // 浏览器
            mk(
                "/Applications/Safari.app",
                "com.apple.Safari",
                "Safari 浏览器",
                "Safari",
                false,
            ),
            mk(
                "/Applications/Google Chrome.app",
                "com.google.Chrome",
                "Google Chrome",
                "Google Chrome",
                false,
            ),
            // 社交沟通
            mk(
                "/Applications/WeChat.app",
                "com.tencent.xinWeChat",
                "微信",
                "WeChat",
                false,
            ),
            mk(
                "/System/Applications/Mail.app",
                "com.apple.mail",
                "邮件",
                "Mail",
                false,
            ),
            // 开发工具
            mk(
                "/Applications/Visual Studio Code.app",
                "com.microsoft.VSCode",
                "Visual Studio Code",
                "Visual Studio Code",
                false,
            ),
            mk(
                "/System/Applications/Utilities/Terminal.app",
                "com.apple.Terminal",
                "终端",
                "Terminal",
                true,
            ),
            // AI 工具
            mk(
                "/Applications/Claude.app",
                "com.anthropic.claudefordesktop",
                "Claude",
                "Claude",
                false,
            ),
            mk(
                "/Applications/Antigravity.app",
                "com.google.antigravity",
                "Antigravity",
                "Antigravity",
                false,
            ),
        ];
        let map: HashMap<String, AppEntry> =
            apps.iter().map(|a| (a.path.clone(), a.clone())).collect();
        let mut layout = LayoutData::build_default(&apps, 35);
        let summary = layout.smart_auto_organize(&map, 35);

        assert_eq!(summary.total_apps, apps.len());
        assert_eq!(summary.folder_count, 14);
        let names: Vec<String> = layout.pages[0]
            .iter()
            .filter_map(|it| match it {
                GridItem::Folder(f) => Some(f.name.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            names,
            vec![
                "系统应用",
                "系统工具",
                "安全插件",
                "文档办公",
                "硬件 EDA",
                "图像创作",
                "影音娱乐",
                "网络与远程",
                "云盘下载",
                "实用工具",
                "浏览器",
                "社交沟通",
                "开发工具",
                "AI 工具",
            ]
        );
    }

    #[test]
    fn drop_app_directly_onto_existing_folder_before_and_after_source() {
        let apps = sample_apps();
        // Default layout: [0: Safari, 1: VSCode, 2: Folder("其他", [Terminal])]
        let mut layout = LayoutData::build_default(&apps, 35);
        // Case 1: src_idx (0) < dst_idx (2)
        let fid = layout
            .drop_app_onto_target(0, 0, 0, 2)
            .expect("drop before folder should append");
        assert_eq!(layout.pages[0].len(), 2);
        let folder = layout.find_folder(&fid).unwrap();
        assert_eq!(folder.apps.len(), 2);
        assert_eq!(folder.apps[1], "/Applications/Safari.app");

        // Move folder to index 0, leaving VSCode at index 1, then test src_idx (1) > dst_idx (0)
        assert!(layout.move_item(0, 1, 0, 0, 35));
        let fid2 = layout
            .drop_app_onto_target(0, 1, 0, 0)
            .expect("drop after folder should append");
        assert_eq!(fid2, fid);
        assert_eq!(layout.pages[0].len(), 1);
        let folder2 = layout.find_folder(&fid).unwrap();
        assert_eq!(folder2.apps.len(), 3);
        assert_eq!(folder2.apps[2], "/Applications/Visual Studio Code.app");
    }

    #[test]
    fn pull_out_of_folder_to_main_slot_and_between_folders() {
        let apps = sample_apps();
        let mut layout = LayoutData::build_default(&apps, 35);
        // Put Safari + VSCode into a second folder ("B"), while "其他" has [Terminal]
        let f_b = layout.drop_app_onto_target(0, 1, 0, 0).unwrap();
        let f_other = match &layout.pages[0][1] {
            GridItem::Folder(f) => f.id.clone(),
            _ => panic!("expected 其他 folder"),
        };

        // 1. Move VSCode from folder B directly into folder 其他 at index 0
        assert!(layout.move_app_between_folders(
            &f_b,
            "/Applications/Visual Studio Code.app",
            &f_other,
            0
        ));
        // Folder B had only Safari left so it unwrapped to standalone Safari at slot 0!
        assert!(matches!(
            &layout.pages[0][0],
            GridItem::App { path } if path == "/Applications/Safari.app"
        ));
        let other = layout.find_folder(&f_other).unwrap();
        assert_eq!(
            other.apps,
            vec![
                "/Applications/Visual Studio Code.app",
                "/System/Applications/Utilities/Terminal.app",
            ]
        );

        // 2. Extract VSCode out of 其他 directly onto main-grid slot 0 (before Safari!)
        assert!(layout.extract_app_from_folder_to_main(
            &f_other,
            "/Applications/Visual Studio Code.app",
            0,
            0,
            35
        ));
        assert_eq!(layout.pages[0].len(), 3);
        assert!(matches!(
            &layout.pages[0][0],
            GridItem::App { path } if path == "/Applications/Visual Studio Code.app"
        ));
    }

    #[test]
    fn settings_deserialize_old_schema_and_english_smart_organize() {
        let old_json = r#"{"cols":8,"rows":5,"launch_at_login":true,"hot_corner":"top_left"}"#;
        let parsed: AppSettings = serde_json::from_str(old_json).unwrap();
        assert_eq!(parsed.cols, 8);
        assert_eq!(parsed.rows, 5);
        assert_eq!(parsed.language, AppLanguage::Auto);

        let apps = vec![
            AppEntry {
                path: "/Applications/Google Chrome.app".into(),
                bundle_id: "com.google.Chrome".into(),
                display_name: "Google Chrome".into(),
                english_name: "Google Chrome".into(),
                is_utility: false,
                category: String::new(),
            },
            AppEntry {
                path: "/Applications/Safari.app".into(),
                bundle_id: "com.apple.Safari".into(),
                display_name: "Safari".into(),
                english_name: "Safari".into(),
                is_utility: false,
                category: String::new(),
            },
        ];
        let map: HashMap<String, AppEntry> =
            apps.iter().map(|a| (a.path.clone(), a.clone())).collect();
        let mut layout = LayoutData::build_default(&apps, 35);
        let summary = layout.smart_auto_organize_in_lang(&map, 35, Lang::En);
        assert_eq!(summary.folder_count, 1);
        assert!(matches!(
            &layout.pages[0][0],
            GridItem::Folder(f) if f.name == "Browsers"
        ));
    }
}
