//! Two processes of the same executable, one update transaction. The helper
//! owns the stage, lock and rollback until it can observe the new application.
mod archive;
#[cfg(feature = "transfer")]
pub mod install;
pub mod manifest;
pub use archive::Archive;
#[cfg(feature = "transfer")]
pub mod transfer;
use crate::{
    bundle,
    filesystem::{self, Identity, Stage},
    updater::manifest::UpdateManifest,
};
use objc2_app_kit::NSRunningApplication;
use objc2_foundation::NSString;
use std::{
    ffi::{CStr, OsStr},
    fs::{self, File},
    io::{self, BufRead, BufReader, Read, Write},
    os::{fd::AsRawFd, unix::ffi::OsStrExt},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    time::{Duration, Instant},
};
const FLAG: &str = "--mistkit-update";
const LIMIT: usize = 256 * 1024;

pub fn is_helper(pid: i32) -> bool {
    Command::new("/bin/ps")
        .args(["-p", &pid.to_string(), "-o", "args="])
        .output()
        .is_ok_and(|p| {
            p.status.success()
                && String::from_utf8_lossy(&p.stdout)
                    .split_whitespace()
                    .next_back()
                    .is_some_and(|arg| matches!(arg, FLAG | crate::recognition::FLAG))
        })
}

pub struct Prepared {
    child: Option<Child>,
    input: Option<ChildStdin>,
}
impl Drop for Prepared {
    fn drop(&mut self) {
        self.input.take();
        if let Some(mut child) = self.child.take() {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
    }
}
impl Prepared {
    /// Call only after the user has confirmed the update and save prompts.
    pub fn commit(mut self, args: &[PathBuf]) -> Result<(), String> {
        let mut data = Vec::new();
        for arg in args {
            data.extend_from_slice(arg.as_os_str().as_bytes());
            data.push(0);
        }
        let input = self.input.as_mut().unwrap();
        send(input, &data)
            .and_then(|()| input.write_all(b"G"))
            .map_err(|e| e.to_string())
    }
}
fn send(w: &mut impl Write, b: &[u8]) -> io::Result<()> {
    if b.len() > LIMIT {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    w.write_all(&(b.len() as u32).to_be_bytes())?;
    w.write_all(b)
}
fn receive(r: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut size = [0; 4];
    r.read_exact(&mut size)?;
    let len = u32::from_be_bytes(size) as usize;
    if len > LIMIT {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut buf = vec![0; len];
    r.read_exact(&mut buf)?;
    Ok(buf)
}
pub fn prepare(app: &Path, archive: &Archive, json: &str) -> Result<Prepared, String> {
    let exe = std::env::current_exe()
        .and_then(fs::canonicalize)
        .map_err(|e| e.to_string())?;
    if app.canonicalize().ok().as_deref() != exe.ancestors().nth(3)
        || app.extension() != Some(OsStr::new("app"))
    {
        return Err("Application location changed".into());
    }
    UpdateManifest::from_json_bytes(json.as_bytes())?
        .record()
        .check_digest(archive.size(), archive.sha256())?;
    let mut child = Command::new(exe)
        .arg(FLAG)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut response = BufReader::new(child.stdout.take().unwrap());
    let mut pipe = child.stdin.take().unwrap();
    let result = send(&mut pipe, json.as_bytes()).and_then(|()| archive.send(&mut pipe));
    let plan = Prepared {
        child: Some(child),
        input: Some(pipe),
    };
    result.map_err(|e| format!("Failed to send update archive: {e}"))?;
    let mut line = String::new();
    if response.read_line(&mut line).is_ok() && line.trim() == "READY" {
        return Ok(plan);
    }
    Err(format!("Update preparation failed: {}", line.trim()))
}

pub fn run_if_requested(product: &str, key: &str) {
    if std::env::args_os().nth(1).as_deref() != Some(OsStr::new(FLAG)) {
        return;
    }
    let code = match objc2::rc::autoreleasepool(|_| worker(product, key)) {
        Ok(()) => 0,
        Err(e) => {
            let _ = writeln!(io::stdout().lock(), "{e}");
            eprintln!("{e}");
            1
        }
    };
    std::process::exit(code)
}
fn process_executable(pid: i32) -> Option<PathBuf> {
    let mut buf = [0; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    if pid <= 1
        || unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) } <= 0
    {
        return None;
    }
    let path = CStr::from_bytes_until_nul(&buf).ok()?;
    Path::new(OsStr::from_bytes(path.to_bytes()))
        .canonicalize()
        .ok()
}
fn worker(product: &str, key: &str) -> Result<(), String> {
    let ioerr = |e: io::Error| e.to_string();
    let exe = std::env::current_exe()
        .and_then(fs::canonicalize)
        .map_err(ioerr)?;
    let pid = unsafe { libc::getppid() };
    if process_executable(pid).as_ref() != Some(&exe) {
        return Err("Invalid update parent".into());
    }
    let app = exe.ancestors().nth(3).ok_or("Missing app")?;
    if app.extension() != Some(OsStr::new("app"))
        || app.join("Contents/MacOS").join(product) != exe
        || app
            .components()
            .any(|p| p.as_os_str() == "AppTranslocation")
    {
        return Err("Invalid installation path".into());
    }
    let mut input = io::stdin().lock();
    let manifest = UpdateManifest::from_json_bytes(&receive(&mut input).map_err(ioerr)?)?;
    manifest.verify_product(product, key)?;
    let record = manifest.record();
    let lock = File::open(app).map_err(ioerr)?;
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Err("Update already in progress".into());
    }
    let stamp = Identity::read(app).map_err(ioerr)?;
    let old = bundle::inspect(app).ok_or("Missing application identity")?;
    if !crate::updater::manifest::is_newer_version(
        &old.version,
        old.build.ok_or("Missing build")?,
        record.version,
        record.build,
    ) {
        return Err("Not an upgrade".into());
    }
    let archive = Archive::read_exact(&mut input, record.size).map_err(ioerr)?;
    record.check_digest(archive.size(), archive.sha256())?;
    let mut stage = Stage::new(app.parent().ok_or("Missing parent directory")?).map_err(ioerr)?;
    let incoming = bundle::unpack_zip(&stage, archive.path())?;
    record.check_bundle(&incoming, &old.id)?;
    drop(archive);
    // Confirm atomic swap support on this volume before asking the parent to quit.
    let a = stage.path().join("probe-a");
    let b = stage.path().join("probe-b");
    fs::create_dir(&a)
        .and_then(|_| fs::create_dir(&b))
        .and_then(|_| filesystem::exchange(&a, &b))
        .map_err(ioerr)?;
    let ready = Identity::read(&incoming).map_err(ioerr)?;
    {
        let mut out = io::stdout().lock();
        writeln!(out, "READY")
            .and_then(|_| out.flush())
            .map_err(ioerr)?;
    }
    let args = receive(&mut input).map_err(ioerr)?;
    let mut go = [0];
    input.read_exact(&mut go).map_err(ioerr)?;
    if go != *b"G" || !bundle::wait_for_exit(|| unsafe { libc::getppid() == pid }) {
        return Err("Update cancelled: application did not exit".into());
    }
    if !ready.matches(&incoming) || bundle::destination(app, &old.id)? != Some(stamp) {
        return Err("Installation changed".into());
    }
    record.check_bundle(&incoming, &old.id)?;
    let result = filesystem::install(&mut stage, &incoming, app, Some(stamp), || {
        let mut cmd = Command::new("/usr/bin/open");
        cmd.arg("-n").arg(app);
        if !args.is_empty() {
            cmd.arg("--args").args(
                args.split(|b| *b == 0)
                    .filter(|s| !s.is_empty())
                    .map(OsStr::from_bytes),
            );
        }
        if !cmd.status().is_ok_and(|s| s.success()) {
            return Err("Could not launch".into());
        }
        await_launch(app, &old.id)
    });
    if result.is_err() && stamp.same_object(app) {
        let _ = Command::new("/usr/bin/open").arg(app).status();
    }
    result
}

pub fn await_launch(app: &Path, id: &str) -> Result<(), String> {
    let start = Instant::now();
    let id = NSString::from_str(id);
    let mut since = None;
    while start.elapsed() < Duration::from_secs(12) {
        let ok = objc2::rc::autoreleasepool(|_| {
            NSRunningApplication::runningApplicationsWithBundleIdentifier(&id)
                .iter()
                .find_map(|p| {
                    let pid = p.processIdentifier();
                    (pid != std::process::id() as i32
                        && p.isFinishedLaunching()
                        && !p.isTerminated()
                        && process_executable(pid).is_some_and(|p| p.starts_with(app)))
                    .then_some(pid)
                })
        });
        if stable_launch(&mut since, ok, start.elapsed())? {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(120))
    }
    Err("Updated app did not finish launching".into())
}
fn stable_launch(
    since: &mut Option<(i32, Duration)>,
    live: Option<i32>,
    now: Duration,
) -> Result<bool, String> {
    match (*since, live) {
        (None, None) => Ok(false),
        (None, Some(pid)) => {
            *since = Some((pid, now));
            Ok(false)
        }
        (Some((pid, first)), Some(current)) if current == pid => {
            Ok(now.saturating_sub(first) >= Duration::from_secs(1))
        }
        _ => Err("Updated app exited during startup".into()),
    }
}
/// Bind a product's immutable update policy at the calling crate's compile time.
/// The Cargo package name is also its public release slug and signing namespace.
#[macro_export]
macro_rules! product_channel {
    ($id:literal, $issues:literal) => {
        pub const EXPECTED_BUNDLE_ID: &str = $id;
        pub const UPDATE_PUBLIC_KEY_HEX: &str = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/assets/update-public-key.hex"
        ));
        pub const HOMEBREW_UPGRADE_CMD: &str = concat!(
            "brew upgrade --cask mistripple/tap/",
            env!("CARGO_PKG_NAME")
        );
        pub const RELEASES_PAGE_URL: &str = concat!(
            "https://github.com/MistRipple/",
            env!("CARGO_PKG_NAME"),
            "-releases/releases/latest"
        );
        pub const ISSUES_PAGE_URL: &str = concat!(
            "https://github.com/MistRipple/",
            env!("CARGO_PKG_NAME"),
            "-releases/issues",
            $issues
        );
        pub const LATEST_MANIFEST_URL: &str = concat!(
            "https://github.com/MistRipple/",
            env!("CARGO_PKG_NAME"),
            "-releases/releases/latest/download/latest.json"
        );
        pub const ALLOWED_DOWNLOAD_PREFIX: &str = concat!(
            "https://github.com/MistRipple/",
            env!("CARGO_PKG_NAME"),
            "-releases/releases/download/"
        );
        pub const CHANNEL: $crate::updater::manifest::Channel =
            $crate::updater::manifest::Channel {
                prefix: concat!(env!("CARGO_PKG_NAME"), "-update-v1"),
                origin: ALLOWED_DOWNLOAD_PREFIX,
            };
        pub use $crate::bundle::origin::InstallOrigin;
        pub use $crate::updater::manifest::{
            MAX_UPDATE_ARCHIVE_BYTES, UpdateCheckOutcome, UpdateManifest, current_release_arch,
        };
        pub fn detect_install_origin(bundle_path: &std::path::Path) -> InstallOrigin {
            $crate::bundle::origin::detect(bundle_path, env!("CARGO_PKG_NAME"))
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn launch_requires_the_same_live_process() {
        let mut state = None;
        assert!(!stable_launch(&mut state, None, Duration::ZERO).unwrap());
        assert!(!stable_launch(&mut state, Some(7), Duration::ZERO).unwrap());
        assert!(stable_launch(&mut state, None, Duration::from_millis(100)).is_err());
        assert!(stable_launch(&mut state, Some(8), Duration::from_secs(2)).is_err());
        assert!(stable_launch(&mut state, Some(7), Duration::from_secs(1)).unwrap());
    }
    #[test]
    fn update_handshake_bounds_and_truncated_messages() {
        let mut b = vec![];
        assert!(send(&mut b, &vec![0; LIMIT + 1]).is_err());
        send(&mut b, b"hello").unwrap();
        assert_eq!(receive(&mut b.as_slice()).unwrap(), b"hello");
        assert!(receive(&mut &b[..5]).is_err());
    }
}
