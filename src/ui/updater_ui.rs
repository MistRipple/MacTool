use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::MainThreadMarker;
use objc2_foundation::{
    NSBundle, NSData, NSError, NSString, NSURL, NSURLRequest, NSURLRequestCachePolicy,
    NSURLResponse, NSURLSession, NSURLSessionConfiguration, NSUserDefaults,
};

use zipo::core::i18n::current_lang;
use zipo::core::updater::{
    EXPECTED_BUNDLE_ID, InstallOrigin, RELEASES_PAGE_URL, UPDATE_MANIFEST_URL,
    UPDATE_PUBLIC_KEY_HEX, UpdateManifest, detect_install_origin, is_newer_version,
    parse_manifest, sha256_hex, verify_manifest_with_pubkey,
};

use crate::ui::{copy_text_to_pasteboard, ensure_min_loading_ms, open_url_external};

const PREF_AUTO_CHECK_UPDATES: &str = "autoCheckUpdates";
const PREF_LAST_AUTO_CHECK: &str = "lastAutoCheckEpoch";

static DOWNLOADING_UPDATE: AtomicBool = AtomicBool::new(false);

pub fn is_downloading_update() -> bool {
    DOWNLOADING_UPDATE.load(Ordering::SeqCst)
}

pub fn load_auto_check_pref() -> bool {
    let defaults = NSUserDefaults::standardUserDefaults();
    defaults.boolForKey(&NSString::from_str(PREF_AUTO_CHECK_UPDATES))
}

pub fn save_auto_check_pref(enabled: bool) {
    let defaults = NSUserDefaults::standardUserDefaults();
    defaults.setBool_forKey(enabled, &NSString::from_str(PREF_AUTO_CHECK_UPDATES));
}

pub fn current_bundle_info() -> (String, u64, PathBuf) {
    let bundle = NSBundle::mainBundle();
    let bundle_path = PathBuf::from(bundle.bundlePath().to_string());
    let dict = bundle.infoDictionary();
    let version = dict
        .as_ref()
        .and_then(|d| d.objectForKey(&NSString::from_str("CFBundleShortVersionString")))
        .and_then(|v| v.downcast::<NSString>().ok())
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
    let build = dict
        .as_ref()
        .and_then(|d| d.objectForKey(&NSString::from_str("CFBundleVersion")))
        .and_then(|v| v.downcast::<NSString>().ok())
        .and_then(|s| s.to_string().parse::<u64>().ok())
        .unwrap_or(1);
    (version, build, bundle_path)
}

pub fn maybe_schedule_daily_auto_check() {
    if !load_auto_check_pref() {
        return;
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let defaults = NSUserDefaults::standardUserDefaults();
    let last = defaults.integerForKey(&NSString::from_str(PREF_LAST_AUTO_CHECK)) as u64;
    if now.saturating_sub(last) < 86_400 {
        return;
    }
    defaults.setInteger_forKey(now as isize, &NSString::from_str(PREF_LAST_AUTO_CHECK));
    start_update_check(false, None);
}

#[derive(Clone, Debug)]
pub enum UpdateCheckOutcome {
    UpToDate(String),
    Available(UpdateManifest),
    Error(String),
}

pub fn start_update_check(
    interactive: bool,
    on_done: Option<Box<dyn FnOnce(UpdateCheckOutcome) + Send + 'static>>,
) {
    let started = Instant::now();
    let (cur_ver, cur_build, bundle_path) = current_bundle_info();
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x86_64"
    };

    let Some(url) = NSURL::URLWithString(&NSString::from_str(UPDATE_MANIFEST_URL)) else {
        if let Some(cb) = on_done {
            cb(UpdateCheckOutcome::Error("无效的更新地址".to_string()));
        }
        return;
    };

    let req = NSURLRequest::requestWithURL_cachePolicy_timeoutInterval(
        &url,
        NSURLRequestCachePolicy::ReloadIgnoringLocalCacheData,
        15.0,
    );
    let cfg = NSURLSessionConfiguration::ephemeralSessionConfiguration();
    let session = NSURLSession::sessionWithConfiguration(&cfg);
    let callback_slot = std::sync::Mutex::new(on_done);

    let session_clone = session.clone();
    let handler = RcBlock::new(
        move |data: *mut NSData, _resp: *mut NSURLResponse, err: *mut NSError| {
            session_clone.finishTasksAndInvalidate();
            let outcome = if !err.is_null() {
                let msg = unsafe { &*err }.localizedDescription().to_string();
                UpdateCheckOutcome::Error(msg)
            } else if data.is_null() {
                UpdateCheckOutcome::Error("未收到更新清单响应".to_string())
            } else {
                let bytes = unsafe { (&*data).to_vec() };
                match parse_manifest(&bytes) {
                    Ok(manifest) => {
                        if let Err(e) =
                            verify_manifest_with_pubkey(&manifest, UPDATE_PUBLIC_KEY_HEX, arch)
                        {
                            UpdateCheckOutcome::Error(e)
                        } else if is_newer_version(
                            &cur_ver,
                            cur_build,
                            &manifest.version,
                            manifest.build,
                        ) {
                            UpdateCheckOutcome::Available(manifest)
                        } else {
                            UpdateCheckOutcome::UpToDate(cur_ver.clone())
                        }
                    }
                    Err(e) => UpdateCheckOutcome::Error(e),
                }
            };

            if interactive {
                ensure_min_loading_ms(started, 420);
            }

            let cb = callback_slot.lock().ok().and_then(|mut g| g.take());
            let bp = bundle_path.clone();
            DispatchQueue::main().exec_async(move || {
                if let Some(cb) = cb {
                    cb(outcome.clone());
                }
                if interactive {
                    present_update_outcome(&outcome, &bp);
                } else if let UpdateCheckOutcome::Available(_) = outcome {
                    present_update_outcome(&outcome, &bp);
                }
            });
        },
    );

    let task = unsafe { session.dataTaskWithRequest_completionHandler(&req, &handler) };
    task.resume();
}

