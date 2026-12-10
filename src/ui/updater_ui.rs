//! Native macOS Ed25519 in-app auto-updater & About dialog for Capo.
//! Uses `NSURLSession` + `NSAlert` + atomic same-volume APFS swap (zero Sparkle, zero third-party HTTP crates).

use std::cell::RefCell;
use std::ffi::{CStr, CString, OsStr};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::{MainThreadMarker, rc::Retained};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAlertSecondButtonReturn, NSAlertStyle,
    NSAlertThirdButtonReturn, NSApplication, NSWorkspace,
};
use objc2_foundation::{
    NSBundle, NSError, NSHTTPURLResponse, NSNumber, NSProcessInfo, NSRunLoop, NSRunLoopCommonModes,
    NSString, NSTimer, NSURL, NSURLRequest, NSURLRequestCachePolicy, NSURLResponse, NSURLSession,
    NSURLSessionConfiguration, NSURLVolumeSupportsSwapRenamingKey, NSUserDefaults,
};

use crate::core::settings::{Lang, current_lang};
use crate::core::updater::{
    HOMEBREW_UPGRADE_CMD, ISSUES_PAGE_URL, InstallOrigin, LATEST_MANIFEST_URL, MAX_MANIFEST_BYTES,
    RELEASES_PAGE_URL, UPDATE_PUBLIC_KEY_HEX, UpdateCheckOutcome, UpdateManifest,
    current_release_arch, detect_install_origin, evaluate_manifest_json, is_newer_version,
    parse_macos_version, verify_archive_bytes, verify_release_manifest,
};
use crate::platform::pasteboard::copy_string_to_pasteboard;
use crate::platform::update_archive::{UpdateStage, bundle_metadata};

// Previous releases wrote this key before fetching the manifest, including failed checks.
const PREF_LAST_ATTEMPT_TS: &str = "capoLastUpdateCheckTimestamp";
const PREF_LAST_SUCCESS_TS: &str = "capoLastSuccessfulUpdateCheckTimestamp";
const AUTO_CHECK_INTERVAL_SECS: f64 = 24.0 * 3600.0;
const RETRY_INTERVAL_SECS: f64 = 15.0 * 60.0;

static UPDATE_IN_PROGRESS: AtomicBool = AtomicBool::new(false);

pub fn current_bundle_info() -> (String, u32, PathBuf) {
    let bundle = NSBundle::mainBundle();
    let bundle_path = PathBuf::from(bundle.bundlePath().to_string());
    let short_ver = read_bundle_string(&bundle, "CFBundleShortVersionString")
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
    let build_num = read_bundle_string(&bundle, "CFBundleVersion")
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(1);
    (short_ver, build_num, bundle_path)
}

fn read_bundle_string(bundle: &NSBundle, key: &str) -> Option<String> {
    let ns_key = NSString::from_str(key);
    let val = bundle.objectForInfoDictionaryKey(&ns_key)?;
    val.downcast::<NSString>().ok().map(|s| s.to_string())
}

fn open_external_url(url_str: &str) {
    let s = NSString::from_str(url_str);
    if let Some(url) = NSURL::URLWithString(&s) {
        NSWorkspace::sharedWorkspace().openURL(&url);
    }
}

pub fn show_about_dialog(mtm: MainThreadMarker) {
    let lang = current_lang();
    let (ver, build, bundle_path) = current_bundle_info();
    let arch = current_release_arch();
    let origin_label = match detect_install_origin(&bundle_path) {
        InstallOrigin::Homebrew => "Homebrew Cask",
        InstallOrigin::StandaloneWritable => lang.pick("独立安装包", "Standalone App"),
        InstallOrigin::ReadOnly => lang.pick("当前位置不可原地更新", "In-Place Update Unavailable"),
        InstallOrigin::Development => lang.pick("开发构建", "Development Build"),
    };

    let app = NSApplication::sharedApplication(mtm);
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);

    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Informational);
    alert.setMessageText(&NSString::from_str(&format!("Capo v{ver}")));
    let info = match lang {
        crate::core::settings::Lang::Zh => format!(
            "版本：v{ver} (Build {build})\n架构：{arch}  ·  安装来源：{origin_label}\n\n100% 纯 Rust 原生 macOS 截图、标注、贴图、滚动长截图与录屏工具。"
        ),
        crate::core::settings::Lang::En => format!(
            "Version: v{ver} (Build {build})\nArch: {arch}  ·  Source: {origin_label}\n\n100% pure Rust native macOS screenshot, annotation, pin, scrolling capture & screen recorder."
        ),
    };
    alert.setInformativeText(&NSString::from_str(&info));
    alert.addButtonWithTitle(&NSString::from_str(lang.pick("好", "OK")));
    alert.addButtonWithTitle(&NSString::from_str(
        lang.pick("复制版本信息", "Copy Version"),
    ));
    alert.addButtonWithTitle(&NSString::from_str(lang.pick("反馈问题…", "Report Issue…")));

    let resp = alert.runModal();
    if resp == NSAlertSecondButtonReturn {
        let summary = format!("Capo v{ver} (Build {build}, {arch}, {origin_label})");
        let _ = copy_string_to_pasteboard(&summary);
    } else if resp == NSAlertThirdButtonReturn {
        open_external_url(ISSUES_PAGE_URL);
    }
}

