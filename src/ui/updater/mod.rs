mod downloader;
mod progress_window;

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use dispatch2::DispatchQueue;
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAlertSecondButtonReturn, NSAlertStyle,
    NSAlertThirdButtonReturn, NSApplication,
};
use objc2_foundation::{NSBundle, NSString};

use crate::core::i18n::{Lang, current_lang, tr};
use crate::core::updater::{
    HOMEBREW_UPGRADE_CMD, ISSUES_PAGE_URL, InstallOrigin, LATEST_MANIFEST_URL, RELEASES_PAGE_URL,
    UPDATE_PUBLIC_KEY_HEX, UpdateCheckOutcome, UpdateManifest, current_release_arch,
    detect_install_origin, evaluate_manifest_json,
};
use crate::ui::prefs_store::{
    load_auto_check_pref, load_last_update_check_ts, save_last_update_check_ts,
};
use crate::ui::{copy_text_to_pasteboard, open_external_url};

use self::downloader::{
    cleanup_stale_staged_updates, download_and_apply_update, fetch_manifest_bytes,
};
use self::progress_window::VeloUpdateProgressController;

const AUTO_CHECK_INTERVAL_SECS: f64 = 24.0 * 3600.0;

pub(super) static UPDATE_IN_PROGRESS: AtomicBool = AtomicBool::new(false);
pub(super) static UPDATE_DOWNLOADING: AtomicBool = AtomicBool::new(false);

thread_local! {
    pub(super) static ACTIVE_PROGRESS: RefCell<Option<Retained<VeloUpdateProgressController>>> =
        const { RefCell::new(None) };
}

/// Returns `true` while an update archive is actively downloading or staging so closing
/// the last viewer window will not abort an in-flight user-approved update.
pub fn is_downloading_update() -> bool {
    UPDATE_DOWNLOADING.load(Ordering::SeqCst)
}

pub(super) fn unix_now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn should_run_auto_check_now() -> bool {
    if !load_auto_check_pref() {
        return false;
    }
    let last_ts = load_last_update_check_ts();
    let now = unix_now_secs();
    last_ts <= 0.0 || (now - last_ts) >= AUTO_CHECK_INTERVAL_SECS
}

/// Reads the running app's `(CFBundleShortVersionString, CFBundleVersion, bundlePath)`.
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

pub(super) fn read_bundle_string(bundle: &NSBundle, key: &str) -> Option<String> {
    let ns_key = NSString::from_str(key);
    let val = bundle.objectForInfoDictionaryKey(&ns_key)?;
    val.downcast::<NSString>().ok().map(|s| s.to_string())
}

/// Refreshes any currently visible update progress window when theme changes.
pub fn refresh_progress_appearance() {
    ACTIVE_PROGRESS.with(|cell| {
        if let Some(ref ctrl) = *cell.borrow() {
            ctrl.apply_appearance();
        }
    });
}

/// Shows a clean native About Velo dialog with one-click version copy and issue reporting.
pub fn show_about_dialog(mtm: MainThreadMarker) {
    let lang = current_lang();
    let (ver, build, bundle_path) = current_bundle_info();
    let arch = current_release_arch();
    let origin_label = match detect_install_origin(&bundle_path) {
        InstallOrigin::Homebrew => "Homebrew Cask",
        InstallOrigin::StandaloneWritable => lang.pick("独立安装包", "Standalone App"),
        InstallOrigin::ReadOnly => lang.pick("只读目录", "Read-Only Location"),
        InstallOrigin::Development => lang.pick("开发构建", "Development Build"),
    };

    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Informational);
    alert.setMessageText(&NSString::from_str(&format!("Velo v{ver}")));
    let info = match lang {
        Lang::Zh => format!(
            "版本：v{ver} (Build {build})\n架构：{arch}  ·  安装来源：{origin_label}\n\n纯 Rust 编写的 macOS 原生照片与常规视频查看器。"
        ),
        Lang::En => format!(
            "Version: v{ver} (Build {build})\nArchitecture: {arch}  ·  Install: {origin_label}\n\nUltra-fast native macOS photo & video viewer written in pure Rust."
        ),
    };
    alert.setInformativeText(&NSString::from_str(&info));
    alert.addButtonWithTitle(&NSString::from_str(lang.pick("好", "OK")));
    alert.addButtonWithTitle(&NSString::from_str(lang.pick("复制版本信息", "Copy Version")));
    alert.addButtonWithTitle(&NSString::from_str(lang.pick("反馈问题…", "Report Issue…")));

    let resp = alert.runModal();
    if resp == NSAlertSecondButtonReturn {
        let summary = format!("Velo v{ver} (Build {build}, {arch}, {origin_label})");
        let _ = copy_text_to_pasteboard(&summary);
    } else if resp == NSAlertThirdButtonReturn {
        open_external_url(ISSUES_PAGE_URL);
    }
}

