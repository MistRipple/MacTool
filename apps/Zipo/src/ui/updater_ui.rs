use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use dispatch2::DispatchQueue;
use objc2::MainThreadMarker;
use objc2_foundation::{NSString, NSUserDefaults};

use zipo::core::i18n::current_lang;
use zipo::core::updater::{
    CHANNEL, InstallOrigin, LATEST_MANIFEST_URL, RELEASES_PAGE_URL, UPDATE_PUBLIC_KEY_HEX,
    UpdateManifest, detect_install_origin,
};

use crate::ui::{copy_text_to_pasteboard, ensure_min_loading_ms, open_url_external};

const PREF_LAST_AUTO_CHECK: &str = "lastAutoCheckEpoch";

static DOWNLOADING_UPDATE: AtomicBool = AtomicBool::new(false);

pub fn is_downloading_update() -> bool {
    DOWNLOADING_UPDATE.load(Ordering::SeqCst)
}

pub use mistkit::preferences::{load_auto_check_pref, save_auto_check_pref};

pub use mistkit::bundle::current_bundle_info;

pub fn maybe_schedule_daily_auto_check() {
    if !load_auto_check_pref() {
        return;
    }
    let now = mistkit::preferences::unix_now_secs() as u64;
    let defaults = NSUserDefaults::standardUserDefaults();
    let last = defaults.integerForKey(&NSString::from_str(PREF_LAST_AUTO_CHECK)) as u64;
    if mistkit::preferences::remaining_delay(
        last as f64,
        now as f64,
        mistkit::preferences::AUTO_CHECK_INTERVAL_SECS,
    ) > 0.0
    {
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
    let (cur_ver, cur_build, bundle_path) = current_bundle_info(env!("CARGO_PKG_VERSION"));
    let arch = mistkit::bundle::macho::HOST;
    let en = matches!(current_lang(), zipo::core::i18n::Lang::En);
    mistkit::updater::transfer::manifest(LATEST_MANIFEST_URL, en, move |result| {
        use mistkit::updater::manifest::UpdateCheckOutcome as Check;
        let outcome = match result.and_then(|raw| {
            CHANNEL
                .evaluate(&raw, &cur_ver, cur_build, UPDATE_PUBLIC_KEY_HEX, arch)
                .map_err(|e| e.localized(en))
        }) {
            Err(message) => UpdateCheckOutcome::Error(message),
            Ok(Check::UpdateAvailable { manifest, .. }) => UpdateCheckOutcome::Available(manifest),
            Ok(Check::UpToDate { current_version }) => {
                UpdateCheckOutcome::UpToDate(current_version)
            }
        };
        if interactive {
            ensure_min_loading_ms(started, 420);
        }

        let cb = on_done;
        let bp = bundle_path;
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
    });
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
                    lang.pick(
                        "当前运行的 Zipo 已是最新版本：",
                        "Current Zipo version is the latest: "
                    )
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
                lang.pick(
                    "包含常规体验优化与问题修复。",
                    "Includes general improvements and fixes.",
                )
            } else {
                &manifest.notes
            };
            alert.setInformativeText(&NSString::from_str(notes));

            match origin {
                InstallOrigin::Homebrew => {
                    alert.addButtonWithTitle(&NSString::from_str(
                        lang.pick("复制 Homebrew 升级命令", "Copy Homebrew Upgrade Command"),
                    ));
                    alert.addButtonWithTitle(&NSString::from_str(
                        lang.pick("直接应用内更新", "Update In-App Directly"),
                    ));
                    alert.addButtonWithTitle(&NSString::from_str(lang.pick("稍后", "Later")));
                    let resp = alert.runModal();
                    if resp == objc2_app_kit::NSAlertFirstButtonReturn {
                        copy_text_to_pasteboard(zipo::core::updater::HOMEBREW_UPGRADE_CMD);
                    } else if resp == objc2_app_kit::NSAlertSecondButtonReturn {
                        download_and_install_update(manifest.clone(), bundle_path.to_path_buf());
                    }
                }
                InstallOrigin::StandaloneWritable => {
                    alert.addButtonWithTitle(&NSString::from_str(
                        lang.pick("立即下载并更新", "Download & Install"),
                    ));
                    alert.addButtonWithTitle(&NSString::from_str(lang.pick("稍后", "Later")));
                    if alert.runModal() == objc2_app_kit::NSAlertFirstButtonReturn {
                        download_and_install_update(manifest.clone(), bundle_path.to_path_buf());
                    }
                }
                InstallOrigin::ReadOnly | InstallOrigin::Development => {
                    alert.addButtonWithTitle(&NSString::from_str(
                        lang.pick("打开发布页", "Open Releases Page"),
                    ));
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
    let install = mistkit::updater::install::Install {
        manifest,
        target: current_bundle,
        relaunch: vec![],
        english: matches!(current_lang(), zipo::core::i18n::Lang::En),
        cancelled: Default::default(),
    };
    install.start(
        |_| {},
        |result, mtm| {
            DOWNLOADING_UPDATE.store(false, Ordering::SeqCst);
            match result {
                Ok(()) => objc2_app_kit::NSApplication::sharedApplication(mtm).terminate(None),
                Err(error) => crate::ui::widgets::show_alert(
                    None,
                    current_lang().pick("更新安装失败", "Update Installation Failed"),
                    &error,
                    true,
                    mtm,
                ),
            }
        },
    );
}
