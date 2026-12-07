use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::io::RawFd;
use std::path::{Path, PathBuf};
use std::thread::{self, JoinHandle};

/// Trailing debounce window after a directory event so multi-file DMG drags or Homebrew/App Store
/// installs finish writing `Info.plist` and icons before Pano re-scans.
const DEBOUNCE_MS: i64 = 500;

/// Zero-idle-CPU macOS kernel `kqueue` (`EVFILT_VNODE`) directory watcher for `/Applications` and
/// related app folders. Uses `O_EVTONLY` descriptors + a self-pipe for instant clean shutdown,
/// requiring zero polling timers, zero extra crates, and zero extra Apple frameworks.
pub struct AppDirWatcher {
    stop_write_fd: RawFd,
    thread: Option<JoinHandle<()>>,
}

impl AppDirWatcher {
    /// Starts watching `dirs` on a dedicated low-overhead kernel-blocked thread.
    /// `on_change` is invoked on the watcher thread after a 500ms quiet debounce window.
    pub fn start(
        dirs: Vec<PathBuf>,
        on_change: impl Fn() + Send + 'static,
    ) -> Option<Self> {
        let mut pipe_fds = [0 as RawFd; 2];
        if unsafe { libc::pipe(pipe_fds.as_mut_ptr()) } != 0 {
            return None;
        }
        let stop_read_fd = pipe_fds[0];
        let stop_write_fd = pipe_fds[1];

        let handle = thread::Builder::new()
            .name("pano-app-watcher".to_string())
            .spawn(move || {
                watch_loop(dirs, stop_read_fd, on_change);
                unsafe {
                    libc::close(stop_read_fd);
                }
            })
            .ok()?;

        Some(Self {
            stop_write_fd,
            thread: Some(handle),
        })
    }

    /// Signals the watcher thread to wake from `kevent()` immediately and joins cleanly.
    pub fn stop(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        if self.stop_write_fd >= 0 {
            let byte: u8 = 1;
            unsafe {
                let _ = libc::write(
                    self.stop_write_fd,
                    (&byte as *const u8).cast::<libc::c_void>(),
                    1,
                );
                libc::close(self.stop_write_fd);
            }
            self.stop_write_fd = -1;
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for AppDirWatcher {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

fn open_evtonly(path: &Path) -> Option<RawFd> {
    let c_path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let fd = unsafe { libc::open(c_path.as_ptr(), libc::O_EVTONLY) };
    if fd < 0 { None } else { Some(fd) }
}

fn register_dir_watches(kq: RawFd, dirs: &[PathBuf]) -> Vec<(RawFd, PathBuf)> {
    let mut watched = Vec::with_capacity(dirs.len());
    for dir in dirs {
        if let Some(fd) = open_evtonly(dir) {
            let ev = libc::kevent {
                ident: fd as usize,
                filter: libc::EVFILT_VNODE,
                flags: libc::EV_ADD | libc::EV_CLEAR,
                fflags: libc::NOTE_WRITE
                    | libc::NOTE_RENAME
                    | libc::NOTE_DELETE
                    | libc::NOTE_EXTEND,
                data: 0,
                udata: std::ptr::null_mut(),
            };
            let rc = unsafe {
                libc::kevent(kq, &ev, 1, std::ptr::null_mut(), 0, std::ptr::null())
            };
            if rc == 0 {
                watched.push((fd, dir.clone()));
            } else {
                unsafe {
                    libc::close(fd);
                }
            }
        }
    }
    watched
}

fn close_dir_watches(watched: &mut Vec<(RawFd, PathBuf)>) {
    for (fd, _) in watched.drain(..) {
        unsafe {
            libc::close(fd);
        }
    }
}

fn watch_loop(dirs: Vec<PathBuf>, stop_read_fd: RawFd, on_change: impl Fn()) {
    let kq = unsafe { libc::kqueue() };
    if kq < 0 {
        return;
    }

    let stop_ev = libc::kevent {
        ident: stop_read_fd as usize,
        filter: libc::EVFILT_READ,
        flags: libc::EV_ADD | libc::EV_CLEAR,
        fflags: 0,
        data: 0,
        udata: std::ptr::null_mut(),
    };
    if unsafe { libc::kevent(kq, &stop_ev, 1, std::ptr::null_mut(), 0, std::ptr::null()) } != 0 {
        unsafe {
            libc::close(kq);
        }
        return;
    }

    let mut watched = register_dir_watches(kq, &dirs);
    let mut events = [libc::kevent {
        ident: 0,
        filter: 0,
        flags: 0,
        fflags: 0,
        data: 0,
        udata: std::ptr::null_mut(),
    }; 16];
    let mut pending_notify = false;
    let mut need_reopen = false;

    loop {
        let debounce_ts = libc::timespec {
            tv_sec: DEBOUNCE_MS / 1000,
            tv_nsec: (DEBOUNCE_MS % 1000) * 1_000_000,
        };
        let timeout_ptr = if pending_notify {
            &debounce_ts as *const libc::timespec
        } else {
            std::ptr::null()
        };

        let n = unsafe {
            libc::kevent(
                kq,
                std::ptr::null(),
                0,
                events.as_mut_ptr(),
                events.len() as i32,
                timeout_ptr,
            )
        };

        if n < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            break;
        }

        if n == 0 {
            // Debounce window elapsed with no further bursts: fire callback once.
            if pending_notify {
                pending_notify = false;
                if need_reopen {
                    need_reopen = false;
                    close_dir_watches(&mut watched);
                    watched = register_dir_watches(kq, &dirs);
                }
                on_change();
            }
            continue;
        }

        let mut should_stop = false;
        for ev in &events[..n as usize] {
            if ev.ident == stop_read_fd as usize && ev.filter == libc::EVFILT_READ {
                should_stop = true;
                break;
            }
            if ev.filter == libc::EVFILT_VNODE {
                pending_notify = true;
                if (ev.fflags & (libc::NOTE_DELETE | libc::NOTE_RENAME)) != 0 {
                    need_reopen = true;
                }
            }
        }
        if should_stop {
            break;
        }
    }

    close_dir_watches(&mut watched);
    unsafe {
        libc::close(kq);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    #[test]
    fn kqueue_watcher_detects_new_app_and_stops_cleanly() {
        let dir = std::env::temp_dir().join(format!(
            "pano-kqueue-watch-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let hits = Arc::new(AtomicUsize::new(0));
        let hits_cb = Arc::clone(&hits);
        let watcher = AppDirWatcher::start(vec![dir.clone()], move || {
            hits_cb.fetch_add(1, Ordering::SeqCst);
        })
        .expect("start kqueue watcher");

        // Give the watcher thread a brief moment to register its kqueue fd.
        thread::sleep(Duration::from_millis(50));
        std::fs::create_dir_all(dir.join("DemoApp.app/Contents")).unwrap();

        // Wait up to 2s for the 500ms debounced callback.
        let mut fired = false;
        for _ in 0..40 {
            if hits.load(Ordering::SeqCst) > 0 {
                fired = true;
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }

        watcher.stop();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(fired, "kqueue watcher must trigger callback when a new app is added");
    }
}