/// Schedules a silent daily background update check after launch if the user opted in.
pub fn maybe_schedule_daily_auto_check(get_open_files: impl Fn() -> Vec<PathBuf> + Send + 'static) {
    if !should_run_auto_check_now() {
        return;
    }
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(3));
        DispatchQueue::main().exec_async(move || {
            let files = get_open_files();
            start_update_check(false, files);
        });
    });
}

/// Starts an asynchronous update check via native `NSURLSession`.
pub fn start_update_check(interactive: bool, open_files: Vec<PathBuf>) {
    if UPDATE_IN_PROGRESS
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        if interactive && let Some(mtm) = MainThreadMarker::new() {
            let brought_progress = ACTIVE_PROGRESS.with(|cell| {
                if let Some(ref ctrl) = *cell.borrow() {
                    ctrl.bring_to_front();
                    true
                } else {
                    false
                }
            });
            if !brought_progress {
                show_info_alert(
                    tr("正在检查或下载更新", "Update Already in Progress"),
                    tr(
                        "已有更新任务正在进行中，请稍候片刻。",
                        "An update check or download is already running.",
                    ),
                    mtm,
                );
            }
        }
        return;
    }

    let (current_version, current_build, bundle_path) = current_bundle_info();
    let cleanup_target = bundle_path.clone();
    std::thread::spawn(move || cleanup_stale_staged_updates(&cleanup_target));

    let check_cancelled = if interactive && let Some(mtm) = MainThreadMarker::new() {
        let ctrl = VeloUpdateProgressController::new_checking(&current_version, mtm);
        let flag = ctrl.cancelled_flag();
        ACTIVE_PROGRESS.with(|cell| {
            if let Some(old) = cell.borrow_mut().replace(ctrl) {
                old.close_immediate();
            }
        });
        flag
    } else {
        Arc::new(AtomicBool::new(false))
    };

    let cancel_for_cb = Arc::clone(&check_cancelled);
    let task_opt = fetch_manifest_bytes(LATEST_MANIFEST_URL, 12.0, move |result| {
        DispatchQueue::main().exec_async(move || {
            if cancel_for_cb.load(Ordering::SeqCst) {
                close_progress_window(true);
                UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                return;
            }

            let Some(mtm) = MainThreadMarker::new() else {
                UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                return;
            };

            save_last_update_check_ts(unix_now_secs());
            let lang = current_lang();

            match result {
                Err(err) => {
                    close_progress_window(false);
                    UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                    if interactive {
                        let body = match lang {
                            Lang::Zh => format!("无法连接 GitHub Releases 获取版本信息：{err}"),
                            Lang::En => {
                                format!("Unable to reach GitHub Releases for version info: {err}")
                            }
                        };
                        show_error_with_releases_button(
                            lang.pick("检查更新失败", "Update Check Failed"),
                            &body,
                            mtm,
                        );
                    }
                }
                Ok(bytes) => {
                    match evaluate_manifest_json(
                        &bytes,
                        &current_version,
                        current_build,
                        UPDATE_PUBLIC_KEY_HEX,
                        current_release_arch(),
                    ) {
                        Err(err) => {
                            close_progress_window(false);
                            UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                            if interactive {
                                show_error_with_releases_button(
                                    lang.pick("更新校验失败", "Update Verification Failed"),
                                    &err,
                                    mtm,
                                );
                            }
                        }
                        Ok(UpdateCheckOutcome::UpToDate { current_version }) => {
                            if interactive {
                                let morphed = ACTIVE_PROGRESS.with(|cell| {
                                    if let Some(ref ctrl) = *cell.borrow() {
                                        ctrl.show_up_to_date(&current_version, current_build);
                                        true
                                    } else {
                                        false
                                    }
                                });
                                if !morphed {
                                    UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                                    let body = match lang {
                                        Lang::Zh => {
                                            format!("Velo v{current_version} 已经是最新版本。")
                                        }
                                        Lang::En => {
                                            format!("Velo v{current_version} is already up to date.")
                                        }
                                    };
                                    show_info_alert(
                                        lang.pick("当前已是最新版本", "You're Up to Date"),
                                        &body,
                                        mtm,
                                    );
                                }
                            } else {
                                UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                            }
                        }
                        Ok(UpdateCheckOutcome::UpdateAvailable {
                            current_version,
                            manifest,
                        }) => {
                            close_progress_window(false);
                            prompt_for_update(
                                &current_version,
                                manifest,
                                bundle_path,
                                open_files,
                                mtm,
                            );
                        }
                    }
                }
            }
        });
    });

    if let Some(task) = task_opt {
        ACTIVE_PROGRESS.with(|cell| {
            if let Some(ref ctrl) = *cell.borrow() {
                ctrl.set_manifest_task(task);
            }
        });
    }
}