#[derive(Default)]
struct DailyChecks {
    enabled: bool,
    generation: u64,
    timer: Option<Retained<NSTimer>>,
}

impl DailyChecks {
    fn set_enabled(&mut self, enabled: bool) {
        if self.enabled != enabled {
            self.enabled = enabled;
            self.generation = self.generation.wrapping_add(1);
        }
    }

    fn active_generation(&self) -> Option<u64> {
        self.enabled.then_some(self.generation)
    }

    fn accepts_check(&self, interactive: bool, generation: Option<u64>) -> bool {
        interactive || (self.enabled && generation == Some(self.generation))
    }
}

thread_local! {
    static DAILY_CHECKS: RefCell<DailyChecks> = RefCell::default();
}

fn seconds_until_daily_check(last_success: f64, last_attempt: f64, now: f64) -> f64 {
    let remaining = |last: f64, interval: f64| {
        if last > 0.0 && last <= now {
            (interval - (now - last)).max(0.0)
        } else {
            0.0
        }
    };
    remaining(last_success, AUTO_CHECK_INTERVAL_SECS)
        .max(remaining(last_attempt, RETRY_INTERVAL_SECS))
}

fn remaining_daily_delay() -> f64 {
    let defaults = NSUserDefaults::standardUserDefaults();
    seconds_until_daily_check(
        defaults.doubleForKey(&NSString::from_str(PREF_LAST_SUCCESS_TS)),
        defaults.doubleForKey(&NSString::from_str(PREF_LAST_ATTEMPT_TS)),
        unix_now_secs(),
    )
}

pub fn maybe_schedule_daily_auto_check(enabled: bool) {
    DAILY_CHECKS.with_borrow_mut(|checks| checks.set_enabled(enabled));
    refresh_daily_timer();
}

fn refresh_daily_timer() {
    DAILY_CHECKS.with_borrow_mut(|checks| {
        if let Some(timer) = checks.timer.take() {
            timer.invalidate();
        }
        let Some(generation) = checks.active_generation() else {
            return;
        };
        if UPDATE_IN_PROGRESS.load(Ordering::SeqCst) {
            return;
        }
        let block = RcBlock::new(move |_timer: std::ptr::NonNull<NSTimer>| {
            if !DAILY_CHECKS.with_borrow(|checks| checks.accepts_check(false, Some(generation))) {
                return;
            }
            if remaining_daily_delay() <= 0.0 {
                start_update_check(false);
            } else {
                refresh_daily_timer();
            }
        });
        let delay = remaining_daily_delay().max(5.0);
        let timer = unsafe {
            let timer = NSTimer::timerWithTimeInterval_repeats_block(delay, false, &block);
            NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
            timer
        };
        checks.timer = Some(timer);
    });
}

fn finish_update() {
    UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
    refresh_daily_timer();
}

