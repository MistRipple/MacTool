mod backup;
mod pinboards;
mod retention;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::core::blob_store::{Attachment, item_attachments};
use crate::core::model::{ClipItem, ClipKind, FilterTab, OcrStatus, Pinboard, ensure_private_dir};

const SQLITE_OK: c_int = 0;
const SQLITE_ROW: c_int = 100;
const SQLITE_DONE: c_int = 101;
const SQLITE_OPEN_READWRITE: c_int = 0x0000_0002;
const SQLITE_OPEN_CREATE: c_int = 0x0000_0004;
const SQLITE_OPEN_FULLMUTEX: c_int = 0x0001_0000;
const SQLITE_OPEN_NOFOLLOW: c_int = 0x0100_0000;

/// Special destructor pointer telling SQLite to copy the bound text/blob immediately.
const SQLITE_TRANSIENT: isize = -1;

#[link(name = "sqlite3")]
unsafe extern "C" {
    fn sqlite3_open_v2(
        filename: *const c_char,
        pp_db: *mut *mut c_void,
        flags: c_int,
        z_vfs: *const c_char,
    ) -> c_int;
    fn sqlite3_close_v2(db: *mut c_void) -> c_int;
    fn sqlite3_exec(
        db: *mut c_void,
        sql: *const c_char,
        callback: *const c_void,
        arg: *mut c_void,
        errmsg: *mut *mut c_char,
    ) -> c_int;
    fn sqlite3_free(ptr: *mut c_void);
    fn sqlite3_errmsg(db: *mut c_void) -> *const c_char;
    fn sqlite3_busy_timeout(db: *mut c_void, ms: c_int) -> c_int;
    fn sqlite3_db_mutex(db: *mut c_void) -> *mut c_void;
    fn sqlite3_db_filename(db: *mut c_void, name: *const c_char) -> *const c_char;
    fn sqlite3_db_readonly(db: *mut c_void, name: *const c_char) -> c_int;
    fn sqlite3_get_autocommit(db: *mut c_void) -> c_int;
    fn sqlite3_mutex_enter(mutex: *mut c_void);
    fn sqlite3_mutex_leave(mutex: *mut c_void);
    fn sqlite3_last_insert_rowid(db: *mut c_void) -> i64;
    fn sqlite3_prepare_v2(
        db: *mut c_void,
        z_sql: *const c_char,
        n_byte: c_int,
        pp_stmt: *mut *mut c_void,
        pz_tail: *mut *const c_char,
    ) -> c_int;
    fn sqlite3_step(stmt: *mut c_void) -> c_int;
    fn sqlite3_finalize(stmt: *mut c_void) -> c_int;
    fn sqlite3_bind_int64(stmt: *mut c_void, idx: c_int, val: i64) -> c_int;
    fn sqlite3_bind_text(
        stmt: *mut c_void,
        idx: c_int,
        val: *const c_char,
        n_bytes: c_int,
        destructor: isize,
    ) -> c_int;
    fn sqlite3_bind_null(stmt: *mut c_void, idx: c_int) -> c_int;
    fn sqlite3_column_int64(stmt: *mut c_void, i_col: c_int) -> i64;
    fn sqlite3_column_type(stmt: *mut c_void, i_col: c_int) -> c_int;
    fn sqlite3_column_text(stmt: *mut c_void, i_col: c_int) -> *const u8;
    fn sqlite3_column_bytes(stmt: *mut c_void, i_col: c_int) -> c_int;
}

/// Payload for inserting or deduplicating a new clipboard capture.
#[derive(Debug, Clone)]
pub struct NewClipInput {
    pub content_hash: String,
    pub kind: ClipKind,
    pub plain_text: String,
    pub note: String,
    pub ocr_text: String,
    pub ocr_status: OcrStatus,
    pub pinyin_full: String,
    pub pinyin_initials: String,
    pub blob_hash: Option<String>,
    pub blob_ext: Option<String>,
    pub thumb_hash: Option<String>,
    pub rtf_blob_hash: Option<String>,
    pub file_paths: Vec<String>,
    pub byte_size: i64,
    pub width: i32,
    pub height: i32,
    pub source_bundle_id: String,
    pub source_app_name: String,
    pub is_pinned: bool,
    pub created_at: Option<i64>,
    pub last_used_at: Option<i64>,
}

pub(crate) struct RestoreItem {
    pub input: NewClipInput,
    pub copy_count: i64,
    pub pinboards: Vec<String>,
}

pub(crate) struct RestoreReferences {
    pub kind: ClipKind,
    pub blob_hash: Option<String>,
    pub blob_ext: Option<String>,
    pub thumb_hash: Option<String>,
    pub rtf_blob_hash: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OcrStats {
    pub total_images: usize,
    pub indexed_images: usize,
    pub pending_images: usize,
    pub failed_images: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DbStats {
    pub total_items: usize,
    pub pinned_items: usize,
    pub image_items: usize,
    pub pinboard_count: usize,
}

/// Thread-safe handle to Reko's SQLite database (opened with `FULLMUTEX` + `WAL`).
pub struct HistoryDb {
    raw: *mut c_void,
}

// SAFETY: Opened with `SQLITE_OPEN_FULLMUTEX`, which serializes all SQLite calls internally.
unsafe impl Send for HistoryDb {}
unsafe impl Sync for HistoryDb {}

impl Drop for HistoryDb {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe {
                sqlite3_close_v2(self.raw);
            }
            self.raw = std::ptr::null_mut();
        }
    }
}

