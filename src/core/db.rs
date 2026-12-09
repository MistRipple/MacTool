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

    /// Queries items matching `filter` and optional `query` (hybrid FTS5 trigram + short LIKE).
    pub fn query_items(
        &self,
        filter: FilterTab,
        query: &str,
        limit: usize,
    ) -> Result<Vec<ClipItem>, String> {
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
            "{SELECT_ITEM_COLS} FROM clip_items c {fts_join} {join_clause} WHERE {filter_where}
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
            items.push(read_clip_row(&stmt)?);
        }
        drop(stmt);
        for item in &mut items {
            item.pinboard_ids = self.pinboard_ids_for_item(item.id)?;
        }
        Ok(items)
    }

    /// Reads all exportable rows and their memberships from a single SQLite snapshot.
    pub(crate) fn backup_snapshot(&self) -> Result<(Vec<ClipItem>, Vec<Pinboard>), String> {
        self.transaction("BEGIN", || {
            let pinboards = self.list_pinboards()?;
            let stmt = self.prepare(&format!(
                "{SELECT_ITEM_COLS} FROM clip_items c
                 ORDER BY c.is_pinned DESC, c.last_used_at DESC, c.id DESC"
            ))?;
            let mut items = Vec::new();
            let mut positions = HashMap::new();
            while self.next_row(&stmt)? {
                let item = read_clip_row(&stmt)?;
                positions.insert(item.id, items.len());
                items.push(item);
            }
            let links = self
                .prepare("SELECT item_id, pinboard_id FROM pinboard_items ORDER BY pinboard_id")?;
            let board_ids: HashSet<_> = pinboards.iter().map(|board| board.id).collect();
            while self.next_row(&links)? {
                let item_id = links.required_i64(0)?;
                let board_id = links.required_i64(1)?;
                let index = positions
                    .get(&item_id)
                    .ok_or_else(|| format!("找不到分组引用的项目 {item_id}"))?;
                if !board_ids.contains(&board_id) {
                    return Err(format!("找不到项目 {item_id} 引用的分组 {board_id}"));
                }
                items[*index].pinboard_ids.push(board_id);
            }
            Ok((items, pinboards))
        })
    }

    /// The archive is in display order. Publish its staged attachments after the last
    /// successful row write, while the database transaction can still be rolled back.
    pub(crate) fn restore_backup_rows(
        &self,
        pinboards: &[Pinboard],
        items: &[RestoreItem],
        publish: impl FnOnce(&[RestoreReferences]) -> Result<(), String>,
    ) -> Result<(usize, usize), String> {
        self.transaction("BEGIN IMMEDIATE", || {
            let mut board_ids: HashMap<_, _> = self
                .list_pinboards()?
                .into_iter()
                .map(|board| (board.name, board.id))
                .collect();
            let initial_boards = board_ids.len();
            for board in pinboards {
                if !board_ids.contains_key(&board.name) {
                    let id = self.insert_pinboard(
                        &board.name,
                        &board.color_hex,
                        board.sort_order,
                        board.created_at,
                    )?;
                    board_ids.insert(board.name.clone(), id);
                }
            }
            // The larger rowid wins timestamp ties in the UI. Insert the older
            // member of each tie first while keeping every existing local rowid.
            let mut merged_references = Vec::new();
            for item in items.iter().rev() {
                let id = self.restore_item(item, &mut merged_references)?;
                for name in &item.pinboards {
                    let board_id = board_ids
                        .get(name)
                        .ok_or_else(|| format!("找不到备份引用的分组 {name}"))?;
                    self.add_item_to_pinboard(*board_id, id)?;
                }
            }
            publish(&merged_references)?;
            Ok((items.len(), board_ids.len() - initial_boards))
        })
    }

    fn restore_item(
        &self,
        item: &RestoreItem,
        merged_references: &mut Vec<RestoreReferences>,
    ) -> Result<i64, String> {
        let input = &item.input;
        let created = input.created_at.or(input.last_used_at).unwrap_or(0);
        let used = input.last_used_at.unwrap_or(created);
        let local = self.prepare("SELECT id, note, plain_text, ocr_status, ocr_text FROM clip_items WHERE content_hash = ?1")?;
        local.bind_str(1, &input.content_hash)?;
        if !self.next_row(&local)? {
            return self.insert_item(input, item.copy_count, created, used);
        }
        let id = local.required_i64(0)?;
        let note = local.col_str(1)?;
        let ocr = local.col_str(4)?;
        let merged_note = if note.is_empty() { &input.note } else { &note };
        let status = local.required_i32(3)?;
        let (merged_status, merged_ocr) =
            if status != OcrStatus::Done as i32 && input.ocr_status == OcrStatus::Done {
                (OcrStatus::Done as i32, &input.ocr_text)
            } else {
                (status, &ocr)
            };
        let updated_index = if *merged_note != note || *merged_ocr != ocr {
            Some(crate::platform::pinyin::build_combined_pinyin(
                merged_note,
                &local.col_str(2)?,
                merged_ocr,
            ))
        } else {
            None
        };
        self.step_done(&local)?;
        let stmt = self.prepare(
            "UPDATE clip_items SET
                 created_at = MIN(created_at, ?2), last_used_at = MAX(last_used_at, ?3),
                 copy_count = MAX(copy_count, ?4), is_pinned = MAX(is_pinned, ?5),
                 source_bundle_id = CASE WHEN (?6 != '' OR ?7 != '') AND
                                       (?3 > last_used_at OR (source_bundle_id = '' AND source_app_name = ''))
                                       THEN ?6 ELSE source_bundle_id END,
                 source_app_name = CASE WHEN (?6 != '' OR ?7 != '') AND
                                      (?3 > last_used_at OR (source_bundle_id = '' AND source_app_name = ''))
                                      THEN ?7 ELSE source_app_name END,
                 rtf_blob_hash = CASE WHEN ?3 > last_used_at THEN COALESCE(?8, rtf_blob_hash)
                                      ELSE COALESCE(rtf_blob_hash, ?8) END,
                 thumb_hash = COALESCE(thumb_hash, ?9),
                 note = ?10, ocr_status = ?11, ocr_text = ?12,
                 pinyin_full = CASE WHEN ?17 OR pinyin_full = '' THEN ?13 ELSE pinyin_full END,
                 pinyin_initials = CASE WHEN ?17 OR pinyin_initials = '' THEN ?14 ELSE pinyin_initials END,
                 kind = CASE WHEN kind = 'text' AND ?18 = 'rtf' THEN 'rtf' ELSE kind END,
                 blob_hash = COALESCE(blob_hash, ?15),
                 blob_ext = CASE WHEN blob_hash IS NULL THEN ?16
                                 WHEN blob_hash = ?15 THEN COALESCE(blob_ext, ?16) ELSE blob_ext END
             WHERE id = ?1 RETURNING kind, blob_hash, blob_ext, thumb_hash, rtf_blob_hash"
        )?;
        stmt.bind_i64(1, id)?;
        stmt.bind_i64(2, created)?;
        stmt.bind_i64(3, used)?;
        stmt.bind_i64(4, item.copy_count)?;
        stmt.bind_i64(5, i64::from(input.is_pinned))?;
        stmt.bind_str(6, &input.source_bundle_id)?;
        stmt.bind_str(7, &input.source_app_name)?;
        stmt.bind_opt_str(8, input.rtf_blob_hash.as_deref())?;
        stmt.bind_opt_str(9, input.thumb_hash.as_deref())?;
        stmt.bind_str(10, merged_note)?;
        stmt.bind_i64(11, i64::from(merged_status))?;
        stmt.bind_str(12, merged_ocr)?;
        let (full, initials) = updated_index
            .as_ref()
            .map(|(f, i)| (f.as_str(), i.as_str()))
            .unwrap_or((&input.pinyin_full, &input.pinyin_initials));
        stmt.bind_str(13, full)?;
        stmt.bind_str(14, initials)?;
        stmt.bind_opt_str(15, input.blob_hash.as_deref())?;
        stmt.bind_opt_str(16, input.blob_ext.as_deref())?;
        stmt.bind_i64(17, i64::from(updated_index.is_some()))?;
        stmt.bind_str(18, input.kind.as_str())?;
        if !self.next_row(&stmt)? {
            return Err(format!("未能合并历史项目 {id}"));
        }
        merged_references.push(RestoreReferences {
            kind: stmt.col_kind(0)?,
            blob_hash: stmt.col_opt_str(1)?,
            blob_ext: stmt.col_opt_str(2)?,
            thumb_hash: stmt.col_opt_str(3)?,
            rtf_blob_hash: stmt.col_opt_str(4)?,
        });
        self.step_done(&stmt)?;
        Ok(id)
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

    /// Enforces item count, age expiration, and image byte caps while protecting pinned & Pinboard items.
    pub fn prune_to_limits(
        &self,
        max_items: usize,
        max_image_bytes: u64,
        expire_days: u32,
    ) -> Result<(), String> {
        self.transaction("BEGIN IMMEDIATE", || {
            if expire_days > 0 {
                let cutoff = now_unix_secs() - (expire_days as i64) * 86_400;
                let stmt = self.prepare(
                    "DELETE FROM clip_items
                 WHERE is_pinned = 0
                   AND last_used_at < ?1
                   AND id NOT IN (SELECT DISTINCT item_id FROM pinboard_items)",
                )?;
                stmt.bind_i64(1, cutoff)?;
                self.step_done(&stmt)?;
            }

            // Enforce max unpinned item count.
            let count_stmt = self.prepare(
                "DELETE FROM clip_items
             WHERE id IN (
                 SELECT id FROM clip_items
                 WHERE is_pinned = 0
                   AND id NOT IN (SELECT DISTINCT item_id FROM pinboard_items)
                 ORDER BY last_used_at DESC, id DESC
                 LIMIT -1 OFFSET ?1
             )",
            )?;
            count_stmt.bind_i64(1, i64::try_from(max_items).unwrap_or(i64::MAX))?;
            self.step_done(&count_stmt)?;

            // Enforce image disk budget across unpinned image items.
            if max_image_bytes > 0 {
                let img_stmt = self.prepare(
                    "SELECT id, byte_size FROM clip_items
                 WHERE kind = 'image'
                   AND is_pinned = 0
                   AND id NOT IN (SELECT DISTINCT item_id FROM pinboard_items)
                 ORDER BY last_used_at DESC, id DESC",
                )?;
                let mut acc: u64 = 0;
                let mut to_delete = Vec::new();
                while self.next_row(&img_stmt)? {
                    let id = img_stmt.required_i64(0)?;
                    let sz = u64::try_from(img_stmt.required_i64(1)?)
                        .map_err(|_| format!("历史图片 {id} 的大小无效"))?;
                    if sz > max_image_bytes {
                        to_delete.push(id);
                        continue;
                    }
                    acc = acc.saturating_add(sz);
                    if acc > max_image_bytes {
                        to_delete.push(id);
                    }
                }
                drop(img_stmt);
                for id in to_delete {
                    self.delete_item(id)?;
                }
            }
            Ok(())
        })
    }

    /// Includes the exact extension and distinguishes originals from thumbnails.
    pub(crate) fn referenced_attachments(&self) -> Result<HashSet<Attachment>, String> {
        let _lock = self.lock_connection();
        let stmt = self.prepare(
            "SELECT kind, blob_hash, blob_ext, thumb_hash, rtf_blob_hash FROM clip_items",
        )?;
        let mut live = HashSet::new();
        while self.next_row(&stmt)? {
            live.extend(item_attachments(
                stmt.col_kind(0)?,
                stmt.col_opt_str(1)?.as_deref(),
                stmt.col_opt_str(2)?.as_deref(),
                stmt.col_opt_str(3)?.as_deref(),
                stmt.col_opt_str(4)?.as_deref(),
            )?);
        }
        Ok(live)
    }

    // --- Pinboards CRUD ---

    pub fn list_pinboards(&self) -> Result<Vec<Pinboard>, String> {
        let stmt = self.prepare(
            "SELECT id, name, color_hex, sort_order, created_at
             FROM pinboards ORDER BY sort_order ASC, id ASC",
        )?;
        let mut out = Vec::new();
        while self.next_row(&stmt)? {
            out.push(Pinboard {
                id: stmt.required_i64(0)?,
                name: stmt.col_str(1)?,
                color_hex: stmt.col_str(2)?,
                sort_order: stmt.required_i64(3)?,
                created_at: stmt.required_i64(4)?,
            });
        }
        Ok(out)
    }

    pub fn create_pinboard(&self, name: &str, color_hex: &str) -> Result<Pinboard, String> {
        let _lock = self.lock_connection();
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err("分组名称不能为空".to_string());
        }
        let now = now_unix_secs();
        let next_order = self.list_pinboards()?.len() as i64;
        let id = self.insert_pinboard(trimmed, color_hex, next_order, now)?;
        Ok(Pinboard {
            id,
            name: trimmed.to_string(),
            color_hex: color_hex.to_string(),
            sort_order: next_order,
            created_at: now,
        })
    }

    fn insert_pinboard(
        &self,
        name: &str,
        color_hex: &str,
        sort_order: i64,
        created_at: i64,
    ) -> Result<i64, String> {
        let stmt = self.prepare(
            "INSERT INTO pinboards (name, color_hex, sort_order, created_at) VALUES (?1, ?2, ?3, ?4)",
        )?;
        stmt.bind_str(1, name)?;
        stmt.bind_str(2, color_hex)?;
        stmt.bind_i64(3, sort_order)?;
        stmt.bind_i64(4, created_at)?;
        self.step_done(&stmt)?;
        Ok(unsafe { sqlite3_last_insert_rowid(self.raw) })
    }

    pub fn update_pinboard(&self, id: i64, name: &str, color_hex: &str) -> Result<(), String> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err("分组名称不能为空".to_string());
        }
        let stmt = self.prepare("UPDATE pinboards SET name = ?1, color_hex = ?2 WHERE id = ?3")?;
        stmt.bind_str(1, trimmed)?;
        stmt.bind_str(2, color_hex)?;
        stmt.bind_i64(3, id)?;
        self.step_done(&stmt)
    }

    pub fn delete_pinboard(&self, id: i64) -> Result<(), String> {
        let stmt = self.prepare("DELETE FROM pinboards WHERE id = ?1")?;
        stmt.bind_i64(1, id)?;
        self.step_done(&stmt)
    }

    pub fn add_item_to_pinboard(&self, pinboard_id: i64, item_id: i64) -> Result<(), String> {
        let stmt = self.prepare(
            "INSERT OR IGNORE INTO pinboard_items (pinboard_id, item_id, added_at) VALUES (?1, ?2, ?3)",
        )?;
        stmt.bind_i64(1, pinboard_id)?;
        stmt.bind_i64(2, item_id)?;
        stmt.bind_i64(3, now_unix_secs())?;
        self.step_done(&stmt)
    }

    pub fn remove_item_from_pinboard(&self, pinboard_id: i64, item_id: i64) -> Result<(), String> {
        let stmt =
            self.prepare("DELETE FROM pinboard_items WHERE pinboard_id = ?1 AND item_id = ?2")?;
        stmt.bind_i64(1, pinboard_id)?;
        stmt.bind_i64(2, item_id)?;
        self.step_done(&stmt)
    }

    pub fn pinboard_ids_for_item(&self, item_id: i64) -> Result<Vec<i64>, String> {
        let stmt = self.prepare(
            "SELECT pinboard_id FROM pinboard_items WHERE item_id = ?1 ORDER BY pinboard_id ASC",
        )?;
        stmt.bind_i64(1, item_id)?;
        let mut out = Vec::new();
        while self.next_row(&stmt)? {
            out.push(stmt.col_i64(0));
        }
        Ok(out)
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::model::compute_content_hash;

    fn sample_text(text: &str, note: &str, py_full: &str, py_init: &str) -> NewClipInput {
        NewClipInput {
            content_hash: compute_content_hash(ClipKind::Text, text.as_bytes()),
            kind: ClipKind::Text,
            plain_text: text.to_string(),
            note: note.to_string(),
            ocr_text: String::new(),
            ocr_status: OcrStatus::NotApplicable,
            pinyin_full: py_full.to_string(),
            pinyin_initials: py_init.to_string(),
            blob_hash: None,
            blob_ext: None,
            thumb_hash: None,
            rtf_blob_hash: None,
            file_paths: Vec::new(),
            byte_size: text.len() as i64,
            width: 0,
            height: 0,
            source_bundle_id: "com.apple.Notes".to_string(),
            source_app_name: "备忘录".to_string(),
            is_pinned: false,
            created_at: None,
            last_used_at: None,
        }
    }

    #[test]
    fn simultaneous_captures_on_separate_connections_share_one_item() {
        use std::sync::mpsc;
        use std::time::Duration;
        let dir = std::env::temp_dir().join(format!(
            "reko-capture-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = dir.join("history.db");
        let first = HistoryDb::open(&path).unwrap();
        let second = HistoryDb::open(&path).unwrap();
        let input = sample_text("same copied text", "", "", "");
        std::thread::scope(|scope| {
            let (entered, started) = mpsc::channel();
            let (completed, result) = mpsc::channel();
            let id = first
                .transaction("BEGIN IMMEDIATE", || {
                    let id = first.insert_item(&input, 1, 1, 1)?;
                    let capture = &input;
                    scope.spawn(move || {
                        entered.send(()).unwrap();
                        completed.send(second.upsert_item(capture)).unwrap();
                    });
                    started.recv_timeout(Duration::from_secs(5)).unwrap();
                    assert_eq!(
                        result.recv_timeout(Duration::from_millis(100)),
                        Err(mpsc::RecvTimeoutError::Timeout)
                    );
                    Ok(id)
                })
                .unwrap();
            assert_eq!(
                result
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap()
                    .unwrap(),
                (id, false)
            );
            assert_eq!(first.get_item(id).unwrap().unwrap().copy_count, 2);
        });
        drop(first);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn retention_skips_oversized_images_and_rolls_back_failed_cleanup() {
        let db = HistoryDb::open_in_memory().unwrap();
        let mut small = sample_text("small", "", "", "");
        small.kind = ClipKind::Image;
        let mut too_large = sample_text("oversized", "", "", "");
        too_large.kind = ClipKind::Image;
        let (older_id, _) = db.upsert_item(&small).unwrap();
        let (large_id, _) = db.upsert_item(&too_large).unwrap();
        db.prune_to_limits(usize::MAX, 6, 0).unwrap();
        assert!(db.get_item(large_id).unwrap().is_none());
        assert!(db.get_item(older_id).unwrap().is_some());
        let mut expired = sample_text("expired", "", "", "");
        expired.last_used_at = Some(1);
        let (expired_id, _) = db.upsert_item(&expired).unwrap();
        db.exec("CREATE TEMP TRIGGER block_delete BEFORE DELETE ON main.clip_items WHEN old.kind = 'image' BEGIN SELECT raise(ABORT, 'failed cleanup'); END").unwrap();
        assert!(
            db.prune_to_limits(100, 1, 1)
                .unwrap_err()
                .contains("failed cleanup")
        );
        assert!(db.get_item(expired_id).unwrap().is_some());
        assert!(db.get_item(older_id).unwrap().is_some());
    }

    #[test]
    fn empty_image_hash_does_not_block_the_next_ocr_candidate() {
        let db = HistoryDb::open_in_memory().unwrap();
        let mut image = sample_text("image", "", "", "");
        image.kind = ClipKind::Image;
        image.blob_hash = Some("0".repeat(64));
        image.ocr_status = OcrStatus::Pending;
        image.last_used_at = Some(1);
        let (id, _) = db.upsert_item(&image).unwrap();
        image.content_hash = "different image".into();
        image.blob_hash = Some(String::new());
        image.last_used_at = Some(2);
        let (broken, _) = db.upsert_item(&image).unwrap();
        assert_eq!(
            db.pending_ocr_items(1).unwrap(),
            [(id, "0".repeat(64), "png".into())]
        );
        db.update_ocr(broken, OcrStatus::Failed, "", "", "")
            .unwrap();
        db.queue_unindexed_images_for_ocr().unwrap();
        assert_eq!(
            db.get_item(broken).unwrap().unwrap().ocr_status,
            OcrStatus::Failed
        );
    }

    #[test]
    fn recapture_queues_unindexed_images_and_preserves_completed_ocr_and_notes() {
        let db = HistoryDb::open_in_memory().unwrap();
        let mut image = sample_text("", "", "", "");
        image.kind = ClipKind::Image;
        image.blob_hash = Some("0".repeat(64));
        image.blob_ext = Some("png".into());
        let (id, _) = db.upsert_item(&image).unwrap();
        image.thumb_hash = image.blob_hash.clone();
        image.ocr_status = OcrStatus::Pending;
        db.upsert_item(&image).unwrap();
        let stored = db.get_item(id).unwrap().unwrap();
        assert_eq!(stored.thumb_hash, image.thumb_hash);
        assert_eq!(stored.ocr_status, OcrStatus::Pending);
        db.set_item_note(id, "公司").unwrap();
        assert!(db.finish_pending_ocr(id, OcrStatus::Failed, "").unwrap());
        assert_eq!(
            db.query_items(FilterTab::All, "gongsi", 5).unwrap().len(),
            1
        );
        db.queue_unindexed_images_for_ocr().unwrap();
        assert!(db.finish_pending_ocr(id, OcrStatus::Done, "发票").unwrap());
        db.set_item_note(id, "客服").unwrap();
        db.upsert_item(&image).unwrap();
        assert!(!db.finish_pending_ocr(id, OcrStatus::Failed, "").unwrap());
        assert_eq!(
            db.query_items(FilterTab::Image, "kefu fapiao", 5)
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            db.get_item(id).unwrap().unwrap().ocr_status,
            OcrStatus::Done
        );
    }

    #[test]
    fn search_requires_every_long_and_short_word_across_columns() {
        let db = HistoryDb::open_in_memory().unwrap();
        let (wanted, _) = db
            .upsert_item(&sample_text("needle %_", "财", "", ""))
            .unwrap();
        db.upsert_item(&sample_text("needle percent", "财", "", ""))
            .unwrap();
        db.upsert_item(&sample_text("needle %_ third", "", "", ""))
            .unwrap();
        db.upsert_item(&sample_text("other %_", "财", "", ""))
            .unwrap();
        let hits = db
            .query_items(FilterTab::All, "  财  needle\t% _  ", 10)
            .unwrap();
        assert_eq!(
            hits.iter().map(|hit| hit.id).collect::<Vec<_>>(),
            vec![wanted]
        );
        let many = format!("needle {} % _", "财 ".repeat(1200));
        assert_eq!(db.query_items(FilterTab::All, &many, 10).unwrap(), hits);
        let short = db.query_items(FilterTab::All, "财 % _", 10).unwrap();
        assert_eq!(short.len(), 2);
        assert!(
            short
                .iter()
                .all(|hit| hit.note == "财" && hit.plain_text.contains("%_"))
        );
        assert!(
            db.query_items(FilterTab::All, "needle \\", 10)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn read_failure_after_a_row_never_returns_partial_references_or_backup() {
        let db = HistoryDb::open_in_memory().unwrap();
        db.exec(
            "CREATE TEMP VIEW clip_items AS
            SELECT 'image' AS kind, hex(zeroblob(32)) AS blob_hash, 'png' AS blob_ext,
                   NULL AS thumb_hash, NULL AS rtf_blob_hash
            UNION ALL SELECT 'image', abs(-9223372036854775808), 'png', NULL, NULL",
        )
        .unwrap();
        let probe = db.prepare("SELECT blob_hash FROM clip_items").unwrap();
        assert!(db.next_row(&probe).unwrap());
        assert_eq!(probe.col_str(0).unwrap(), "0".repeat(64));
        assert!(
            db.next_row(&probe)
                .unwrap_err()
                .contains("integer overflow")
        );
        drop(probe);
        assert!(
            db.referenced_attachments()
                .unwrap_err()
                .contains("integer overflow")
        );
        db.exec("DROP VIEW temp.clip_items").unwrap();

        let (id, _) = db.upsert_item(&sample_text("file", "", "", "")).unwrap();
        for change in [
            "kind = 'unknown'",
            "ocr_status = 7",
            "is_pinned = 2",
            "width = 4294967296",
        ] {
            db.exec(&format!("UPDATE clip_items SET {change}")).unwrap();
            assert!(db.backup_snapshot().is_err(), "{change}");
            db.exec(
                "UPDATE clip_items SET kind = 'text', ocr_status = 0, is_pinned = 0, width = 0",
            )
            .unwrap();
        }
        db.exec("UPDATE clip_items SET file_paths_json = '[123]'")
            .unwrap();
        assert!(db.backup_snapshot().is_err());
        assert!(db.query_items(FilterTab::All, "", 20).is_err());
        db.exec("UPDATE clip_items SET file_paths_json = '[]';
            CREATE TEMP VIEW pinboards AS SELECT 1 AS id, 'ok' AS name, 'blue' AS color_hex, 1 AS sort_order, 1 AS created_at
            UNION ALL SELECT 2, abs(-9223372036854775808), 'red', 2, 2").unwrap();
        assert!(
            db.list_pinboards()
                .unwrap_err()
                .contains("integer overflow")
        );
        assert!(
            db.backup_snapshot()
                .unwrap_err()
                .contains("integer overflow")
        );
        db.exec("DROP VIEW temp.pinboards;
            CREATE TEMP VIEW pinboard_items AS SELECT 1 AS item_id, abs(-9223372036854775808) AS pinboard_id").unwrap();
        assert!(db.pinboard_ids_for_item(id).is_err());
        assert!(db.get_item(id).is_err());
        assert!(
            db.backup_snapshot()
                .unwrap_err()
                .contains("integer overflow")
        );
    }

    fn archived(text: &str, used: i64, count: i64) -> RestoreItem {
        let mut input = sample_text(text, "", "", "");
        input.created_at = Some(used);
        input.last_used_at = Some(used);
        RestoreItem {
            input,
            copy_count: count,
            pinboards: Vec::new(),
        }
    }

    #[test]
    fn duplicates_expose_rich_text_and_index_merged_ocr_with_the_local_note() {
        for restore in [false, true] {
            let db = HistoryDb::open_in_memory().unwrap();
            let mut rich = archived("formatted snippet", 1, 1);
            let (id, _) = db.upsert_item(&rich.input).unwrap();
            rich.input.kind = ClipKind::Rtf;
            rich.input.rtf_blob_hash = Some("0".repeat(64));
            if restore {
                db.restore_backup_rows(&[], &[rich], |_| Ok(())).unwrap();
            } else {
                db.upsert_item(&rich.input).unwrap();
            }
            assert_eq!(db.get_item(id).unwrap().unwrap().kind, ClipKind::Rtf);
        }
        let db = HistoryDb::open_in_memory().unwrap();
        let mut image = archived("", 1, 1);
        image.input.kind = ClipKind::Image;
        let (id, _) = db.upsert_item(&image.input).unwrap();
        db.set_item_note(id, "公司").unwrap();
        image.input.ocr_text = "发票".into();
        image.input.ocr_status = OcrStatus::Done;
        db.restore_backup_rows(&[], &[image], |_| Ok(())).unwrap();
        assert_eq!(
            db.query_items(FilterTab::Image, "gongsi fapiao", 1)
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn restore_preserves_ties_counts_and_newer_local_metadata() {
        let db = HistoryDb::open_in_memory().unwrap();
        let old = now_unix_secs() - 90 * 86_400;
        let mut archive = [archived("B", old, 1), archived("A", old, 3)];
        archive[1].input.rtf_blob_hash = Some("old-rtf".into());
        db.restore_backup_rows(&[], &archive, |_| Ok(())).unwrap();
        let first = db.backup_snapshot().unwrap();
        assert_eq!(
            first
                .0
                .iter()
                .map(|it| (it.plain_text.as_str(), it.copy_count))
                .collect::<Vec<_>>(),
            [("B", 1), ("A", 3)]
        );
        db.restore_backup_rows(&[], &archive, |_| Ok(())).unwrap();
        assert_eq!(db.backup_snapshot().unwrap(), first);

        let mut local = archive[1].input.clone();
        local.last_used_at = None;
        local.source_bundle_id = "example.editor".into();
        local.source_app_name = "Editor".into();
        local.rtf_blob_hash = Some("new-rtf".into());
        let (id, _) = db.upsert_item(&local).unwrap();
        db.set_note(id, "local note", "", "").unwrap();
        let before = db.get_item(id).unwrap().unwrap();
        assert_eq!(before.copy_count, 4);
        db.restore_backup_rows(&[], &archive, |references| {
            assert!(
                references
                    .iter()
                    .any(|r| r.rtf_blob_hash.as_deref() == Some("new-rtf"))
            );
            Ok(())
        })
        .unwrap();
        db.prune_to_limits(500, 0, 30).unwrap();
        assert_eq!(db.get_item(id).unwrap(), Some(before));

        archive[1].input.last_used_at = Some(now_unix_secs() + 100);
        archive[1].copy_count = 10;
        db.restore_backup_rows(&[], &archive, |_| Ok(())).unwrap();
        let newer = db.get_item(id).unwrap().unwrap();
        assert_eq!(newer.copy_count, 10);
        assert_eq!(newer.source_app_name, archive[1].input.source_app_name);
        assert_eq!(newer.rtf_blob_hash, archive[1].input.rtf_blob_hash);
        assert_eq!(newer.created_at, old);
        archive[1].copy_count = i64::MAX;
        db.restore_backup_rows(&[], &archive, |_| Ok(())).unwrap();
        db.touch_item_used(id).unwrap();
        assert_eq!(db.get_item(id).unwrap().unwrap().copy_count, i64::MAX);
    }

    #[test]
    fn restore_rolls_back_rows_boards_and_links_on_sql_and_publication_errors() {
        let db = HistoryDb::open_in_memory().unwrap();
        let board = Pinboard {
            id: 789,
            name: "Restored".into(),
            color_hex: "red".into(),
            sort_order: 12,
            created_at: 345,
        };
        let mut rows = [
            archived("last insert", 20, 1),
            archived("first insert", 10, 1),
        ];
        rows[0].pinboards.push("missing".into());
        rows[1].pinboards.push(board.name.clone());
        let boards = [board];
        assert!(
            db.restore_backup_rows(&boards, &rows, |_| panic!("unvalidated rows published"))
                .is_err()
        );
        assert_eq!(db.backup_snapshot().unwrap(), (vec![], vec![]));
        rows[0].pinboards.clear();
        db.exec("CREATE TEMP TRIGGER fail_link BEFORE INSERT ON main.pinboard_items BEGIN SELECT raise(ABORT, 'forced link failure'); END").unwrap();
        assert!(
            db.restore_backup_rows(&boards, &rows, |_| panic!("failed rows published"))
                .unwrap_err()
                .contains("forced link failure")
        );
        db.exec("DROP TRIGGER temp.fail_link").unwrap();
        assert_eq!(db.backup_snapshot().unwrap(), (vec![], vec![]));
        assert_eq!(
            db.restore_backup_rows(&boards, &rows, |_| Err("publish error".into())),
            Err("publish error".into())
        );
        assert_eq!(db.backup_snapshot().unwrap(), (vec![], vec![]));
        // A deferred foreign-key error is reported only at COMMIT, after publish returned OK.
        let mut published = false;
        let commit_error = db.restore_backup_rows(&boards, &rows, |_| {
            db.exec(
                "PRAGMA defer_foreign_keys = ON;
                     INSERT INTO pinboard_items VALUES (-1, -1, 0)",
            )?;
            published = true;
            Ok(())
        });
        assert!(published);
        assert!(commit_error.unwrap_err().contains("FOREIGN KEY"));
        assert_eq!(db.backup_snapshot().unwrap(), (vec![], vec![]));
        assert_eq!(
            db.restore_backup_rows(&boards, &rows, |_| Ok(())).unwrap(),
            (2, 1)
        );
        let (items, restored) = db.backup_snapshot().unwrap();
        assert_eq!(restored[0].sort_order, 12);
        assert_eq!(restored[0].created_at, 345);
        assert_eq!(items[1].pinboard_ids, [restored[0].id]);
        assert_eq!(
            db.restore_backup_rows(&boards, &rows, |_| Ok(())).unwrap(),
            (2, 0)
        );
        assert_eq!(db.backup_snapshot().unwrap(), (items, restored));
    }

    #[test]
    fn concurrent_ocr_survives_restore_rollback_and_respects_restored_results() {
        use std::sync::mpsc;
        use std::time::Duration;
        let db = HistoryDb::open_in_memory().unwrap();
        let mut image = archived("image", 12, 1);
        image.input.kind = ClipKind::Image;
        image.input.ocr_status = OcrStatus::Pending;
        let (id, _) = db.upsert_item(&image.input).unwrap();
        image.input.ocr_status = OcrStatus::Done;
        image.input.ocr_text = "from backup".into();
        std::thread::scope(|scope| {
            let (start, wait) = mpsc::channel();
            let (attempt, entered) = mpsc::channel();
            let (finished, done) = mpsc::channel();
            let worker_db = &db;
            scope.spawn(move || {
                wait.recv_timeout(Duration::from_secs(5)).unwrap();
                attempt.send(()).unwrap();
                worker_db
                    .update_ocr(id, OcrStatus::Done, "from worker", "", "")
                    .unwrap();
                finished.send(()).unwrap();
            });
            let result = db.restore_backup_rows(&[], std::slice::from_ref(&image), |_| {
                start.send(()).unwrap();
                entered.recv_timeout(Duration::from_secs(5)).unwrap();
                assert_eq!(
                    done.recv_timeout(Duration::from_millis(100)),
                    Err(mpsc::RecvTimeoutError::Timeout)
                );
                Err("restore failed".into())
            });
            assert_eq!(result, Err("restore failed".into()));
            done.recv_timeout(Duration::from_secs(5)).unwrap();
        });
        assert_eq!(db.get_item(id).unwrap().unwrap().ocr_text, "from worker");
        db.exec("UPDATE clip_items SET ocr_status=1, ocr_text=''")
            .unwrap();
        db.restore_backup_rows(&[], &[image], |_| Ok(())).unwrap();
        db.update_ocr(id, OcrStatus::Failed, "", "", "").unwrap();
        assert_eq!(db.get_item(id).unwrap().unwrap().ocr_text, "from backup");
    }

    #[test]
    fn existing_open_rejects_missing_partial_unrelated_and_symlinked_databases() {
        let dir = std::env::temp_dir().join(format!(
            "reko-open-existing-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("history.db");
        assert_eq!(
            HistoryDb::open(Path::new(":memory:"))
                .unwrap()
                .main_database_path(),
            None
        );
        assert!(HistoryDb::open_existing_history(&path).is_err());
        assert!(!path.exists());
        let db = HistoryDb::open(&path).unwrap();
        drop(HistoryDb::open_existing_history(&path).unwrap());
        #[cfg(unix)]
        {
            let link = dir.join("link.db");
            std::os::unix::fs::symlink(&path, &link).unwrap();
            assert!(HistoryDb::open_existing_history(&link).is_err());
            assert!(HistoryDb::open(&link).is_err());
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o400)).unwrap();
            assert!(HistoryDb::open_existing_history(&path).is_err());
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o400
            );
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        db.exec("DROP TRIGGER clip_items_au").unwrap();
        assert!(HistoryDb::open_existing_history(&path).is_err());
        let other = dir.canonicalize().unwrap().join("unrelated.db");
        let attach = db.prepare("ATTACH DATABASE ?1 AS other").unwrap();
        attach.bind_str(1, other.to_str().unwrap()).unwrap();
        db.step_done(&attach).unwrap();
        drop(attach);
        db.exec("CREATE TABLE other.unrelated (data TEXT); DETACH other")
            .unwrap();
        assert!(HistoryDb::open_existing_history(&other).is_err());
        drop(db);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn edit_reports_deleted_id_and_duplicate_hash_without_changing_rows() {
        let db = HistoryDb::open_in_memory().unwrap();
        let first = sample_text("keep", "", "", "");
        let (first_id, _) = db.upsert_item(&first).unwrap();
        let (other_id, _) = db.upsert_item(&sample_text("other", "", "", "")).unwrap();
        let edit = || {
            db.update_text_content(
                other_id,
                "keep",
                &first.content_hash,
                ClipKind::Text,
                "",
                "",
            )
        };
        assert!(edit().is_err());
        assert_eq!(db.get_item(other_id).unwrap().unwrap().plain_text, "other");
        db.delete_item(other_id).unwrap();
        assert!(edit().is_err());
        assert_eq!(db.get_item(first_id).unwrap().unwrap().plain_text, "keep");
    }

    #[test]
    fn fts5_trigram_short_like_pinyin_and_pinboard_protection() {
        let db = HistoryDb::open_in_memory().unwrap();
        let (id1, new1) = db
            .upsert_item(&sample_text(
                "91310000MA1K3XYZ88",
                "公司发票抬头",
                "gongsifapiaotaitou",
                "gsfptt",
            ))
            .unwrap();
        assert!(new1);
        // Duplicate upsert bumps copy_count instead of creating a second row.
        let (id1_dup, new1_dup) = db
            .upsert_item(&sample_text(
                "91310000MA1K3XYZ88",
                "公司发票抬头",
                "gongsifapiaotaitou",
                "gsfptt",
            ))
            .unwrap();
        assert_eq!(id1, id1_dup);
        assert!(!new1_dup);
        assert_eq!(db.get_item(id1).unwrap().unwrap().copy_count, 2);

        let (id2, _) = db
            .upsert_item(&sample_text("普通临时复制内容", "", "putonglinshi", "ptls"))
            .unwrap();

        // FTS5 trigram Chinese substring search (>=3 chars)
        let r_cn = db.query_items(FilterTab::All, "发票抬", 50).unwrap();
        assert_eq!(r_cn.len(), 1);
        assert_eq!(r_cn[0].id, id1);

        // Short 2-char Chinese search via LIKE fallback
        let r_short = db.query_items(FilterTab::All, "发票", 50).unwrap();
        assert_eq!(r_short.len(), 1);
        assert_eq!(r_short[0].id, id1);

        // Pinyin initials search
        let r_py = db.query_items(FilterTab::All, "gsfp", 50).unwrap();
        assert_eq!(r_py.len(), 1);
        assert_eq!(r_py[0].id, id1);

        // Pinboard protects item from clear_unpinned and prune_to_limits
        let pb = db.create_pinboard("常用财务", "#10B981").unwrap();
        db.add_item_to_pinboard(pb.id, id1).unwrap();

        let in_pb = db.query_items(FilterTab::Pinboard(pb.id), "", 50).unwrap();
        assert_eq!(in_pb.len(), 1);
        assert_eq!(in_pb[0].id, id1);

        db.clear_unpinned().unwrap();
        assert!(db.get_item(id1).unwrap().is_some());
        assert!(db.get_item(id2).unwrap().is_none());
    }
}