pub fn start_update_check(interactive: bool) {
    let generation = DAILY_CHECKS.with_borrow(DailyChecks::active_generation);
    if !interactive && generation.is_none() {
        return;
    }
    if UPDATE_IN_PROGRESS
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        if interactive && let Some(mtm) = MainThreadMarker::new() {
            let lang = current_lang();
            show_info_alert(
                lang.pick("正在检查或下载更新", "Update in Progress"),
                lang.pick("已有更新任务正在进行中，请稍候。", "Capo is already checking for or downloading an update. Please wait."),
                mtm,
            );
        }
        return;
    }

    refresh_daily_timer();
    NSUserDefaults::standardUserDefaults().setDouble_forKey(
        unix_now_secs(),
        &NSString::from_str(PREF_LAST_ATTEMPT_TS),
    );
    let (current_version, current_build, bundle_path) = current_bundle_info();
    fetch_url_bytes(
        LATEST_MANIFEST_URL,
        12.0,
        MAX_MANIFEST_BYTES,
        move |result| {
            DispatchQueue::main().exec_async(move || {
                let mtm = MainThreadMarker::new().expect("main dispatch queue");
                if !DAILY_CHECKS.with_borrow(|checks| checks.accepts_check(interactive, generation)) {
                    finish_update();
                    return;
                }
                let lang = current_lang();
                let bytes = match result {
                    Ok(bytes) => bytes,
                    Err(err) => {
                        if interactive {
                            let body = match lang {
                                Lang::Zh => format!("无法连接 GitHub Releases 获取版本信息：{err}"),
                                Lang::En => format!("Capo could not retrieve the release information from GitHub Releases.\n\n{err}"),
                            };
                            show_error_with_releases_button(lang.pick("检查更新失败", "Couldn’t Check for Updates"), &body, mtm);
                        }
                        finish_update();
                        return;
                    }
                };
                let outcome = match evaluate_manifest_json(
                    &bytes,
                    &current_version,
                    current_build,
                    UPDATE_PUBLIC_KEY_HEX,
                    current_release_arch(),
                ) {
                    Ok(outcome) => outcome,
                    Err(err) => {
                        if interactive {
                            show_error_with_releases_button(
                                lang.pick("更新校验失败", "Update Verification Failed"),
                                update_error_message(lang, &err, "Capo could not verify the release information. You can check the release page for this version."),
                                mtm,
                            );
                        }
                        finish_update();
                        return;
                    }
                };
                NSUserDefaults::standardUserDefaults().setDouble_forKey(
                    unix_now_secs(),
                    &NSString::from_str(PREF_LAST_SUCCESS_TS),
                );
                match outcome {
                    UpdateCheckOutcome::UpToDate { current_version } => {
                        if interactive {
                            let body = match lang {
                                Lang::Zh => format!("Capo v{current_version} 已是最新版本（已完成 Ed25519 签名校验）。"),
                                Lang::En => format!("Capo v{current_version} is up to date. The release information passed Ed25519 signature verification."),
                            };
                            show_info_alert(lang.pick("当前已是最新版本", "You’re Up to Date"), &body, mtm);
                        }
                        finish_update();
                    }
                    UpdateCheckOutcome::UpdateAvailable { current_version, manifest } => {
                        if let Err(err) = check_system_requirement(&manifest) {
                            if interactive {
                                show_info_alert(lang.pick("系统版本不兼容", "macOS Update Required"), &err, mtm);
                            }
                            finish_update();
                        } else {
                            prompt_for_update(&current_version, manifest, bundle_path, mtm);
                        }
                    }
                }
            });
        },
    );
}

fn build_update_alert(
    lang: Lang,
    current_version: &str,
    manifest: &UpdateManifest,
    origin: InstallOrigin,
    mtm: MainThreadMarker,
) -> Retained<NSAlert> {
    let version = &manifest.version;
    let size_mb = manifest.size as f64 / (1024.0 * 1024.0);
    let notes = if manifest.notes.trim().is_empty() {
        lang.pick("包含性能改进与问题修复。", "This release includes performance improvements and bug fixes.")
    } else {
        manifest.notes.trim()
    };
    let (title, summary) = match lang {
        Lang::Zh => (
            format!("发现新版本 Capo v{version}"),
            format!("当前版本：v{current_version} → 最新版本：v{version}（约 {size_mb:.1} MB）\n\n更新内容：\n{notes}"),
        ),
        Lang::En => (
            format!("Capo v{version} Is Available"),
            format!("Installed: v{current_version} → Available: v{version} (about {size_mb:.1} MB)\n\nRelease notes:\n{notes}"),
        ),
    };
    let release_page = lang.pick("前往发布页", "View Release Page");
    let copy_command = lang.pick("复制 Homebrew 升级命令", "Copy Homebrew Upgrade Command");
    let (instructions, first, second) = match origin {
        InstallOrigin::StandaloneWritable => (
            lang.pick(
                "将自动完成 Ed25519 签名与 SHA-256 校验并原子替换重启。\n注：ad-hoc 签名阶段更新后，如遇录屏权限失效请在系统设置中重新勾选 Capo。",
                "Capo will verify the Ed25519 signature and SHA-256 checksum, replace the app, and restart. If screen recording stops working after an ad-hoc signed update, re-enable Capo in System Settings.",
            ),
            lang.pick("立即更新并重启", "Update and Restart"),
            release_page,
        ),
        InstallOrigin::Homebrew => (
            lang.pick(
                "检测到通过 Homebrew 安装，推荐使用 Homebrew 升级以保持记录同步。",
                "Homebrew installed this copy of Capo. Update through Homebrew to keep its installation record in sync.",
            ),
            copy_command,
            lang.pick("直接应用内更新", "Update in Capo"),
        ),
        InstallOrigin::ReadOnly | InstallOrigin::Development => (
            lang.pick(
                "当前运行位置不可原地覆盖，请通过发布页或 Homebrew 更新。",
                "Capo cannot replace the app in its current location. Update from the release page or through Homebrew.",
            ),
            release_page,
            copy_command,
        ),
    };

    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Informational);
    alert.setMessageText(&NSString::from_str(&title));
    alert.setInformativeText(&NSString::from_str(&format!("{summary}\n\n{instructions}")));
    for button in [first, second, lang.pick("稍后", "Later")] {
        alert.addButtonWithTitle(&NSString::from_str(button));
    }
    alert
}