// FULLMUTEX uses a recursive per-connection mutex. Holding it across a transaction
// also excludes SQLite calls from the OCR thread sharing this handle.
struct ConnectionLock<'a> {
    _db: &'a HistoryDb,
    mutex: *mut c_void,
}

impl Drop for ConnectionLock<'_> {
    fn drop(&mut self) {
        unsafe { sqlite3_mutex_leave(self.mutex) };
    }
}

struct Transaction<'a>(&'a HistoryDb);

impl Transaction<'_> {
    fn rollback_if_active(&self) -> Result<(), String> {
        if unsafe { sqlite3_get_autocommit(self.0.raw) } == 0 {
            self.0.exec("ROLLBACK")?;
        }
        Ok(())
    }
}

impl Drop for Transaction<'_> {
    fn drop(&mut self) {
        let _ = self.rollback_if_active();
    }
}

struct Stmt {
    raw: *mut c_void,
}

impl Drop for Stmt {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe {
                sqlite3_finalize(self.raw);
            }
        }
    }
}

impl Stmt {
    fn bind_i64(&self, idx: i32, val: i64) -> Result<(), String> {
        let rc = unsafe { sqlite3_bind_int64(self.raw, idx as c_int, val) };
        if rc == SQLITE_OK {
            Ok(())
        } else {
            Err(format!("sqlite3_bind_int64 failed ({rc})"))
        }
    }

    fn bind_str(&self, idx: i32, val: &str) -> Result<(), String> {
        let byte_len = c_int::try_from(val.len()).map_err(|_| "数据库文本超出长度限制")?;
        let rc = unsafe {
            sqlite3_bind_text(
                self.raw,
                idx as c_int,
                val.as_ptr() as *const c_char,
                byte_len,
                SQLITE_TRANSIENT,
            )
        };
        if rc == SQLITE_OK {
            Ok(())
        } else {
            Err(format!("sqlite3_bind_text failed ({rc})"))
        }
    }

    fn bind_opt_str(&self, idx: i32, val: Option<&str>) -> Result<(), String> {
        match val {
            Some(s) => self.bind_str(idx, s),
            None => {
                let rc = unsafe { sqlite3_bind_null(self.raw, idx as c_int) };
                if rc == SQLITE_OK {
                    Ok(())
                } else {
                    Err(format!("sqlite3_bind_null failed ({rc})"))
                }
            }
        }
    }

    fn col_i64(&self, col: i32) -> i64 {
        unsafe { sqlite3_column_int64(self.raw, col as c_int) }
    }

    fn required_i64(&self, col: i32) -> Result<i64, String> {
        const SQLITE_INTEGER: c_int = 1;
        if unsafe { sqlite3_column_type(self.raw, col) } != SQLITE_INTEGER {
            return Err(format!("数据库列 {col} 的整数类型无效"));
        }
        Ok(self.col_i64(col))
    }

    fn required_i32(&self, col: i32) -> Result<i32, String> {
        i32::try_from(self.required_i64(col)?).map_err(|_| format!("数据库列 {col} 的数值越界"))
    }

    fn col_str(&self, col: i32) -> Result<String, String> {
        self.col_opt_str(col)?
            .ok_or_else(|| format!("数据库文本列 {col} 意外为空"))
    }

    fn col_opt_str(&self, col: i32) -> Result<Option<String>, String> {
        const SQLITE_TEXT: c_int = 3;
        const SQLITE_NULL: c_int = 5;
        unsafe {
            match sqlite3_column_type(self.raw, col) {
                SQLITE_NULL => return Ok(None),
                SQLITE_TEXT => (),
                _ => return Err(format!("数据库列 {col} 的文本类型无效")),
            }
            let ptr = sqlite3_column_text(self.raw, col);
            if ptr.is_null() {
                return Err(format!("无法读取数据库文本列 {col}"));
            }
            let len = sqlite3_column_bytes(self.raw, col) as usize;
            let bytes = std::slice::from_raw_parts(ptr, len);
            std::str::from_utf8(bytes)
                .map(|s| Some(s.to_owned()))
                .map_err(|e| format!("数据库列 {col} 的 UTF-8 无效: {e}"))
        }
    }

    fn col_kind(&self, col: i32) -> Result<ClipKind, String> {
        let raw = self.col_str(col)?;
        let kind = ClipKind::from_str(&raw);
        if kind.as_str() == raw {
            return Ok(kind);
        }
        Err(format!("数据库列 {col} 的历史项目类型无效"))
    }
}

pub fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

impl HistoryDb {
    pub fn open(path: &Path) -> Result<Self, String> {
        if path == Path::new(":memory:") {
            return Self::open_in_memory();
        }
        Self::open_file(path, false)
    }

    /// Requires an existing Reko database before running schema initialization.
    pub(crate) fn open_existing_history(path: &Path) -> Result<Self, String> {
        Self::open_file(path, true)
    }

