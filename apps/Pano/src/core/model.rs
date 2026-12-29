mod category;
mod folders;
#[cfg(test)]
mod tests;
use category::classify_app_bucket;

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::core::i18n::{AppLanguage, Lang};

/// Metadata for a discovered macOS `.app` bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppEntry {
    pub path: String,
    pub resolved_icon_path: Option<String>,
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

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum BackgroundMode {
    #[default]
    Live,
    Image,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppSettings {
    #[serde(default = "default_cols")]
    pub cols: usize,
    #[serde(default = "default_rows")]
    pub rows: usize,
    #[serde(default = "default_icon_scale")]
    pub icon_scale: u8,
    #[serde(default = "default_true")]
    pub launch_at_login: bool,
    #[serde(default)]
    pub hot_corner: HotCorner,
    #[serde(default)]
    pub language: AppLanguage,
    #[serde(default)]
    pub background: BackgroundMode,
    #[serde(default)]
    pub has_background_image: bool,
    #[serde(default = "default_blur")]
    pub live_blur: u8,
    #[serde(default = "default_blur")]
    pub image_blur: u8,
}

pub const MIN_ICON_SCALE: u8 = 75;
pub const MAX_ICON_SCALE: u8 = 125;

pub const fn default_icon_scale() -> u8 {
    100
}

pub const fn default_blur() -> u8 {
    100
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
            icon_scale: default_icon_scale(),
            launch_at_login: true,
            hot_corner: HotCorner::None,
            language: AppLanguage::Auto,
            background: BackgroundMode::Live,
            has_background_image: false,
            live_blur: default_blur(),
            image_blur: default_blur(),
        }
    }
}

impl AppSettings {
    pub fn blur_strength(&self) -> u8 {
        match self.background {
            BackgroundMode::Live => self.live_blur,
            BackgroundMode::Image => self.image_blur,
        }
    }

    pub fn set_blur_strength(&mut self, strength: u8) {
        let target = match self.background {
            BackgroundMode::Live => &mut self.live_blur,
            BackgroundMode::Image => &mut self.image_blur,
        };
        *target = strength.min(100);
    }

    pub fn per_page(&self) -> usize {
        self.cols.clamp(5, 9) * self.rows.clamp(4, 7)
    }

    pub fn sanitized(mut self) -> Self {
        self.cols = self.cols.clamp(5, 9);
        self.rows = self.rows.clamp(4, 7);
        self.icon_scale = self.icon_scale.clamp(MIN_ICON_SCALE, MAX_ICON_SCALE);
        self.live_blur = self.live_blur.min(100);
        self.image_blur = self.image_blur.min(100);
        if !self.has_background_image {
            self.background = BackgroundMode::Live;
        }
        self
    }
}
