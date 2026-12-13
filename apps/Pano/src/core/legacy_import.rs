use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::{Path, PathBuf};

use crate::core::i18n::{self, Lang};
use crate::core::model::{AppEntry, FolderItem, GridItem, LayoutData};

const SQLITE_OK: c_int = 0;
const SQLITE_ROW: c_int = 100;
const SQLITE_OPEN_READONLY: c_int = 0x0000_0001;

// macOS `_CS_DARWIN_USER_DIR` constant from <unistd.h>
const CS_DARWIN_USER_DIR: c_int = 65536;

#[link(name = "sqlite3")]
unsafe extern "C" {
    fn sqlite3_open_v2(
        filename: *const c_char,
        pp_db: *mut *mut c_void,
        flags: c_int,
        z_vfs: *const c_char,
    ) -> c_int;
    fn sqlite3_close(db: *mut c_void) -> c_int;
    fn sqlite3_prepare_v2(
        db: *mut c_void,
        z_sql: *const c_char,
        n_byte: c_int,
        pp_stmt: *mut *mut c_void,
        pz_tail: *mut *const c_char,
    ) -> c_int;
    fn sqlite3_step(stmt: *mut c_void) -> c_int;
    fn sqlite3_finalize(stmt: *mut c_void) -> c_int;
    fn sqlite3_column_int64(stmt: *mut c_void, i_col: c_int) -> i64;
    fn sqlite3_column_text(stmt: *mut c_void, i_col: c_int) -> *const u8;
}

unsafe extern "C" {
    fn confstr(name: c_int, buf: *mut c_char, len: usize) -> usize;
}

/// Locates macOS's legacy Launchpad SQLite database (`$DARWIN_USER_DIR/com.apple.dock.launchpad/db/db`).
pub fn legacy_launchpad_db_path() -> Option<PathBuf> {
    let mut buf = vec![0u8; 1024];
    let len = unsafe {
        confstr(
            CS_DARWIN_USER_DIR,
            buf.as_mut_ptr() as *mut c_char,
            buf.len(),
        )
    };
    if len == 0 || len > buf.len() {
        return None;
    }
    let dir_cstr = unsafe { CStr::from_ptr(buf.as_ptr() as *const c_char) };
    let dir = dir_cstr.to_str().ok()?;
    let db_path = PathBuf::from(dir)
        .join("com.apple.dock.launchpad")
        .join("db")
        .join("db");
    if db_path.is_file() {
        Some(db_path)
    } else {
        None
    }
}

#[derive(Debug, Clone)]
struct DbRow {
    rowid: i64,
    kind: i64, // 1=root, 2=folder, 3=page, 4=app
    parent_id: i64,
    ordering: i64,
    app_title: String,
    bundle_id: String,
    group_title: String,
}

/// Imports the user's legacy macOS Launchpad pages, folders, and ordering (read-only),
/// matching entries against currently installed applications and appending newly installed apps.
pub fn import_legacy_launchpad_layout(
    installed: &[AppEntry],
    per_page: usize,
) -> Result<(LayoutData, ImportSummary), String> {
    let db_path = legacy_launchpad_db_path().ok_or_else(|| {
        i18n::t(
            "未在本机找到 macOS 原版启动台布局数据库",
            "No classic macOS Launchpad database was found on this Mac.",
        )
        .to_string()
    })?;
    import_from_db_path(&db_path, installed, per_page)
}

#[derive(Debug, Clone, Default)]
pub struct ImportSummary {
    pub matched_apps: usize,
    pub imported_folders: usize,
    pub total_pages: usize,
}