    fn open_file(path: &Path, require_existing: bool) -> Result<Self, String> {
        let parent = path
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        if !require_existing && !parent.try_exists().map_err(|e| e.to_string())? {
            ensure_private_dir(parent).map_err(|e| format!("准备数据库目录失败: {e}"))?;
        }
        // macOS temporary directories can have a symlinked ancestor (/var). Resolve the
        // parent only, so NOFOLLOW still protects the selected database file itself.
        let path = parent
            .canonicalize()
            .map_err(|e| format!("读取数据库目录失败: {e}"))?
            .join(path.file_name().ok_or("数据库文件名无效")?);
        let path_c = CString::new(path.as_os_str().as_encoded_bytes())
            .map_err(|_| "数据库路径包含空字节".to_string())?;
        let mut raw: *mut c_void = std::ptr::null_mut();
        let mut flags = SQLITE_OPEN_READWRITE | SQLITE_OPEN_FULLMUTEX | SQLITE_OPEN_NOFOLLOW;
        if !require_existing {
            flags |= SQLITE_OPEN_CREATE;
        }
        let rc = unsafe { sqlite3_open_v2(path_c.as_ptr(), &mut raw, flags, std::ptr::null()) };
        if rc != SQLITE_OK || raw.is_null() {
            let msg = if !raw.is_null() {
                let s = unsafe { CStr::from_ptr(sqlite3_errmsg(raw)) }
                    .to_string_lossy()
                    .into_owned();
                unsafe { sqlite3_close_v2(raw) };
                s
            } else {
                format!("rc={rc}")
            };
            return Err(format!("打开 SQLite 数据库失败: {msg}"));
        }

        unsafe { sqlite3_busy_timeout(raw, 3000) };
        let db = Self { raw };
        if unsafe { sqlite3_db_readonly(raw, c"main".as_ptr()) } != 0 {
            return Err("历史数据库无法写入".into());
        }
        if require_existing {
            db.verify_history_tables()?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::symlink_metadata(&path)
                .map_err(|e| e.to_string())?
                .permissions()
                .mode()
                & 0o7777;
            if mode & 0o200 == 0 {
                return Err("历史数据库所有者缺少写权限".into());
            }
            let private_mode = mode & 0o600;
            // Avoid closing a second descriptor for the database inode: POSIX close
            // can release locks belonging to another SQLite connection in this process.
            if mode != private_mode
                && unsafe {
                    libc::fchmodat(
                        libc::AT_FDCWD,
                        path_c.as_ptr(),
                        private_mode as libc::mode_t,
                        libc::AT_SYMLINK_NOFOLLOW,
                    )
                } != 0
            {
                return Err(format!(
                    "设置数据库权限失败: {}",
                    std::io::Error::last_os_error()
                ));
            }
        }
        db.init_schema()?;
        Ok(db)
    }

    pub fn open_in_memory() -> Result<Self, String> {
        let path_c = CString::new(":memory:").unwrap();
        let mut raw: *mut c_void = std::ptr::null_mut();
        let flags = SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE | SQLITE_OPEN_FULLMUTEX;
        let rc = unsafe { sqlite3_open_v2(path_c.as_ptr(), &mut raw, flags, std::ptr::null()) };
        if rc != SQLITE_OK || raw.is_null() {
            return Err(format!("打开内存 SQLite 失败 (rc={rc})"));
        }
        let db = Self { raw };
        db.init_schema()?;
        Ok(db)
    }

    pub(crate) fn main_database_path(&self) -> Option<PathBuf> {
        use std::os::unix::ffi::OsStrExt;
        let _lock = self.lock_connection();
        let path = unsafe { sqlite3_db_filename(self.raw, c"main".as_ptr()) };
        if path.is_null() {
            return None;
        }
        let bytes = unsafe { CStr::from_ptr(path) }.to_bytes();
        (!bytes.is_empty()).then(|| PathBuf::from(std::ffi::OsStr::from_bytes(bytes)))
    }