fn present_update_outcome(outcome: &UpdateCheckOutcome, bundle_path: &Path) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let lang = current_lang();
    match outcome {
        UpdateCheckOutcome::UpToDate(ver) => {
            crate::ui::widgets::show_alert(
                None,
                lang.pick("已是最新版本", "You're Up to Date"),
                &format!(
                    "{} v{ver}",
                    lang.pick("当前运行的 Zipo 已是最新版本：", "Current Zipo version is the latest: ")
                ),
                false,
                mtm,
            );
        }
        UpdateCheckOutcome::Error(msg) => {
            crate::ui::widgets::show_alert(
                None,
                lang.pick("检查更新失败", "Update Check Failed"),
                msg,
                true,
                mtm,
            );
        }
        UpdateCheckOutcome::Available(manifest) => {
            let origin = detect_install_origin(bundle_path);
            let alert = objc2_app_kit::NSAlert::new(mtm);
            alert.setAlertStyle(objc2_app_kit::NSAlertStyle::Informational);
            alert.setMessageText(&NSString::from_str(&format!(
                "{} v{}",
                lang.pick("发现新版本 Zipo", "New Zipo Update Available"),
                manifest.version
            )));
            let notes = if manifest.notes.is_empty() {
                lang.pick("包含常规体验优化与问题修复。", "Includes general improvements and fixes.")
            } else {
                &manifest.notes
            };
            alert.setInformativeText(&NSString::from_str(notes));

            match origin {
                InstallOrigin::HomebrewCask => {
                    alert.addButtonWithTitle(&NSString::from_str(lang.pick(
                        "复制 Homebrew 升级命令",
                        "Copy Homebrew Upgrade Command",
                    )));
                    alert.addButtonWithTitle(&NSString::from_str(lang.pick(
                        "直接应用内更新",
                        "Update In-App Directly",
                    )));
                    alert.addButtonWithTitle(&NSString::from_str(lang.pick("稍后", "Later")));
                    let resp = alert.runModal();
                    if resp == objc2_app_kit::NSAlertFirstButtonReturn {
                        copy_text_to_pasteboard("brew upgrade --cask mistripple/tap/zipo");
                    } else if resp == objc2_app_kit::NSAlertSecondButtonReturn {
                        download_and_install_update(manifest.clone(), bundle_path.to_path_buf());
                    }
                }
                InstallOrigin::StandaloneWritable => {
                    alert.addButtonWithTitle(&NSString::from_str(lang.pick(
                        "立即下载并更新",
                        "Download & Install",
                    )));
                    alert.addButtonWithTitle(&NSString::from_str(lang.pick("稍后", "Later")));
                    if alert.runModal() == objc2_app_kit::NSAlertFirstButtonReturn {
                        download_and_install_update(manifest.clone(), bundle_path.to_path_buf());
                    }
                }
                InstallOrigin::ReadOnlyOrDev => {
                    alert.addButtonWithTitle(&NSString::from_str(lang.pick(
                        "打开发布页",
                        "Open Releases Page",
                    )));
                    alert.addButtonWithTitle(&NSString::from_str(lang.pick("稍后", "Later")));
                    if alert.runModal() == objc2_app_kit::NSAlertFirstButtonReturn {
                        open_url_external(RELEASES_PAGE_URL);
                    }
                }
            }
        }
    }
}