pub fn import_from_db_path(
    db_path: &Path,
    installed: &[AppEntry],
    per_page: usize,
) -> Result<(LayoutData, ImportSummary), String> {
    let rows = read_db_rows(db_path)?;
    if rows.is_empty() {
        return Err(i18n::t(
            "原版启动台数据库中没有可导入的布局数据",
            "The classic Launchpad database contains no importable layout data.",
        )
        .to_string());
    }

    // Build lookup tables from installed apps.
    let mut by_bundle: HashMap<String, &AppEntry> = HashMap::new();
    let mut by_title: HashMap<String, &AppEntry> = HashMap::new();
    for app in installed {
        if !app.bundle_id.is_empty() {
            by_bundle.insert(app.bundle_id.to_lowercase(), app);
        }
        by_title.insert(app.display_name.to_lowercase(), app);
        by_title.insert(app.english_name.to_lowercase(), app);
    }

    let mut children_by_parent: HashMap<i64, Vec<&DbRow>> = HashMap::new();
    for r in &rows {
        children_by_parent.entry(r.parent_id).or_default().push(r);
    }
    for list in children_by_parent.values_mut() {
        list.sort_by_key(|r| (r.ordering, r.rowid));
    }

    // Main Launchpad root is `type = 1` with `parent_id = 0` and lowest rowid (typically rowid = 1).
    let main_root = rows
        .iter()
        .filter(|r| r.kind == 1 && r.parent_id == 0)
        .min_by_key(|r| r.rowid)
        .map(|r| r.rowid)
        .unwrap_or(1);

    let root_pages: Vec<&DbRow> = children_by_parent
        .get(&main_root)
        .map(|v| v.iter().copied().filter(|r| r.kind == 3).collect())
        .unwrap_or_default();

    let mut layout = LayoutData::default();
    let mut placed_paths: HashSet<String> = HashSet::new();
    let mut matched_apps = 0usize;
    let mut imported_folders = 0usize;

    let resolve_app = |row: &DbRow, placed: &mut HashSet<String>| -> Option<String> {
        let matched = if !row.bundle_id.is_empty() {
            by_bundle.get(&row.bundle_id.to_lowercase()).copied()
        } else {
            None
        }
        .or_else(|| {
            if !row.app_title.is_empty() {
                by_title.get(&row.app_title.to_lowercase()).copied()
            } else {
                None
            }
        });

        let app = matched?;
        if placed.insert(app.path.clone()) {
            Some(app.path.clone())
        } else {
            None
        }
    };

    for page_row in root_pages {
        let mut page_items: Vec<GridItem> = Vec::new();
        if let Some(items) = children_by_parent.get(&page_row.rowid) {
            for item in items {
                match item.kind {
                    // Direct app on page
                    4 => {
                        if let Some(path) = resolve_app(item, &mut placed_paths) {
                            matched_apps += 1;
                            page_items.push(GridItem::app(path));
                        }
                    }
                    // Folder on page
                    2 => {
                        let mut folder_apps: Vec<String> = Vec::new();
                        if let Some(folder_pages) = children_by_parent.get(&item.rowid) {
                            for fp in folder_pages.iter().filter(|r| r.kind == 3) {
                                if let Some(app_rows) = children_by_parent.get(&fp.rowid) {
                                    for ar in app_rows.iter().filter(|r| r.kind == 4) {
                                        if let Some(path) = resolve_app(ar, &mut placed_paths) {
                                            matched_apps += 1;
                                            folder_apps.push(path);
                                        }
                                    }
                                }
                            }
                        }
                        if !folder_apps.is_empty() {
                            let id = layout.allocate_folder_id();
                            let title = if item.group_title.trim().is_empty() {
                                "文件夹".to_string()
                            } else {
                                item.group_title.trim().to_string()
                            };
                            imported_folders += 1;
                            page_items.push(GridItem::Folder(FolderItem {
                                id,
                                name: title,
                                apps: folder_apps,
                            }));
                        }
                    }
                    _ => {}
                }
            }
        }
        if !page_items.is_empty() {
            layout.pages.push(page_items);
        }
    }

    if matched_apps == 0 {
        return Err(i18n::t(
            "原版启动台数据库中未匹配到本机已安装应用",
            "No installed apps matched the classic Launchpad database.",
        )
        .to_string());
    }

    // Keep the user's original curated pages clean and intact, and place newly installed
    // post-migration apps neatly onto a fresh trailing page instead of crowding Page 1!
    let mut newly_installed: Vec<&AppEntry> = installed
        .iter()
        .filter(|a| !placed_paths.contains(&a.path))
        .collect();
    newly_installed.sort_by(|a, b| {
        natord::compare(
            &a.display_name.to_lowercase(),
            &b.display_name.to_lowercase(),
        )
    });
    if !newly_installed.is_empty() {
        let cap = per_page.max(1);
        for chunk in newly_installed.chunks(cap) {
            layout
                .pages
                .push(chunk.iter().map(|a| GridItem::app(&a.path)).collect());
        }
    }
    layout.enforce_page_capacity(per_page);

    let summary = ImportSummary {
        matched_apps,
        imported_folders,
        total_pages: layout.pages.len(),
    };
    Ok((layout, summary))
}