fn prompt_for_update(
    current_version: &str,
    manifest: UpdateManifest,
    bundle_path: PathBuf,
    open_files: Vec<PathBuf>,
    mtm: MainThreadMarker,
) {
    let lang = current_lang();
    let origin = detect_install_origin(&bundle_path);
    let size_mb = manifest.size as f64 / (1024.0 * 1024.0);
    let notes_section = if manifest.notes.trim().is_empty() {
        lang.pick("包含性能改进与问题修复。", "Includes performance improvements and bug fixes.")
            .to_string()
    } else {
        manifest.notes.trim().to_string()
    };

    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Informational);
    let title = match lang {
        Lang::Zh => format!("发现新版本 Velo v{}", manifest.version),
        Lang::En => format!("Velo v{} Is Available", manifest.version),
    };
    alert.setMessageText(&NSString::from_str(&title));

    match origin {
        InstallOrigin::StandaloneWritable => {
            let body = match lang {
                Lang::Zh => format!(
                    "当前版本：v{current_version}  →  最新版本：v{}（约 {size_mb:.1} MB）\n\n更新内容：\n{notes_section}\n\n应用内升级将自动完成 Ed25519 数字签名与 SHA-256 校验，并在替换完成后自动重启 Velo。",
                    manifest.version
                ),
                Lang::En => format!(
                    "Current: v{current_version}  →  Latest: v{} (~{size_mb:.1} MB)\n\nRelease Notes:\n{notes_section}\n\nVelo will verify the Ed25519 signature and SHA-256 digest before atomically replacing and relaunching the app.",
                    manifest.version
                ),
            };
            alert.setInformativeText(&NSString::from_str(&body));
            alert.addButtonWithTitle(&NSString::from_str(
                lang.pick("立即更新并重启", "Update & Relaunch"),
            ));
            alert.addButtonWithTitle(&NSString::from_str(
                lang.pick("前往发布页", "Open Releases"),
            ));
            alert.addButtonWithTitle(&NSString::from_str(lang.pick("稍后", "Later")));

            let resp = alert.runModal();
            if resp == NSAlertFirstButtonReturn {
                download_and_apply_update(manifest, bundle_path, open_files, mtm);
            } else {
                UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                if resp == NSAlertSecondButtonReturn {
                    open_external_url(RELEASES_PAGE_URL);
                }
            }
        }
        InstallOrigin::Homebrew => {
            let body = match lang {
                Lang::Zh => format!(
                    "当前版本：v{current_version}  →  最新版本：v{}（约 {size_mb:.1} MB）\n\n更新内容：\n{notes_section}\n\n检测到你通过 Homebrew 安装了 Velo。推荐使用 Homebrew 升级以保持版本记录同步；也可以直接执行应用内一键替换升级。",
                    manifest.version
                ),
                Lang::En => format!(
                    "Current: v{current_version}  →  Latest: v{} (~{size_mb:.1} MB)\n\nRelease Notes:\n{notes_section}\n\nVelo appears to be installed via Homebrew. Upgrading via Homebrew keeps Cask metadata in sync, or you can update in-app directly.",
                    manifest.version
                ),
            };
            alert.setInformativeText(&NSString::from_str(&body));
            alert.addButtonWithTitle(&NSString::from_str(
                lang.pick("复制 Homebrew 升级命令", "Copy Homebrew Upgrade Command"),
            ));
            alert.addButtonWithTitle(&NSString::from_str(
                lang.pick("直接应用内更新", "Update In-App"),
            ));
            alert.addButtonWithTitle(&NSString::from_str(lang.pick("稍后", "Later")));

            let resp = alert.runModal();
            if resp == NSAlertFirstButtonReturn {
                let _ = copy_text_to_pasteboard(HOMEBREW_UPGRADE_CMD);
                UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
                show_copied_brew_cmd_alert(mtm);
            } else if resp == NSAlertSecondButtonReturn {
                download_and_apply_update(manifest, bundle_path, open_files, mtm);
            } else {
                UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
            }
        }
        InstallOrigin::ReadOnly | InstallOrigin::Development => {
            let reason = if origin == InstallOrigin::Development {
                lang.pick(
                    "当前处于开发运行环境，无法直接覆盖安装包。",
                    "Running in a development build; in-place replacement is disabled.",
                )
            } else {
                lang.pick(
                    "当前 Velo 位于只读目录或无写权限位置，无法直接原地替换。",
                    "Velo is located in a read-only folder and cannot be replaced in place.",
                )
            };
            let body = match lang {
                Lang::Zh => format!(
                    "当前版本：v{current_version}  →  最新版本：v{}（约 {size_mb:.1} MB）\n\n更新内容：\n{notes_section}\n\n{reason}",
                    manifest.version
                ),
                Lang::En => format!(
                    "Current: v{current_version}  →  Latest: v{} (~{size_mb:.1} MB)\n\nRelease Notes:\n{notes_section}\n\n{reason}",
                    manifest.version
                ),
            };
            alert.setInformativeText(&NSString::from_str(&body));
            alert.addButtonWithTitle(&NSString::from_str(
                lang.pick("前往发布页", "Open Releases"),
            ));
            alert.addButtonWithTitle(&NSString::from_str(
                lang.pick("复制 Homebrew 升级命令", "Copy Homebrew Command"),
            ));
            alert.addButtonWithTitle(&NSString::from_str(lang.pick("稍后", "Later")));

            let resp = alert.runModal();
            UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
            if resp == NSAlertFirstButtonReturn {
                open_external_url(RELEASES_PAGE_URL);
            } else if resp == NSAlertSecondButtonReturn {
                let _ = copy_text_to_pasteboard(HOMEBREW_UPGRADE_CMD);
                show_copied_brew_cmd_alert(mtm);
            }
        }
    }
}