fn download_and_install_update(manifest: UpdateManifest, current_bundle: PathBuf) {
    if DOWNLOADING_UPDATE.swap(true, Ordering::SeqCst) {
        return;
    }
    let Some(url) = NSURL::URLWithString(&NSString::from_str(&manifest.url)) else {
        DOWNLOADING_UPDATE.store(false, Ordering::SeqCst);
        return;
    };
    let req = NSURLRequest::requestWithURL_cachePolicy_timeoutInterval(
        &url,
        NSURLRequestCachePolicy::ReloadIgnoringLocalCacheData,
        120.0,
    );
    let cfg = NSURLSessionConfiguration::ephemeralSessionConfiguration();
    let session = NSURLSession::sessionWithConfiguration(&cfg);
    let session_clone = session.clone();

    let handler = RcBlock::new(
        move |data: *mut NSData, _resp: *mut NSURLResponse, err: *mut NSError| {
            session_clone.finishTasksAndInvalidate();
            let result = if !err.is_null() {
                Err(unsafe { &*err }.localizedDescription().to_string())
            } else if data.is_null() {
                Err("下载更新包为空".to_string())
            } else {
                let bytes = unsafe { (&*data).to_vec() };
                stage_and_swap_update(&bytes, &manifest, &current_bundle)
            };
            DOWNLOADING_UPDATE.store(false, Ordering::SeqCst);
            DispatchQueue::main().exec_async(move || {
                let Some(mtm) = MainThreadMarker::new() else {
                    return;
                };
                match result {
                    Ok(()) => {
                        objc2_app_kit::NSApplication::sharedApplication(mtm).terminate(None);
                    }
                    Err(msg) => {
                        let lang = current_lang();
                        crate::ui::widgets::show_alert(
                            None,
                            lang.pick("更新安装失败", "Update Installation Failed"),
                            &msg,
                            true,
                            mtm,
                        );
                    }
                }
            });
        },
    );

    let task = unsafe { session.dataTaskWithRequest_completionHandler(&req, &handler) };
    task.resume();
}

fn stage_and_swap_update(
    bytes: &[u8],
    manifest: &UpdateManifest,
    current_bundle: &Path,
) -> Result<(), String> {
    if bytes.len() as u64 != manifest.size {
        return Err("更新包字节数校验失败".to_string());
    }
    if sha256_hex(bytes) != manifest.sha256 {
        return Err("更新包 SHA-256 校验失败".to_string());
    }
    let parent = current_bundle
        .parent()
        .ok_or_else(|| "无法定位当前应用目录".to_string())?;
    let stage_dir = parent.join(format!(".Zipo.app.update-{}", std::process::id()));
    let _ = fs::remove_dir_all(&stage_dir);
    fs::create_dir_all(&stage_dir).map_err(|e| e.to_string())?;

    let zip_path = stage_dir.join("update.zip");
    fs::write(&zip_path, bytes).map_err(|e| e.to_string())?;

    // Extract with /usr/bin/ditto -x -k (never adds com.apple.quarantine)
    let status = Command::new("/usr/bin/ditto")
        .args(["-x", "-k"])
        .arg(&zip_path)
        .arg(&stage_dir)
        .status()
        .map_err(|e| format!("ditto 解压失败: {e}"))?;
    if !status.success() {
        let _ = fs::remove_dir_all(&stage_dir);
        return Err("ditto 解压更新包失败".to_string());
    }

    let new_app = stage_dir.join("Zipo.app");
    if !new_app.is_dir() {
        let _ = fs::remove_dir_all(&stage_dir);
        return Err("更新包中未找到 Zipo.app".to_string());
    }

    // Verify bundle ID & signature before swapping
    let bid = Command::new("/usr/libexec/PlistBuddy")
        .args(["-c", "Print :CFBundleIdentifier"])
        .arg(new_app.join("Contents/Info.plist"))
        .output()
        .map_err(|e| e.to_string())?;
    if String::from_utf8_lossy(&bid.stdout).trim() != EXPECTED_BUNDLE_ID {
        let _ = fs::remove_dir_all(&stage_dir);
        return Err("更新包 Bundle Identifier 不匹配".to_string());
    }
    let verify = Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(&new_app)
        .status()
        .map_err(|e| e.to_string())?;
    if !verify.success() {
        let _ = fs::remove_dir_all(&stage_dir);
        return Err("更新包代码签名校验失败".to_string());
    }

    let backup_app = parent.join(format!(".Zipo.app.backup-{}", std::process::id()));
    let pid = std::process::id().to_string();
    let script = r#"
pid="$1"; cur="$2"; new_app="$3"; bak="$4"; stage="$5"
i=0
while kill -0 "$pid" 2>/dev/null && [ "$i" -lt 100 ]; do
  sleep 0.1
  i=$((i+1))
done
rm -rf "$bak"
if mv "$cur" "$bak"; then
  if mv "$new_app" "$cur"; then
    rm -rf "$bak" "$stage"
    open "$cur"
    exit 0
  else
    mv "$bak" "$cur"
  fi
fi
rm -rf "$stage"
exit 1
"#;
    Command::new("/bin/sh")
        .args(["-c", script, "zipo-updater", &pid])
        .arg(current_bundle)
        .arg(&new_app)
        .arg(&backup_app)
        .arg(&stage_dir)
        .spawn()
        .map_err(|e| format!("启动更新替换脚本失败: {e}"))?;
    Ok(())
}