fn read_db_rows(db_path: &Path) -> Result<Vec<DbRow>, String> {
    let c_path = CString::new(db_path.to_string_lossy().as_bytes())
        .map_err(|_| i18n::t("无效的数据库路径", "Invalid database path.").to_string())?;

    let mut db: *mut c_void = std::ptr::null_mut();
    let rc = unsafe {
        sqlite3_open_v2(
            c_path.as_ptr(),
            &mut db,
            SQLITE_OPEN_READONLY,
            std::ptr::null(),
        )
    };
    if rc != SQLITE_OK || db.is_null() {
        if !db.is_null() {
            unsafe { sqlite3_close(db) };
        }
        return Err(match i18n::active_lang() {
            Lang::Zh => format!("无法只读打开原版启动台数据库 (SQLite rc={rc})"),
            Lang::En => {
                format!("Unable to open classic Launchpad database read-only (SQLite rc={rc})")
            }
        });
    }

    let sql = CString::new(
        "SELECT i.rowid, i.type, i.parent_id, i.ordering, \
                COALESCE(a.title, ''), COALESCE(a.bundleid, ''), COALESCE(g.title, '') \
         FROM items i \
         LEFT JOIN apps a ON a.item_id = i.rowid \
         LEFT JOIN groups g ON g.item_id = i.rowid;",
    )
    .expect("valid SQL");

    let mut stmt: *mut c_void = std::ptr::null_mut();
    let prep_rc =
        unsafe { sqlite3_prepare_v2(db, sql.as_ptr(), -1, &mut stmt, std::ptr::null_mut()) };
    if prep_rc != SQLITE_OK || stmt.is_null() {
        unsafe { sqlite3_close(db) };
        return Err(match i18n::active_lang() {
            Lang::Zh => format!("原版启动台数据库表结构不兼容 (SQLite rc={prep_rc})"),
            Lang::En => {
                format!("Incompatible classic Launchpad database schema (SQLite rc={prep_rc})")
            }
        });
    }

    let mut rows = Vec::new();
    unsafe {
        while sqlite3_step(stmt) == SQLITE_ROW {
            let rowid = sqlite3_column_int64(stmt, 0);
            let kind = sqlite3_column_int64(stmt, 1);
            let parent_id = sqlite3_column_int64(stmt, 2);
            let ordering = sqlite3_column_int64(stmt, 3);
            let app_title = read_col_str(stmt, 4);
            let bundle_id = read_col_str(stmt, 5);
            let group_title = read_col_str(stmt, 6);
            rows.push(DbRow {
                rowid,
                kind,
                parent_id,
                ordering,
                app_title,
                bundle_id,
                group_title,
            });
        }
        sqlite3_finalize(stmt);
        sqlite3_close(db);
    }

    Ok(rows)
}

unsafe fn read_col_str(stmt: *mut c_void, col: c_int) -> String {
    let ptr = unsafe { sqlite3_column_text(stmt, col) };
    if ptr.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(ptr as *const c_char) }
        .to_string_lossy()
        .into_owned()
}