    fn lock_connection(&self) -> ConnectionLock<'_> {
        let mutex = unsafe { sqlite3_db_mutex(self.raw) };
        unsafe { sqlite3_mutex_enter(mutex) };
        ConnectionLock { _db: self, mutex }
    }

    fn transaction<T>(
        &self,
        begin: &str,
        work: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        let _lock = self.lock_connection();
        self.exec(begin)?;
        let transaction = Transaction(self);
        work()
            .and_then(|value| {
                self.exec("COMMIT")?;
                Ok(value)
            })
            .map_err(|error| match transaction.rollback_if_active() {
                Ok(()) => error,
                Err(rollback) => format!("{error}；数据库回滚失败: {rollback}"),
            })
    }

    fn last_error(&self) -> String {
        // sqlite3_errmsg's pointer belongs to the connection, including while we copy it.
        let _lock = self.lock_connection();
        unsafe {
            let ptr = sqlite3_errmsg(self.raw);
            if ptr.is_null() {
                "unknown sqlite error".to_string()
            } else {
                CStr::from_ptr(ptr).to_string_lossy().into_owned()
            }
        }
    }

    fn exec(&self, sql: &str) -> Result<(), String> {
        let csql = CString::new(sql).map_err(|_| "SQL 包含空字节".to_string())?;
        let mut errmsg: *mut c_char = std::ptr::null_mut();
        let rc = unsafe {
            sqlite3_exec(
                self.raw,
                csql.as_ptr(),
                std::ptr::null(),
                std::ptr::null_mut(),
                &mut errmsg,
            )
        };
        if rc != SQLITE_OK {
            let msg = if !errmsg.is_null() {
                let s = unsafe { CStr::from_ptr(errmsg) }
                    .to_string_lossy()
                    .into_owned();
                unsafe { sqlite3_free(errmsg as *mut c_void) };
                s
            } else {
                self.last_error()
            };
            return Err(format!("SQL 执行失败: {msg}"));
        }
        Ok(())
    }

    fn prepare(&self, sql: &str) -> Result<Stmt, String> {
        let byte_len = c_int::try_from(sql.len()).map_err(|_| "SQL 语句超出长度限制")?;
        let mut raw_stmt: *mut c_void = std::ptr::null_mut();
        let rc = unsafe {
            sqlite3_prepare_v2(
                self.raw,
                sql.as_ptr() as *const c_char,
                byte_len,
                &mut raw_stmt,
                std::ptr::null_mut(),
            )
        };
        if rc != SQLITE_OK || raw_stmt.is_null() {
            return Err(format!("SQL prepare 失败: {}", self.last_error()));
        }
        Ok(Stmt { raw: raw_stmt })
    }

    fn next_row(&self, stmt: &Stmt) -> Result<bool, String> {
        match unsafe { sqlite3_step(stmt.raw) } {
            SQLITE_ROW => Ok(true),
            SQLITE_DONE => Ok(false),
            rc => Err(format!("SQL step 失败 (rc={rc}): {}", self.last_error())),
        }
    }

    fn step_done(&self, stmt: &Stmt) -> Result<(), String> {
        if self.next_row(stmt)? {
            return Err("SQL 语句意外返回数据行".to_string());
        }
        Ok(())
    }

    fn verify_history_tables(&self) -> Result<(), String> {
        // A positive rootpage identifies a real table, excluding views and virtual tables.
        let schema = self.prepare(
            "SELECT COUNT(*) FROM main.sqlite_master
             WHERE (type = 'table' AND rootpage > 0 AND name IN ('clip_items', 'pinboards', 'pinboard_items'))
                OR (type = 'table' AND rootpage = 0 AND name = 'clip_fts')
                OR (type = 'trigger' AND tbl_name = 'clip_items' AND name IN ('clip_items_ai', 'clip_items_au', 'clip_items_ad'))"
        )?;
        if !self.next_row(&schema)? || schema.col_i64(0) != 7 {
            return Err("已有文件缺少 Reko 历史数据库结构".to_string());
        }
        self.step_done(&schema)?;
        for sql in [
            format!("{SELECT_ITEM_COLS} FROM main.clip_items c LIMIT 0"),
            "SELECT id, name, color_hex, sort_order, created_at FROM main.pinboards LIMIT 0".into(),
            "SELECT pinboard_id, item_id, added_at FROM main.pinboard_items LIMIT 0".into(),
        ] {
            self.step_done(&self.prepare(&sql)?)?;
        }
        Ok(())
    }

    fn init_schema(&self) -> Result<(), String> {
        self.exec(
            r#"
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA foreign_keys = ON;

            CREATE TABLE IF NOT EXISTS clip_items (
                id               INTEGER PRIMARY KEY AUTOINCREMENT,
                content_hash     TEXT NOT NULL UNIQUE,
                kind             TEXT NOT NULL,
                plain_text       TEXT NOT NULL DEFAULT '',
                note             TEXT NOT NULL DEFAULT '',
                ocr_text         TEXT NOT NULL DEFAULT '',
                ocr_status       INTEGER NOT NULL DEFAULT 0,
                pinyin_full      TEXT NOT NULL DEFAULT '',
                pinyin_initials  TEXT NOT NULL DEFAULT '',
                blob_hash        TEXT,
                blob_ext         TEXT,
                thumb_hash       TEXT,
                rtf_blob_hash    TEXT,
                file_paths_json  TEXT NOT NULL DEFAULT '[]',
                byte_size        INTEGER NOT NULL DEFAULT 0,
                width            INTEGER NOT NULL DEFAULT 0,
                height           INTEGER NOT NULL DEFAULT 0,
                source_bundle_id TEXT NOT NULL DEFAULT '',
                source_app_name  TEXT NOT NULL DEFAULT '',
                is_pinned        INTEGER NOT NULL DEFAULT 0,
                copy_count       INTEGER NOT NULL DEFAULT 1,
                created_at       INTEGER NOT NULL,
                last_used_at     INTEGER NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_clip_last_used ON clip_items(last_used_at DESC, id DESC);
            CREATE INDEX IF NOT EXISTS idx_clip_kind ON clip_items(kind, last_used_at DESC);
            CREATE INDEX IF NOT EXISTS idx_clip_pinned ON clip_items(is_pinned, last_used_at DESC);
            CREATE INDEX IF NOT EXISTS idx_clip_ocr_status ON clip_items(ocr_status);

            CREATE TABLE IF NOT EXISTS pinboards (
                id         INTEGER PRIMARY KEY AUTOINCREMENT,
                name       TEXT NOT NULL UNIQUE,
                color_hex  TEXT NOT NULL DEFAULT '#3B82F6',
                sort_order INTEGER NOT NULL DEFAULT 0,
                created_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS pinboard_items (
                pinboard_id INTEGER NOT NULL REFERENCES pinboards(id) ON DELETE CASCADE,
                item_id     INTEGER NOT NULL REFERENCES clip_items(id) ON DELETE CASCADE,
                added_at    INTEGER NOT NULL,
                PRIMARY KEY (pinboard_id, item_id)
            );

            CREATE VIRTUAL TABLE IF NOT EXISTS clip_fts USING fts5(
                plain_text,
                note,
                ocr_text,
                pinyin_full,
                pinyin_initials,
                source_app_name,
                content='clip_items',
                content_rowid='id',
                tokenize='trigram'
            );

            CREATE TRIGGER IF NOT EXISTS clip_items_ai AFTER INSERT ON clip_items BEGIN
                INSERT INTO clip_fts(rowid, plain_text, note, ocr_text, pinyin_full, pinyin_initials, source_app_name)
                VALUES (new.id, new.plain_text, new.note, new.ocr_text, new.pinyin_full, new.pinyin_initials, new.source_app_name);
            END;

            CREATE TRIGGER IF NOT EXISTS clip_items_ad AFTER DELETE ON clip_items BEGIN
                INSERT INTO clip_fts(clip_fts, rowid, plain_text, note, ocr_text, pinyin_full, pinyin_initials, source_app_name)
                VALUES ('delete', old.id, old.plain_text, old.note, old.ocr_text, old.pinyin_full, old.pinyin_initials, old.source_app_name);
            END;

            CREATE TRIGGER IF NOT EXISTS clip_items_au AFTER UPDATE OF plain_text, note, ocr_text, pinyin_full, pinyin_initials, source_app_name ON clip_items BEGIN
                INSERT INTO clip_fts(clip_fts, rowid, plain_text, note, ocr_text, pinyin_full, pinyin_initials, source_app_name)
                VALUES ('delete', old.id, old.plain_text, old.note, old.ocr_text, old.pinyin_full, old.pinyin_initials, old.source_app_name);
                INSERT INTO clip_fts(rowid, plain_text, note, ocr_text, pinyin_full, pinyin_initials, source_app_name)
                VALUES (new.id, new.plain_text, new.note, new.ocr_text, new.pinyin_full, new.pinyin_initials, new.source_app_name);
            END;
            "#,
        )
    }

    /// Inserts a new clip or bumps an existing duplicate by `content_hash`.
    /// Returns `(item_id, was_new_insert)`.
    pub fn upsert_item(&self, input: &NewClipInput) -> Result<(i64, bool), String> {
        self.transaction("BEGIN IMMEDIATE", || {
            let now = now_unix_secs();
            let created_at = input.created_at.unwrap_or(now);
            let last_used_at = input.last_used_at.unwrap_or(now);

            if let Some(existing_id) = self.id_by_hash(&input.content_hash)? {
                let upd = self.prepare(
                    "UPDATE clip_items
                 SET last_used_at = ?1,
                     copy_count = MIN(copy_count, 9223372036854775806) + 1,
                     source_bundle_id = CASE WHEN ?2 != '' THEN ?2 ELSE source_bundle_id END,
                     source_app_name = CASE WHEN ?3 != '' THEN ?3 ELSE source_app_name END,
                     rtf_blob_hash = COALESCE(?4, rtf_blob_hash),
                     kind = CASE WHEN kind = 'text' AND ?5 = 'rtf' THEN 'rtf' ELSE kind END,
                     thumb_hash = COALESCE(thumb_hash, ?6),
                     ocr_status = CASE WHEN kind = 'image' AND ocr_status = 0 AND ?7 = 1
                                       THEN 1 ELSE ocr_status END
                 WHERE id = ?8",
                )?;
                upd.bind_i64(1, last_used_at)?;
                upd.bind_str(2, &input.source_bundle_id)?;
                upd.bind_str(3, &input.source_app_name)?;
                upd.bind_opt_str(4, input.rtf_blob_hash.as_deref())?;
                upd.bind_str(5, input.kind.as_str())?;
                upd.bind_opt_str(6, input.thumb_hash.as_deref())?;
                upd.bind_i64(7, input.ocr_status as i64)?;
                upd.bind_i64(8, existing_id)?;
                self.step_done(&upd)?;
                return Ok((existing_id, false));
            }
            let id = self.insert_item(input, 1, created_at, last_used_at)?;
            Ok((id, true))
        })
    }

    fn id_by_hash(&self, hash: &str) -> Result<Option<i64>, String> {
        let stmt = self.prepare("SELECT id FROM clip_items WHERE content_hash = ?1")?;
        stmt.bind_str(1, hash)?;
        if !self.next_row(&stmt)? {
            return Ok(None);
        }
        let id = stmt.col_i64(0);
        self.step_done(&stmt)?;
        Ok(Some(id))
    }

    fn insert_item(
        &self,
        input: &NewClipInput,
        copy_count: i64,
        created_at: i64,
        last_used_at: i64,
    ) -> Result<i64, String> {
        let files_json = serde_json::to_string(&input.file_paths).map_err(|e| e.to_string())?;
        let ins = self.prepare(
            "INSERT INTO clip_items (
                content_hash, kind, plain_text, note, ocr_text, ocr_status,
                pinyin_full, pinyin_initials, blob_hash, blob_ext, thumb_hash, rtf_blob_hash,
                file_paths_json, byte_size, width, height, source_bundle_id, source_app_name,
                is_pinned, copy_count, created_at, last_used_at
             ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6,
                ?7, ?8, ?9, ?10, ?11, ?12,
                ?13, ?14, ?15, ?16, ?17, ?18,
                ?19, ?20, ?21, ?22
             )",
        )?;
        ins.bind_str(1, &input.content_hash)?;
        ins.bind_str(2, input.kind.as_str())?;
        ins.bind_str(3, &input.plain_text)?;
        ins.bind_str(4, &input.note)?;
        ins.bind_str(5, &input.ocr_text)?;
        ins.bind_i64(6, input.ocr_status as i64)?;
        ins.bind_str(7, &input.pinyin_full)?;
        ins.bind_str(8, &input.pinyin_initials)?;
        ins.bind_opt_str(9, input.blob_hash.as_deref())?;
        ins.bind_opt_str(10, input.blob_ext.as_deref())?;
        ins.bind_opt_str(11, input.thumb_hash.as_deref())?;
        ins.bind_opt_str(12, input.rtf_blob_hash.as_deref())?;
        ins.bind_str(13, &files_json)?;
        ins.bind_i64(14, input.byte_size)?;
        ins.bind_i64(15, input.width as i64)?;
        ins.bind_i64(16, input.height as i64)?;
        ins.bind_str(17, &input.source_bundle_id)?;
        ins.bind_str(18, &input.source_app_name)?;
        ins.bind_i64(19, if input.is_pinned { 1 } else { 0 })?;
        ins.bind_i64(20, copy_count)?;
        ins.bind_i64(21, created_at)?;
        ins.bind_i64(22, last_used_at)?;
        self.step_done(&ins)?;
        Ok(unsafe { sqlite3_last_insert_rowid(self.raw) })
    }

    pub fn get_item(&self, id: i64) -> Result<Option<ClipItem>, String> {
        let _lock = self.lock_connection();
        let stmt = self.prepare(&format!(
            "{SELECT_ITEM_COLS} FROM clip_items c WHERE c.id = ?1"
        ))?;
        stmt.bind_i64(1, id)?;
        if self.next_row(&stmt)? {
            let mut item = read_clip_row(&stmt)?;
            self.step_done(&stmt)?;
            drop(stmt);
            item.pinboard_ids = self.pinboard_ids_for_item(item.id)?;
            Ok(Some(item))
        } else {
            Ok(None)
        }
    }

    /// Returns display-only history rows matching `filter` and optional `query` (hybrid FTS5 trigram + short LIKE).
    pub fn query_items(
        &self,
        filter: FilterTab,
        query: &str,
        limit: usize,
    ) -> Result<Vec<HistoryRow>, String> {
        let _lock = self.lock_connection();
        let (join_clause, mut filter_where) = match filter {
            FilterTab::All => ("", "1=1".to_string()),
            FilterTab::Text => ("", "c.kind IN ('text', 'rtf', 'link', 'color')".to_string()),
            FilterTab::Image => ("", "c.kind = 'image'".to_string()),
            FilterTab::File => ("", "c.kind = 'file'".to_string()),
            FilterTab::Pinned => ("", "c.is_pinned = 1".to_string()),
            FilterTab::Pinboard(pb_id) => (
                "INNER JOIN pinboard_items pi ON pi.item_id = c.id",
                format!("pi.pinboard_id = {pb_id}"),
            ),
        };

        let (long, short): (Vec<_>, Vec<_>) = query
            .split_whitespace()
            .partition(|word| word.chars().take(3).count() == 3);
        let mut bindings = Vec::new();
        let mut fts_join = "";
        if !long.is_empty() {
            fts_join = "INNER JOIN clip_fts ON clip_fts.rowid = c.id";
            filter_where.push_str(" AND clip_fts MATCH ?1");
            bindings.push(
                long.iter()
                    .map(|word| format!("\"{}\"", word.replace('"', "\"\"")))
                    .collect::<Vec<_>>()
                    .join(" AND "),
            );
        }
        if !short.is_empty() {
            let patterns: Vec<_> = short
                .iter()
                .map(|word| format!("%{}%", escape_like(word)))
                .collect();
            bindings.push(serde_json::to_string(&patterns).map_err(|e| e.to_string())?);
            // Bind all short terms as rows so a pasted query cannot exceed SQLite's
            // expression-depth or parameter limit by adding another short word.
            filter_where.push_str(
                " AND NOT EXISTS (SELECT 1 FROM json_each(?) term WHERE NOT (
                    c.plain_text LIKE term.value ESCAPE '\\'
                    OR c.note LIKE term.value ESCAPE '\\'
                    OR c.ocr_text LIKE term.value ESCAPE '\\'
                    OR c.pinyin_full LIKE term.value ESCAPE '\\'
                    OR c.pinyin_initials LIKE term.value ESCAPE '\\'
                    OR c.source_app_name LIKE term.value ESCAPE '\\'))",
            );
        }
        let stmt = self.prepare(&format!(
            "{HISTORY_COLS} FROM clip_items c {fts_join} {join_clause} WHERE {filter_where}
             ORDER BY c.is_pinned DESC, c.last_used_at DESC, c.id DESC LIMIT ?"
        ))?;
        for (index, value) in bindings.iter().enumerate() {
            stmt.bind_str(index as i32 + 1, value)?;
        }
        stmt.bind_i64(
            bindings.len() as i32 + 1,
            i64::try_from(limit).unwrap_or(i64::MAX),
        )?;
        let mut items = Vec::new();
        while self.next_row(&stmt)? {
            let summary = read_clip_row(&stmt)?;
            // SQLite text substrings also stop at embedded NULs. Compare byte lengths
            // so a short-looking excerpt can never silently replace the full record.
            let clipped = summary.plain_text.len() as i64 != stmt.required_i64(23)?
                || summary.ocr_text.len() as i64 != stmt.required_i64(24)?;
            items.push(HistoryRow { summary, clipped });
        }
        drop(stmt);
        if !items.is_empty() {
            let ids = items.iter().map(|r| r.summary.id).collect::<Vec<_>>();
            let stmt = self.prepare(
                "SELECT j.key,p.pinboard_id FROM json_each(?1) j
                JOIN pinboard_items p ON p.item_id=j.value ORDER BY j.key,p.pinboard_id",
            )?;
            stmt.bind_str(1, &serde_json::to_string(&ids).map_err(|e| e.to_string())?)?;
            while self.next_row(&stmt)? {
                let pos = stmt.required_i64(0)? as usize;
                items
                    .get_mut(pos)
                    .ok_or("Invalid row")?
                    .summary
                    .pinboard_ids
                    .push(stmt.required_i64(1)?);
            }
        }
        Ok(items)
    }

    pub fn touch_item_used(&self, id: i64) -> Result<(), String> {
        let stmt = self.prepare(
            "UPDATE clip_items SET last_used_at = ?1, copy_count = MIN(copy_count, 9223372036854775806) + 1 WHERE id = ?2",
        )?;
        stmt.bind_i64(1, now_unix_secs())?;
        stmt.bind_i64(2, id)?;
        self.step_done(&stmt)
    }

    pub fn set_pinned(&self, id: i64, pinned: bool) -> Result<(), String> {
        let stmt = self.prepare("UPDATE clip_items SET is_pinned = ?1 WHERE id = ?2")?;
        stmt.bind_i64(1, if pinned { 1 } else { 0 })?;
        stmt.bind_i64(2, id)?;
        self.step_done(&stmt)
    }

    /// Index the note together with the current text and any concurrent OCR result.
    pub fn set_item_note(&self, id: i64, note: &str) -> Result<(), String> {
        self.transaction("BEGIN IMMEDIATE", || {
            let item = self
                .get_item(id)?
                .ok_or_else(|| format!("找不到历史项目 {id}"))?;
            let (full, initials) = crate::platform::pinyin::build_combined_pinyin(
                note,
                &item.plain_text,
                &item.ocr_text,
            );
            self.set_note(id, note, &full, &initials)
        })
    }

    pub fn set_note(
        &self,
        id: i64,
        note: &str,
        pinyin_full: &str,
        pinyin_initials: &str,
    ) -> Result<(), String> {
        let stmt = self.prepare(
            "UPDATE clip_items SET note = ?1, pinyin_full = ?2, pinyin_initials = ?3 WHERE id = ?4",
        )?;
        stmt.bind_str(1, note)?;
        stmt.bind_str(2, pinyin_full)?;
        stmt.bind_str(3, pinyin_initials)?;
        stmt.bind_i64(4, id)?;
        self.step_done(&stmt)
    }

    pub fn update_text_content(
        &self,
        id: i64,
        new_text: &str,
        new_hash: &str,
        new_kind: ClipKind,
        pinyin_full: &str,
        pinyin_initials: &str,
    ) -> Result<(), String> {
        let stmt = self.prepare(
            "UPDATE clip_items
             SET plain_text = ?1,
                 content_hash = ?2,
                 kind = ?3,
                 rtf_blob_hash = NULL,
                 byte_size = ?4,
                 pinyin_full = ?5,
                 pinyin_initials = ?6,
                 last_used_at = ?7
             WHERE id = ?8 RETURNING id",
        )?;
        stmt.bind_str(1, new_text)?;
        stmt.bind_str(2, new_hash)?;
        stmt.bind_str(3, new_kind.as_str())?;
        stmt.bind_i64(4, new_text.len() as i64)?;
        stmt.bind_str(5, pinyin_full)?;
        stmt.bind_str(6, pinyin_initials)?;
        stmt.bind_i64(7, now_unix_secs())?;
        stmt.bind_i64(8, id)?;
        if !self.next_row(&stmt)? {
            return Err(format!("找不到要编辑的历史项目 {id}"));
        }
        self.step_done(&stmt)
    }

    /// Commit a worker result only while the image is still pending. Its search index
    /// includes the latest note even if another connection edited it during recognition.
    pub fn finish_pending_ocr(
        &self,
        id: i64,
        status: OcrStatus,
        text: &str,
    ) -> Result<bool, String> {
        self.transaction("BEGIN IMMEDIATE", || {
            let Some(item) = self.get_item(id)? else {
                return Ok(false);
            };
            if item.kind != ClipKind::Image || item.ocr_status != OcrStatus::Pending {
                return Ok(false);
            }
            let (full, initials) =
                crate::platform::pinyin::build_combined_pinyin(&item.note, &item.plain_text, text);
            self.update_ocr(id, status, text, &full, &initials)?;
            Ok(true)
        })
    }

    pub fn update_ocr(
        &self,
        id: i64,
        status: OcrStatus,
        ocr_text: &str,
        pinyin_full: &str,
        pinyin_initials: &str,
    ) -> Result<(), String> {
        let stmt = self.prepare(
            "UPDATE clip_items
             SET ocr_status = ?1, ocr_text = ?2, pinyin_full = ?3, pinyin_initials = ?4
             WHERE id = ?5 AND ocr_status = 1",
        )?;
        stmt.bind_i64(1, status as i64)?;
        stmt.bind_str(2, ocr_text)?;
        stmt.bind_str(3, pinyin_full)?;
        stmt.bind_str(4, pinyin_initials)?;
        stmt.bind_i64(5, id)?;
        self.step_done(&stmt)
    }

    /// Returns `(id, blob_hash, blob_ext)` for image items waiting for OCR.
    pub fn pending_ocr_items(&self, limit: usize) -> Result<Vec<(i64, String, String)>, String> {
        let _lock = self.lock_connection();
        let stmt = self.prepare(
            "SELECT id, blob_hash, blob_ext FROM clip_items
             WHERE kind = 'image' AND ocr_status = 1 AND blob_hash != ''
             ORDER BY last_used_at DESC LIMIT ?1",
        )?;
        stmt.bind_i64(1, limit as i64)?;
        let mut out = Vec::new();
        while self.next_row(&stmt)? {
            let id = stmt.col_i64(0);
            let hash = stmt.col_str(1)?;
            let ext = stmt.col_opt_str(2)?.unwrap_or_else(|| "png".to_string());
            out.push((id, hash, ext));
        }
        Ok(out)
    }

    /// Marks failed or not-yet-run image items as pending for a manual OCR rescan.
    pub fn queue_unindexed_images_for_ocr(&self) -> Result<(), String> {
        self.exec(
            "UPDATE clip_items SET ocr_status = 1
             WHERE kind = 'image' AND ocr_status IN (0, 3) AND blob_hash != ''",
        )
    }

    pub fn ocr_stats(&self) -> Result<OcrStats, String> {
        let stmt = self.prepare(
            "SELECT
                COUNT(*),
                SUM(CASE WHEN ocr_status = 2 THEN 1 ELSE 0 END),
                SUM(CASE WHEN ocr_status = 1 THEN 1 ELSE 0 END),
                SUM(CASE WHEN ocr_status = 3 THEN 1 ELSE 0 END)
             FROM clip_items WHERE kind = 'image'",
        )?;
        if self.next_row(&stmt)? {
            Ok(OcrStats {
                total_images: stmt.col_i64(0).max(0) as usize,
                indexed_images: stmt.col_i64(1).max(0) as usize,
                pending_images: stmt.col_i64(2).max(0) as usize,
                failed_images: stmt.col_i64(3).max(0) as usize,
            })
        } else {
            Ok(OcrStats::default())
        }
    }

    pub fn db_stats(&self) -> Result<DbStats, String> {
        let stmt = self.prepare(
            "SELECT
                COUNT(*),
                SUM(CASE WHEN is_pinned = 1 THEN 1 ELSE 0 END),
                SUM(CASE WHEN kind = 'image' THEN 1 ELSE 0 END),
                (SELECT COUNT(*) FROM pinboards)
             FROM clip_items",
        )?;
        if self.next_row(&stmt)? {
            Ok(DbStats {
                total_items: stmt.col_i64(0).max(0) as usize,
                pinned_items: stmt.col_i64(1).max(0) as usize,
                image_items: stmt.col_i64(2).max(0) as usize,
                pinboard_count: stmt.col_i64(3).max(0) as usize,
            })
        } else {
            Ok(DbStats::default())
        }
    }

    pub fn delete_item(&self, id: i64) -> Result<(), String> {
        let stmt = self.prepare("DELETE FROM clip_items WHERE id = ?1")?;
        stmt.bind_i64(1, id)?;
        self.step_done(&stmt)
    }

    /// Clears all non-pinned items that do not belong to any Pinboard.
    pub fn clear_unpinned(&self) -> Result<(), String> {
        self.exec(
            "DELETE FROM clip_items
             WHERE is_pinned = 0
               AND id NOT IN (SELECT DISTINCT item_id FROM pinboard_items)",
        )
    }
}