fn prompt_for_update(
    current_version: &str,
    manifest: UpdateManifest,
    bundle_path: PathBuf,
    mtm: MainThreadMarker,
) {
    let app = NSApplication::sharedApplication(mtm);
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);

    let lang = current_lang();
    let origin = detect_install_origin(&bundle_path);
    let alert = build_update_alert(lang, current_version, &manifest, origin, mtm);
    let resp = alert.runModal();
    match origin {
        InstallOrigin::StandaloneWritable => {
            if resp == NSAlertFirstButtonReturn {
                download_and_apply_update(manifest, bundle_path, mtm);
            } else {
                finish_update();
                if resp == NSAlertSecondButtonReturn {
                    open_external_url(RELEASES_PAGE_URL);
                }
            }
        }
        InstallOrigin::Homebrew => {
            if resp == NSAlertFirstButtonReturn {
                finish_update();
                copy_upgrade_command(lang, true, mtm);
            } else if resp == NSAlertSecondButtonReturn {
                download_and_apply_update(manifest, bundle_path, mtm);
            } else {
                finish_update();
            }
        }
        InstallOrigin::ReadOnly | InstallOrigin::Development => {
            finish_update();
            if resp == NSAlertFirstButtonReturn {
                open_external_url(RELEASES_PAGE_URL);
            } else if resp == NSAlertSecondButtonReturn {
                copy_upgrade_command(lang, false, mtm);
            }
        }
    }
}

fn copy_upgrade_command(lang: Lang, confirm_success: bool, mtm: MainThreadMarker) {
    let copied = copy_string_to_pasteboard(HOMEBREW_UPGRADE_CMD);
    if copied && !confirm_success {
        return;
    }
    let (title, instruction) = if copied {
        (
            lang.pick("已复制升级命令", "Upgrade Command Copied"),
            lang.pick("请在终端粘贴并执行：", "Paste this command into Terminal and run it:"),
        )
    } else {
        (
            lang.pick("未能复制升级命令", "Couldn’t Copy the Upgrade Command"),
            lang.pick("请在终端输入以下命令：", "Type this command in Terminal:"),
        )
    };
    show_info_alert(title, &format!("{instruction}\n\n{HOMEBREW_UPGRADE_CMD}"), mtm);
}

// The verifier and helper also serve the command-line tools. Keep their diagnostics available
// without putting untranslated internal messages in an English alert.
fn update_error_message<'a>(lang: Lang, detail: &'a str, english: &'a str) -> &'a str {
    match lang {
        Lang::Zh => detail,
        Lang::En => {
            eprintln!("Capo update: {detail}");
            english
        }
    }
}

fn download_and_apply_update(manifest: UpdateManifest, bundle_path: PathBuf, mtm: MainThreadMarker) {
    if let Err(err) = verify_install_location(&bundle_path) {
        let lang = current_lang();
        show_error_with_releases_button(
            lang.pick("无法在此位置更新", "Can’t Update in This Location"),
            update_error_message(lang, &err, "Capo cannot replace this installation atomically. Download the update from the release page."),
            mtm,
        );
        finish_update();
        return;
    }
    let url = manifest.url.clone();
    fetch_url_bytes(&url, 120.0, manifest.size as usize, move |result| {
        let prepared = result.and_then(|bytes| {
            prepare_update(&bytes, &manifest, &bundle_path).map_err(|err| {
                update_error_message(current_lang(), &err, "Capo could not verify or prepare the downloaded update. Check the release page to update manually.").to_owned()
            })
        });
        DispatchQueue::main().exec_async(move || {
            let mtm = MainThreadMarker::new().expect("main dispatch queue");
            match prepared {
                Ok((mut child, mut control)) => {
                    if control.write_all(b"G").is_ok() {
                        NSApplication::sharedApplication(mtm).terminate(None);
                        // terminate returned: the delegate vetoed this quit (e.g. an active recording).
                        let _ = control.write_all(b"C");
                    }
                    drop(control);
                    std::thread::spawn(move || {
                        let _ = child.wait();
                    });
                }
                Err(err) => show_error_with_releases_button(
                    current_lang().pick("更新安装失败", "Couldn’t Install the Update"), &err, mtm,
                ),
            }
            finish_update();
        });
    });
}

const HELPER_FLAG: &str = "--finish-capo-update";

