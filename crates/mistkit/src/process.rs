//! Bounded, cancellable subprocess execution with process-group cleanup.
//!
//! Spawns commands in their own process group (`process_group(0)`), drains stdout/stderr
//! non-blockingly under a hard output byte cap, and reaps the entire process group on
//! cancellation, timeout, or application shutdown.

use std::{
    io::Read,
    os::{fd::AsRawFd, unix::process::CommandExt},
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
    time::{Duration, Instant},
};

static SHUTDOWN: AtomicBool = AtomicBool::new(false);
static COMMANDS: AtomicUsize = AtomicUsize::new(0);

struct CommandGuard;
impl Drop for CommandGuard {
    fn drop(&mut self) {
        COMMANDS.fetch_sub(1, SeqCst);
    }
}

/// Signal all running commands to abort on application termination and report
/// whether all child processes have already exited.
pub fn stop_all() -> bool {
    SHUTDOWN.store(true, SeqCst);
    COMMANDS.load(SeqCst) == 0
}

/// Returns the number of currently active subprocesses managed by this module.
pub fn active_count() -> usize {
    COMMANDS.load(SeqCst)
}

fn nonblocking(fd: libc::c_int) -> Result<(), String> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(())
}

fn drain(pipe: &mut impl Read, bytes: &mut Vec<u8>, limit: usize) -> Result<bool, String> {
    let mut buf = [0u8; 16384];
    for _ in 0..8 {
        match pipe.read(&mut buf) {
            Ok(0) => return Ok(true),
            Ok(n) if bytes.len() + n <= limit => bytes.extend_from_slice(&buf[..n]),
            Ok(_) => return Err("output limit exceeded".into()),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                ) =>
            {
                break;
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(false)
}

fn drain_streaming(
    pipe: &mut impl Read,
    bytes: &mut Vec<u8>,
    line_buf: &mut Vec<u8>,
    limit: usize,
    on_line: &mut impl FnMut(&str),
) -> Result<bool, String> {
    let mut buf = [0u8; 16384];
    for _ in 0..8 {
        match pipe.read(&mut buf) {
            Ok(0) => {
                if !line_buf.is_empty() {
                    let text = String::from_utf8_lossy(line_buf);
                    let trimmed = text.trim();
                    if !trimmed.is_empty() {
                        on_line(trimmed);
                    }
                    line_buf.clear();
                }
                return Ok(true);
            }
            Ok(n) if bytes.len() + n <= limit => {
                let chunk = &buf[..n];
                bytes.extend_from_slice(chunk);
                for &b in chunk {
                    if b == b'\n' || b == b'\r' {
                        if !line_buf.is_empty() {
                            let text = String::from_utf8_lossy(line_buf);
                            let trimmed = text.trim();
                            if !trimmed.is_empty() {
                                on_line(trimmed);
                            }
                            line_buf.clear();
                        }
                    } else if line_buf.len() < 1024 {
                        line_buf.push(b);
                    }
                }
            }
            Ok(_) => return Err("output limit exceeded".into()),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                ) =>
            {
                break;
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(false)
}

/// Execute an absolute-path binary with bounded output (4 MiB) and process-group reaping.
pub fn run_bounded(
    bin: &str,
    args: &[&str],
    timeout: Duration,
    cancel: impl Fn() -> bool,
) -> Result<Output, String> {
    COMMANDS.fetch_add(1, SeqCst);
    let _guard = CommandGuard;
    if !bin.starts_with('/') {
        return Err("binary path must be absolute".into());
    }
    let cancelled = || SHUTDOWN.load(SeqCst) || cancel();
    if cancelled() {
        return Err("cancelled".into());
    }
    let start = Instant::now();
    let mut child = Command::new(bin)
        .args(args)
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let result = (|| {
        const LIMIT: usize = 4 * 1024 * 1024;
        let mut out = child.stdout.take().ok_or("stdout")?;
        let mut err = child.stderr.take().ok_or("stderr")?;
        nonblocking(out.as_raw_fd())?;
        nonblocking(err.as_raw_fd())?;
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        loop {
            let before = stdout.len() + stderr.len();
            let closed =
                drain(&mut out, &mut stdout, LIMIT)? & drain(&mut err, &mut stderr, LIMIT)?;
            if closed && let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
                return Ok(Output {
                    status,
                    stdout,
                    stderr,
                });
            }
            if cancelled() {
                return Err("cancelled".into());
            }
            if start.elapsed() >= timeout {
                return Err("timeout".into());
            }
            if before == stdout.len() + stderr.len() {
                std::thread::sleep(Duration::from_millis(8));
            }
        }
    })();
    if result.is_err() {
        let group = child.id() as i32;
        if group > 1 {
            unsafe {
                libc::kill(-group, libc::SIGKILL);
            }
        }
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

/// Execute an absolute-path binary with explicit environment variables, bounded output (8 MiB),
/// process-group cancellation/timeout, and live line callbacks from stdout/stderr.
pub fn run_streaming_env(
    bin: &str,
    args: &[&str],
    envs: &[(&str, &str)],
    timeout: Duration,
    cancel: impl Fn() -> bool,
    mut on_line: impl FnMut(&str),
) -> Result<Output, String> {
    COMMANDS.fetch_add(1, SeqCst);
    let _guard = CommandGuard;
    if !bin.starts_with('/') {
        return Err("binary path must be absolute".into());
    }
    let cancelled = || SHUTDOWN.load(SeqCst) || cancel();
    if cancelled() {
        return Err("cancelled".into());
    }
    let start = Instant::now();
    let mut cmd = Command::new(bin);
    cmd.args(args)
        .envs(envs.iter().copied())
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let result = (|| {
        const LIMIT: usize = 8 * 1024 * 1024;
        let mut out = child.stdout.take().ok_or("stdout")?;
        let mut err = child.stderr.take().ok_or("stderr")?;
        nonblocking(out.as_raw_fd())?;
        nonblocking(err.as_raw_fd())?;
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let mut out_line = Vec::new();
        let mut err_line = Vec::new();
        loop {
            let before = stdout.len() + stderr.len();
            let out_done =
                drain_streaming(&mut out, &mut stdout, &mut out_line, LIMIT, &mut on_line)?;
            let err_done =
                drain_streaming(&mut err, &mut stderr, &mut err_line, LIMIT, &mut on_line)?;
            if out_done
                && err_done
                && let Some(status) = child.try_wait().map_err(|e| e.to_string())?
            {
                return Ok(Output {
                    status,
                    stdout,
                    stderr,
                });
            }
            if cancelled() {
                return Err("cancelled".into());
            }
            if start.elapsed() >= timeout {
                return Err("timeout".into());
            }
            if before == stdout.len() + stderr.len() {
                std::thread::sleep(Duration::from_millis(12));
            }
        }
    })();
    if result.is_err() {
        let group = child.id() as i32;
        if group > 1 {
            unsafe {
                libc::kill(-group, libc::SIGKILL);
            }
        }
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_relative_paths_and_streams_lines() {
        assert!(run_bounded("echo", &["hi"], Duration::from_secs(2), || false).is_err());
        let mut lines = Vec::new();
        let out = run_streaming_env(
            "/bin/echo",
            &["hello\nworld"],
            &[],
            Duration::from_secs(5),
            || false,
            |l| lines.push(l.to_string()),
        )
        .unwrap();
        assert!(out.status.success());
        assert_eq!(lines, vec!["hello", "world"]);
    }

    #[test]
    fn enforces_timeout_and_reaps_process() {
        let err = run_bounded("/bin/sleep", &["5"], Duration::from_millis(60), || false);
        assert_eq!(err.unwrap_err(), "timeout");
    }
}