/// Never use display text as a paste, drag or edit payload. Resolve the ID for those operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryRow {
    pub summary: ClipItem,
    pub clipped: bool,
}

// Search predicates still run against the full text and FTS index.
const HISTORY_COLS:&str="SELECT
    c.id,c.content_hash,c.kind,substr(c.plain_text,1,4096),c.note,substr(c.ocr_text,1,4096),c.ocr_status,
    '','',c.blob_hash,c.blob_ext,c.thumb_hash,c.rtf_blob_hash,
    c.file_paths_json,c.byte_size,c.width,c.height,c.source_bundle_id,c.source_app_name,
    c.is_pinned,c.copy_count,c.created_at,c.last_used_at,
    length(CAST(c.plain_text AS BLOB)),length(CAST(c.ocr_text AS BLOB))";

const SELECT_ITEM_COLS: &str = "SELECT
    c.id, c.content_hash, c.kind, c.plain_text, c.note, c.ocr_text, c.ocr_status,
    c.pinyin_full, c.pinyin_initials, c.blob_hash, c.blob_ext, c.thumb_hash, c.rtf_blob_hash,
    c.file_paths_json, c.byte_size, c.width, c.height, c.source_bundle_id, c.source_app_name,
    c.is_pinned, c.copy_count, c.created_at, c.last_used_at";