// LaunchServices can include the finalizer among applications with Capo’s identifier.
// It has no UI and must not cause the relaunch to exit under the single-instance guard.
pub fn is_update_helper_process(pid: i32) -> bool {
    let output = Command::new("/bin/ps").args(["-p", &pid.to_string(), "-o", "args="]).output();
    output.is_ok_and(|p| p.status.success() && String::from_utf8_lossy(&p.stdout).split_whitespace().next_back() == Some(HELPER_FLAG))
}

fn check_system_requirement(manifest: &UpdateManifest) -> Result<(), String> {
    let os = NSProcessInfo::processInfo().operatingSystemVersion();
    let host = [
        os.majorVersion as u32,
        os.minorVersion as u32,
        os.patchVersion as u32,
    ];
    let lang = current_lang();
    let required = &manifest.min_macos;
    let min = parse_macos_version(required).ok_or(lang.pick("无效的最低系统版本", "The minimum macOS version is invalid."))?;
    if host < min {
        return Err(match lang {
            Lang::Zh => format!("此更新需要 macOS {required} 或更高版本。"),
            Lang::En => format!("This update requires macOS {required} or later."),
        });
    }
    Ok(())
}

// Only a process launched by this very executable can activate the helper. No bundle or
// staging path is accepted on the command line. The helper constructs both from its own image.
pub fn run_update_helper_if_requested() -> Option<i32> {
    if std::env::args_os().nth(1).as_deref() != Some(OsStr::new(HELPER_FLAG)) {
        return None;
    }
    let result = (|| -> Result<(), String> {
        let exe = std::env::current_exe()
            .and_then(fs::canonicalize)
            .map_err(|e| e.to_string())?;
        let pid = unsafe { libc::getppid() };
        let mut buf = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        if pid <= 1
            || unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) } <= 0
        {
            return Err("无法确认父进程身份".into());
        }
        let path = CStr::from_bytes_until_nul(&buf).map_err(|e| e.to_string())?;
        let parent_exe = Path::new(OsStr::from_bytes(path.to_bytes()));
        if fs::canonicalize(parent_exe).ok().as_ref() != Some(&exe) {
            return Err("更新必须由正在运行的 Capo 发起".into());
        }
        let app = exe.ancestors().nth(3).ok_or("无效的应用路径")?;
        if app.extension() != Some(OsStr::new("app")) || app.join("Contents/MacOS/capo") != exe {
            return Err("仅能更新当前 Capo.app".into());
        }
        let mut input = File::open("/dev/stdin").map_err(|e| e.to_string())?;
        let mut length = [0; 4];
        input.read_exact(&mut length).map_err(|e| e.to_string())?;
        let length = u32::from_be_bytes(length) as usize;
        if length > MAX_MANIFEST_BYTES {
            return Err("更新清单过大".into());
        }
        let mut json = vec![0; length];
        input.read_exact(&mut json).map_err(|e| e.to_string())?;
        let manifest = UpdateManifest::from_json_bytes(&json)?;
        verify_release_manifest(&manifest)?;
        check_system_requirement(&manifest)?;
        let mut archive = vec![0; manifest.size as usize];
        input.read_exact(&mut archive).map_err(|e| e.to_string())?;
        verify_archive_bytes(&archive, &manifest)?;

        let _lock = lock_installation(app)?;
        let stamp = fs::metadata(app).map_err(|e| e.to_string())?;
        verify_upgrade_target(app, &manifest)?;
        let mut stage = UpdateStage::create(app.parent().ok_or("无法定位应用所在目录")?)?;
        let staged_app = stage.unpack(&archive, &manifest)?;
        println!("READY");
        io::stdout().flush().map_err(|e| e.to_string())?;
        let mut decision = [0];
        input.read_exact(&mut decision).map_err(|_| "更新已取消")?;
        if decision != *b"G" {
            return Err("更新已取消".into());
        }
        // Poll the parent-owned control pipe. EOF alone is not sufficient: verify that the
        // original application has exited before replacing any files.
        let mut pollfd = libc::pollfd {
            fd: input.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        if unsafe { libc::poll(&mut pollfd, 1, 30_000) } <= 0
            || input.read(&mut decision).map_err(|e| e.to_string())? != 0
        {
            return Err("应用未完成退出，更新已取消".into());
        }
        wait_until_exit(|| unsafe { libc::getppid() != pid }, Duration::from_secs(2))?;
        let current = fs::symlink_metadata(app).map_err(|e| e.to_string())?;
        if (current.dev(), current.ino()) != (stamp.dev(), stamp.ino()) {
            return Err("安装位置已发生变化，更新已取消".into());
        }
        verify_upgrade_target(app, &manifest)?;
        install_and_relaunch(&mut stage, &staged_app, app, |target| {
            Command::new("/usr/bin/open")
                .arg(target)
                .arg("-n")
                .args(["--args", "--background"])
                .status()
                .is_ok_and(|s| s.success())
        })
    })();
    match result {
        Ok(()) => Some(0),
        Err(err) => {
            let _ = writeln!(io::stdout().lock(), "{err}");
            Some(1)
        }
    }
}

