//! Use macOS SQLite directly so writes use the verified handle, never CREATE,
//! and cancellation interrupts statements without losing their commit result.
use super::*;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::os::unix::ffi::OsStrExt;
use std::ptr;
use std::time::Instant;

const READONLY: c_int = 1;
const READWRITE: c_int = 2;
const NOFOLLOW: c_int = 0x0100_0000;
const HAS_MOVED: c_int = 20;
const ROW: c_int = 100;
const DONE: c_int = 101;

#[link(name = "sqlite3")]
unsafe extern "C" {
    fn sqlite3_open_v2(
        name: *const c_char,
        db: *mut *mut c_void,
        flags: c_int,
        vfs: *const c_char,
    ) -> c_int;
    fn sqlite3_close(db: *mut c_void) -> c_int;
    fn sqlite3_prepare_v2(
        db: *mut c_void,
        sql: *const c_char,
        n: c_int,
        stmt: *mut *mut c_void,
        tail: *mut *const c_char,
    ) -> c_int;
    fn sqlite3_step(stmt: *mut c_void) -> c_int;
    fn sqlite3_column_int64(stmt: *mut c_void, col: c_int) -> i64;
    fn sqlite3_column_text(stmt: *mut c_void, col: c_int) -> *const c_char;
    fn sqlite3_finalize(stmt: *mut c_void) -> c_int;
    fn sqlite3_file_control(
        db: *mut c_void,
        name: *const c_char,
        op: c_int,
        arg: *mut c_void,
    ) -> c_int;
    fn sqlite3_progress_handler(
        db: *mut c_void,
        n: c_int,
        cb: extern "C" fn(*mut c_void) -> c_int,
        data: *mut c_void,
    );
}

struct Budget<'a> {
    prog: &'a Progress,
    deadline: Instant,
}
extern "C" fn interrupted(data: *mut c_void) -> c_int {
    // Owned by the connection, pinned in a Box until after sqlite3_close.
    let b = unsafe { &*data.cast::<Budget<'_>>() };
    (b.prog.stop() || Instant::now() >= b.deadline).into()
}

struct Connection<'a> {
    raw: *mut c_void,
    budget: Box<Budget<'a>>,
}
impl Drop for Connection<'_> {
    fn drop(&mut self) {
        unsafe {
            sqlite3_close(self.raw);
        }
    }
}

impl<'a> Connection<'a> {
    fn open(path: &Path, mode: c_int, prog: &'a Progress) -> Option<Self> {
        if prog.stop() {
            return None;
        }
        let name = CString::new(path.as_os_str().as_bytes()).ok()?;
        let mut raw = ptr::null_mut();
        let rc = unsafe { sqlite3_open_v2(name.as_ptr(), &mut raw, mode | NOFOLLOW, ptr::null()) };
        if raw.is_null() {
            return None;
        }
        let con = Self {
            raw,
            budget: Box::new(Budget {
                prog,
                deadline: Instant::now()
                    + Duration::from_secs(if mode == READONLY { 10 } else { 25 }),
            }),
        };
        if rc != 0 {
            return None;
        }
        unsafe {
            sqlite3_progress_handler(
                raw,
                1000,
                interrupted,
                ptr::from_ref(con.budget.as_ref()).cast_mut().cast(),
            );
        }
        Some(con)
    }

    fn current(&self) -> bool {
        let mut moved: c_int = 1;
        unsafe {
            sqlite3_file_control(
                self.raw,
                c"main".as_ptr(),
                HAS_MOVED,
                ptr::from_mut(&mut moved).cast(),
            ) == 0
                && moved == 0
        }
    }

    // Static single statements only. An integer query must return exactly one row.
    fn run(&self, sql: &CStr, query: bool) -> Option<u64> {
        if self.budget.prog.stop() || Instant::now() >= self.budget.deadline {
            return None;
        }
        let mut stmt = ptr::null_mut();
        unsafe {
            if sqlite3_prepare_v2(self.raw, sql.as_ptr(), -1, &mut stmt, ptr::null_mut()) != 0
                || stmt.is_null()
            {
                return None;
            }
            let result = if query && sqlite3_step(stmt) == ROW {
                let val = if sql == c"PRAGMA integrity_check" {
                    let text = sqlite3_column_text(stmt, 0);
                    (!text.is_null() && CStr::from_ptr(text) == c"ok").then_some(1)
                } else {
                    u64::try_from(sqlite3_column_int64(stmt, 0)).ok()
                };
                val.filter(|_| sqlite3_step(stmt) == DONE)
            } else if !query && sqlite3_step(stmt) == DONE {
                Some(0)
            } else {
                None
            };
            let status = sqlite3_finalize(stmt);
            result.filter(|_| status == 0)
        }
    }
}