fn read_clip_row(stmt: &Stmt) -> Result<ClipItem, String> {
    let id = stmt.required_i64(0)?;
    let status = stmt.required_i32(6)?;
    let ocr_status = OcrStatus::from_i32(status);
    if ocr_status as i32 != status {
        return Err(format!("历史项目 {id} 的 OCR 状态无效"));
    }
    let is_pinned = match stmt.required_i64(19)? {
        0 => false,
        1 => true,
        _ => return Err(format!("历史项目 {id} 的置顶状态无效")),
    };
    let file_paths = serde_json::from_str(&stmt.col_str(13)?)
        .map_err(|e| format!("历史项目 {id} 的文件路径无效: {e}"))?;

    Ok(ClipItem {
        id,
        content_hash: stmt.col_str(1)?,
        kind: stmt.col_kind(2)?,
        plain_text: stmt.col_str(3)?,
        note: stmt.col_str(4)?,
        ocr_text: stmt.col_str(5)?,
        ocr_status,
        pinyin_full: stmt.col_str(7)?,
        pinyin_initials: stmt.col_str(8)?,
        blob_hash: stmt.col_opt_str(9)?,
        blob_ext: stmt.col_opt_str(10)?,
        thumb_hash: stmt.col_opt_str(11)?,
        rtf_blob_hash: stmt.col_opt_str(12)?,
        file_paths,
        byte_size: stmt.required_i64(14)?,
        width: stmt.required_i32(15)?,
        height: stmt.required_i32(16)?,
        source_bundle_id: stmt.col_str(17)?,
        source_app_name: stmt.col_str(18)?,
        is_pinned,
        copy_count: stmt.required_i64(20)?,
        created_at: stmt.required_i64(21)?,
        last_used_at: stmt.required_i64(22)?,
        pinboard_ids: Vec::new(),
    })
}

fn escape_like(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}