fn prepare_update(
    archive: &[u8],
    manifest: &UpdateManifest,
    app: &Path,
) -> Result<(Child, ChildStdin), String> {
    verify_archive_bytes(archive, manifest)?;
    let exe = std::env::current_exe()
        .and_then(fs::canonicalize)
        .map_err(|e| e.to_string())?;
    if fs::canonicalize(app.join("Contents/MacOS/capo"))
        .ok()
        .as_ref()
        != Some(&exe)
    {
        return Err("当前应用路径已发生变化".into());
    }
    let json = manifest.to_pretty_json();
    if json.len() > MAX_MANIFEST_BYTES {
        return Err("更新清单过大".into());
    }
    let mut child = Command::new(exe)
        .arg(HELPER_FLAG)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("启动更新进程失败：{e}"))?;
    let mut input = child.stdin.take().expect("piped stdin");
    let mut response = BufReader::new(child.stdout.take().expect("piped stdout"));
    let write = input
        .write_all(&(json.len() as u32).to_be_bytes())
        .and_then(|()| input.write_all(json.as_bytes()))
        .and_then(|()| input.write_all(archive));
    let mut line = String::new();
    if write.is_ok() && response.read_line(&mut line).is_ok() && line.trim_end() == "READY" {
        return Ok((child, input));
    }
    drop(input);
    let _ = child.wait();
    Err(format!(
        "无法准备更新：{}",
        if line.trim().is_empty() {
            "更新进程提前退出"
        } else {
            line.trim()
        }
    ))
}