// Decline active journals, links and WAL databases. Even a read-only connection
// to a WAL database can create/modify shared-memory files on an otherwise idle scan.
fn stable(path: &Path, stamp: &Stamp) -> bool {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    let header = || -> Option<[u8; 20]> {
        let mut file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .ok()?;
        let mut buf = [0u8; 20];
        if Stamp::new(&file.metadata().ok()?) != *stamp {
            return None;
        }
        file.read_exact(&mut buf).ok()?;
        Some(buf)
    };
    file_stamp(path).as_ref() == Some(stamp)
        && ["-wal", "-shm", "-journal"].iter().all(|suffix| {
            let mut name = path.as_os_str().to_owned();
            name.push(suffix);
            fs::symlink_metadata(name).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        })
        && header().is_some_and(|h| &h[..16] == b"SQLite format 3\0" && h[18..] == [1, 1])
}

pub(super) fn inspect(path: &Path, history: bool, prog: &Progress) -> Option<(Stamp, u64)> {
    let stamp = file_stamp(path)?;
    if !stable(path, &stamp) {
        return None;
    }
    let db = Connection::open(path, READONLY, prog)?;
    let value = if history {
        db.run(c"SELECT COUNT(*) FROM LSQuarantineEvent", true)?
    } else {
        db.run(c"PRAGMA freelist_count", true)?
            .saturating_mul(db.run(c"PRAGMA page_size", true)?)
    };
    (db.current() && stable(path, &stamp)).then_some((stamp, value))
}

pub(super) struct Commit {
    pub freed: u64,
    pub compacted: bool,
}
pub(super) fn maintain(
    path: &Path,
    stamp: &Stamp,
    owner: Option<&str>,
    prog: &Progress,
    after_delete: impl FnOnce(),
) -> Option<Commit> {
    if !stable(path, stamp) || owner.is_some_and(platform::running) {
        return None;
    }
    {
        let check = Connection::open(path, READONLY, prog)?;
        check.run(c"PRAGMA integrity_check", true)?;
        if !check.current() || !stable(path, stamp) {
            return None;
        }
    }
    let db = Connection::open(path, READWRITE, prog)?;
    if !db.current() || !stable(path, stamp) || owner.is_some_and(platform::running) {
        return None;
    }
    let history = owner.is_none();
    if history {
        db.run(c"BEGIN IMMEDIATE", false)?;
        if !db.current() || !stable(path, stamp) {
            return None;
        }
        db.run(c"DELETE FROM LSQuarantineEvent", false)?;
        db.run(c"COMMIT", false)?;
        after_delete();
    }
    // VACUUM cannot be inside a transaction. A committed DELETE always counts,
    // even when the optional compaction fails or cancellation arrives here.
    let compacted =
        db.current() && !owner.is_some_and(platform::running) && db.run(c"VACUUM", false).is_some();
    if !history && !compacted {
        return None;
    }
    let freed = file_stamp(path)
        .filter(|m| m.dev == stamp.dev && m.ino == stamp.ino)
        .map_or(0, |m| stamp.len.saturating_sub(m.len));
    Some(Commit { freed, compacted })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mistkit::filesystem::Stage;

    #[test]
    fn existing_database_only_and_committed_history_survives_cancellation() {
        for case in [
            "missing",
            "replaced",
            "symlink",
            "hardlink",
            "cancel",
            "commit",
            "vacuum",
            "journal",
            "cancel_before",
        ] {
            let stage = Stage::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
            let db = stage.path().join("test ? #.db");
            let backup = stage.path().join("backup");
            let prog = Progress::default();
            let fixture = platform::run_cmd_bounded("/usr/bin/sqlite3", &["-init","/dev/null",db.to_str().unwrap(),"CREATE TABLE LSQuarantineEvent(data); INSERT INTO LSQuarantineEvent VALUES(zeroblob(200000));"],Duration::from_secs(5),None).unwrap();
            assert!(fixture.status.success());
            let (stamp, count) = inspect(&db, true, &prog).unwrap();
            assert_eq!(count, 1);
            match case {
                "missing" => fs::remove_file(&db).unwrap(),
                "replaced" => {
                    fs::rename(&db, &backup).unwrap();
                    fs::copy(&backup, &db).unwrap();
                }
                "symlink" => {
                    fs::rename(&db, &backup).unwrap();
                    std::os::unix::fs::symlink(&backup, &db).unwrap();
                }
                "hardlink" => fs::hard_link(&db, &backup).unwrap(),
                "journal" => fs::write(stage.path().join("test ? #.db-journal"), b"busy").unwrap(),
                "cancel_before" => prog.cancel(),
                _ => (),
            }
            let result = maintain(
                &db,
                &stamp,
                (case == "vacuum").then_some("dev.fixture.db"),
                &prog,
                || {
                    if case == "cancel" {
                        prog.cancel();
                    }
                },
            );
            match case {
                "commit" | "cancel" | "vacuum" => {
                    assert_eq!(result.unwrap().compacted, case != "cancel");
                    assert_eq!(
                        inspect(&db, true, &Progress::default()).unwrap().1,
                        u64::from(case == "vacuum")
                    );
                }
                _ => {
                    assert!(result.is_none(), "{case}");
                    if case == "missing" {
                        assert!(!db.exists());
                    }
                    if case == "replaced" {
                        assert_eq!(inspect(&db, true, &prog).unwrap().1, 1);
                    }
                }
            }
        }
    }
}