fn show_copied_brew_cmd_alert(mtm: MainThreadMarker) {
    let lang = current_lang();
    let body = match lang {
        Lang::Zh => format!("请在终端粘贴并执行：\n\n{HOMEBREW_UPGRADE_CMD}"),
        Lang::En => format!("Paste and run in Terminal:\n\n{HOMEBREW_UPGRADE_CMD}"),
    };
    show_info_alert(
        lang.pick("已复制升级命令", "Upgrade Command Copied"),
        &body,
        mtm,
    );
}

pub(super) fn close_progress_window(animated: bool) {
    ACTIVE_PROGRESS.with(|cell| {
        if let Some(ctrl) = cell.borrow_mut().take() {
            if animated {
                ctrl.close_animated();
            } else {
                ctrl.close_immediate();
            }
        }
    });
}

pub(super) fn terminate_if_no_visible_windows(mtm: MainThreadMarker) {
    let app = NSApplication::sharedApplication(mtm);
    let has_visible = app.windows().iter().any(|w| w.isVisible());
    if !has_visible {
        app.terminate(None);
    }
}

pub(super) fn show_info_alert(title: &str, body: &str, mtm: MainThreadMarker) {
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Informational);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(body));
    alert.addButtonWithTitle(&NSString::from_str(tr("好", "OK")));
    let _ = alert.runModal();
}

pub(super) fn show_error_with_releases_button(title: &str, body: &str, mtm: MainThreadMarker) {
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Warning);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(body));
    alert.addButtonWithTitle(&NSString::from_str(tr("前往发布页", "Open Releases")));
    alert.addButtonWithTitle(&NSString::from_str(tr("关闭", "Close")));
    if alert.runModal() == NSAlertFirstButtonReturn {
        open_external_url(RELEASES_PAGE_URL);
    }
}