fn wait_until_exit(exited: impl Fn() -> bool, timeout: Duration) -> Result<(), String> {
    let until = Instant::now() + timeout;
    while !exited() {
        if Instant::now() >= until {
            return Err("原应用仍在运行，更新已取消".into());
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    Ok(())
}

fn lock_installation(app: &Path) -> Result<File, String> {
    let fd = File::open(app).map_err(|e| e.to_string())?;
    if unsafe { libc::flock(fd.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Err("另一个更新任务正在使用此应用".into());
    }
    Ok(fd)
}

fn verify_install_location(app: &Path) -> Result<(), String> {
    if !matches!(
        detect_install_origin(app),
        InstallOrigin::Homebrew | InstallOrigin::StandaloneWritable
    ) {
        return Err("当前运行位置不可原地覆盖，请从发布页手动更新".into());
    }
    // The helper must know the volume supports atomic exchange before asking Capo to quit.
    let target = app.canonicalize().map_err(|e| e.to_string())?;
    let url = NSURL::from_directory_path(&target).ok_or("无法定位当前应用所在卷")?;
    let mut supported = None;
    unsafe { url.getResourceValue_forKey_error(&mut supported, NSURLVolumeSupportsSwapRenamingKey) }
        .map_err(|e| e.localizedDescription().to_string())?;
    if !supported
        .and_then(|v| v.downcast::<NSNumber>().ok())
        .is_some_and(|n| n.boolValue())
    {
        return Err("当前卷不支持原子交换应用，请从发布页手动更新".into());
    }
    Ok(())
}

fn verify_upgrade_target(app: &Path, manifest: &UpdateManifest) -> Result<(), String> {
    verify_install_location(app)?;
    let info = bundle_metadata(app)?;
    let version = info["CFBundleShortVersionString"]
        .as_str()
        .ok_or("缺少当前版本号")?;
    let build = info["CFBundleVersion"]
        .as_str()
        .and_then(|v| v.parse().ok())
        .ok_or("无效的当前构建号")?;
    if !is_newer_version(version, build, &manifest.version, manifest.build) {
        return Err("安装位置的版本已不需要此更新".into());
    }
    Ok(())
}

fn exchange(a: &Path, b: &Path) -> Result<(), String> {
    let a = CString::new(a.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
    let b = CString::new(b.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
    if unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_SWAP) } != 0 {
        return Err(format!("无法原子交换应用：{}", io::Error::last_os_error()));
    }
    Ok(())
}

fn install_and_relaunch(
    stage: &mut UpdateStage,
    staged: &Path,
    target: &Path,
    launch: impl Fn(&Path) -> bool,
) -> Result<(), String> {
    exchange(staged, target)?;
    stage.keep_backup = true;
    if !launch(target) {
        exchange(staged, target)
            .map_err(|err| format!("启动与回滚失败，原应用保存在 {}：{err}", staged.display()))?;
        stage.keep_backup = false;
        let _ = launch(target);
        return Err("无法启动新版本，已恢复原应用".into());
    }
    stage.keep_backup = false;
    Ok(())
}

fn fetch_url_bytes(
    url_str: &str,
    timeout_secs: f64,
    max_bytes: usize,
    on_done: impl FnOnce(Result<Vec<u8>, String>) + Send + 'static,
) {
    let Some(url) = NSURL::URLWithString(&NSString::from_str(url_str)) else {
        on_done(Err(current_lang().pick("无效的更新 URL", "The update URL is invalid.").to_owned()));
        return;
    };
    let req = NSURLRequest::requestWithURL_cachePolicy_timeoutInterval(
        &url,
        NSURLRequestCachePolicy::ReloadIgnoringLocalCacheData,
        timeout_secs,
    );
    let cfg = NSURLSessionConfiguration::ephemeralSessionConfiguration();
    cfg.setTimeoutIntervalForResource(timeout_secs);
    let session = NSURLSession::sessionWithConfiguration(&cfg);
    let cb = std::sync::Mutex::new(Some(on_done));

    let block = RcBlock::new(
        move |location: *mut NSURL, resp: *mut NSURLResponse, err: *mut NSError| {
            let outcome = (|| -> Result<Vec<u8>, String> {
                if let Some(error) = unsafe { err.as_ref() } {
                    return Err(error.localizedDescription().to_string());
                }
                let lang = current_lang();
                let http = unsafe { resp.as_ref() }
                    .and_then(|r| r.downcast_ref::<NSHTTPURLResponse>())
                    .ok_or(lang.pick("服务端未返回 HTTP 响应", "The server did not return an HTTP response."))?;
                if !(200..=299).contains(&http.statusCode()) {
                    return Err(lang.pick("服务端返回 HTTP 错误状态", "The server returned an HTTP error.").into());
                }
                let path = unsafe { location.as_ref() }
                    .and_then(NSURL::to_file_path)
                    .ok_or(lang.pick("缺少下载文件", "The downloaded file is missing."))?;
                let mut buf = Vec::new();
                File::open(path)
                    .and_then(|f| f.take(max_bytes as u64 + 1).read_to_end(&mut buf))
                    .map_err(|e| e.to_string())?;
                if buf.len() > max_bytes {
                    return Err(lang.pick("返回数据超过大小限制", "The download exceeds its size limit.").into());
                }
                Ok(buf)
            })();
            if let Some(done) = cb.lock().expect("download completion").take() {
                done(outcome);
            }
        },
    );

    let task = unsafe { session.downloadTaskWithRequest_completionHandler(&req, &block) };
    task.resume();
    session.finishTasksAndInvalidate();
}

fn show_info_alert(title: &str, body: &str, mtm: MainThreadMarker) {
    let app = NSApplication::sharedApplication(mtm);
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Informational);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(body));
    alert.addButtonWithTitle(&NSString::from_str(current_lang().pick("好", "OK")));
    let _ = alert.runModal();
}

fn show_error_with_releases_button(title: &str, body: &str, mtm: MainThreadMarker) {
    let app = NSApplication::sharedApplication(mtm);
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Warning);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(body));
    alert.addButtonWithTitle(&NSString::from_str(current_lang().pick("好", "OK")));
    alert.addButtonWithTitle(&NSString::from_str(current_lang().pick("打开发布页", "Open Release Page")));
    if alert.runModal() == NSAlertSecondButtonReturn {
        open_external_url(RELEASES_PAGE_URL);
    }
}

fn unix_now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

#[cfg(test)]
mod update_tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn replacement_is_exclusive_and_start_failure_restores_original() {
        let root = UpdateStage::create(&fs::canonicalize(std::env::temp_dir()).unwrap()).unwrap();
        let nonce = root.dir.join("Capo old name.app");
        fs::create_dir(&nonce).unwrap();
        fs::write(nonce.join("id"), "original").unwrap();
        let lock = lock_installation(&nonce).unwrap();
        assert!(lock_installation(&nonce).is_err());
        drop(lock);
        for success in [false, true] {
            let mut stage = UpdateStage::create(&root.dir).unwrap();
            let staged = stage.dir.join("Capo.app");
            fs::create_dir(&staged).unwrap();
            fs::write(staged.join("id"), "candidate").unwrap();
            let runs = Cell::new(0);
            let result = install_and_relaunch(&mut stage, &staged, &nonce, |path| {
                let attempt = runs.get();
                runs.set(attempt + 1);
                let content = fs::read_to_string(path.join("id")).unwrap();
                assert_eq!(
                    content,
                    if attempt == 0 {
                        "candidate"
                    } else {
                        "original"
                    }
                );
                success || attempt > 0
            });
            assert_eq!(result.is_ok(), success);
            assert_eq!(runs.get(), if success { 1 } else { 2 });
            assert_eq!(
                fs::read_to_string(nonce.join("id")).unwrap(),
                if success { "candidate" } else { "original" }
            );
            let dir = stage.dir.clone();
            drop(stage);
            assert!(!dir.exists());
        }
    }

    #[test]
    fn lost_rollback_target_keeps_recoverable_backup() {
        let root = UpdateStage::create(&fs::canonicalize(std::env::temp_dir()).unwrap()).unwrap();
        let mut stage = UpdateStage::create(&root.dir).unwrap();
        let staged = stage.dir.join("Capo.app");
        let target = root.dir.join("Original.app");
        fs::create_dir(&staged).unwrap();
        fs::create_dir(&target).unwrap();
        fs::write(target.join("old data"), "safe").unwrap();
        let error = install_and_relaunch(&mut stage, &staged, &target, |just_installed| {
            fs::rename(just_installed, root.dir.join("moved during restart")).unwrap();
            false
        })
        .unwrap_err();
        assert!(error.contains("原应用保存"));
        drop(stage);
        assert_eq!(fs::read_to_string(staged.join("old data")).unwrap(), "safe");
    }

    #[test]
    fn install_preflight_checks_resolved_location_and_parent_permissions() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let root = UpdateStage::create(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let parent = root.dir.join("External SSD");
        let app = parent.join("Capo.app");
        fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        assert_eq!(detect_install_origin(&app), InstallOrigin::Development);
        fs::write(app.join("Contents/MacOS/capo"), []).unwrap();
        assert_eq!(detect_install_origin(&app), InstallOrigin::StandaloneWritable);
        assert!(verify_install_location(&app).is_ok());

        // Root can replace children even in a mode-0555 directory.
        if unsafe { libc::geteuid() } != 0 {
            fs::set_permissions(&parent, fs::Permissions::from_mode(0o555)).unwrap();
            let origin = detect_install_origin(&app);
            let result = verify_install_location(&app);
            fs::set_permissions(&parent, fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(origin, InstallOrigin::ReadOnly);
            assert!(result.is_err());
        }
        let relocated = root.dir.join("AppTranslocation");
        fs::rename(&parent, &relocated).unwrap();
        symlink(&relocated, &parent).unwrap();
        assert_eq!(detect_install_origin(&app), InstallOrigin::ReadOnly);
        assert!(verify_install_location(&app).is_err());
    }

    #[test]
    fn exit_timeout() {
        assert!(wait_until_exit(|| false, Duration::ZERO).is_err());
        assert!(wait_until_exit(|| true, Duration::ZERO).is_ok());
    }

    #[test]
    fn offline_attempts_retry_before_the_next_day_and_recovery_restores_daily_checks() {
        let now = 1_000_000.0;
        let expired = now - AUTO_CHECK_INTERVAL_SECS;
        assert_eq!(seconds_until_daily_check(0.0, 0.0, now), 0.0);
        assert_eq!(seconds_until_daily_check(now + 1.0, now + 1.0, now), 0.0);
        let mut attempt = now;
        for _ in 0..3 {
            assert_eq!(seconds_until_daily_check(expired, attempt, attempt), RETRY_INTERVAL_SECS);
            assert_eq!(seconds_until_daily_check(expired, attempt, attempt + RETRY_INTERVAL_SECS - 1.0), 1.0);
            assert_eq!(seconds_until_daily_check(expired, attempt, attempt + RETRY_INTERVAL_SECS), 0.0);
            attempt += RETRY_INTERVAL_SECS;
        }
        let verified = attempt + 5.0;
        assert_eq!(seconds_until_daily_check(verified, attempt, verified), AUTO_CHECK_INTERVAL_SECS);
        assert_eq!(seconds_until_daily_check(verified, attempt, verified + AUTO_CHECK_INTERVAL_SECS), 0.0);
        // A failed manual check one hour later leaves the verified daily deadline in force.
        let manual = verified + 3600.0;
        assert_eq!(seconds_until_daily_check(verified, manual, manual), AUTO_CHECK_INTERVAL_SECS - 3600.0);
    }

    #[test]
    fn disabling_auto_checks_invalidates_callbacks_even_after_reenabling() {
        let mut checks = DailyChecks::default();
        assert_eq!(checks.active_generation(), None);
        checks.set_enabled(true);
        let request = checks.active_generation();
        assert!(request.is_some());
        checks.set_enabled(true);
        assert_eq!(checks.active_generation(), request);
        checks.set_enabled(false);
        assert!(!checks.accepts_check(false, request));
        assert!(checks.accepts_check(true, request));
        checks.set_enabled(true);
        assert!(!checks.accepts_check(false, request));
        assert!(checks.accepts_check(false, checks.active_generation()));
    }
}
