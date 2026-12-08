mod detail_pane;
mod dev_hub_pane;
mod settings_pane;
mod store_panes;
mod tasks;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchTime};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSAlertStyle, NSAnimatablePropertyContainer, NSAnimationContext, NSApplication,
    NSBackingStoreType, NSButton, NSColor, NSControlStateValueOn,
    NSControlTextEditingDelegate, NSFocusRingType, NSFont, NSFontWeightBold, NSImageScaling,
    NSImageView, NSLineBreakMode, NSMenu, NSMenuItem, NSModalResponse, NSModalResponseOK,
    NSOpenPanel, NSProgressIndicator, NSProgressIndicatorStyle, NSScrollView, NSScrollerStyle,
    NSSearchField, NSSearchFieldDelegate, NSTextAlignment, NSTextField, NSTextFieldDelegate,
    NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState,
    NSVisualEffectView, NSWindow, NSWindowDelegate, NSWindowStyleMask, NSWindowTitleVisibility,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSNotification, NSObject, NSObjectProtocol, NSString, NSURL};

use misthub::core::catalog::{
    AppCategory, AppStatus, DEFAULT_GITHUB_ASSET_REGEX, GITHUB_ORG_URL, InstallSource,
    LocalAppInfo, ManagedAppSpec, REGISTRY_REPO_URL, RemoteReleaseInfo, SubmissionDraft,
    SubmissionMode, WEBSITE_HOME_URL, evaluate_app_status, normalize_repo_identity,
};
use misthub::core::updater::{MISTHUB_RELEASES_PAGE_URL, UpdateManifest};
use misthub::core::{
    Lang, format_downloads, format_downloads_compact, format_file_size, format_speed,
};

use crate::platform::actions::{execute_audited_script, fetch_and_verify_audited_script};
use crate::platform::github_auth::{
    DevicePollOutcome, GitHubDeviceCode, GitHubRepoItem, GitHubSession, clear_github_session,
    fetch_authenticated_session, fetch_avatar_to_cache, fetch_latest_release_probe,
    fetch_user_public_repos, load_github_session, poll_device_token, request_device_code,
    save_github_session,
};
use crate::platform::installer::{
    InstallStage, SelfUpdateCheckResult, check_misthub_self_update_blocking,
    fetch_all_updates_concurrent, fetch_screenshot_to_cache, install_or_upgrade_app,
    stage_and_spawn_misthub_self_update,
};
use crate::platform::{
    AppHealthReport, UninstallMode, clear_quarantine_flag, clear_store_cache,
    copy_text_to_pasteboard, current_bundle_info, diagnose_all_installed_apps, has_quarantine_flag,
    inspect_app_bundle_for_submission, launch_app, load_cached_registry, load_language_pref,
    open_external_url, open_privacy_security_settings, quarantine_fix_command, reveal_in_finder,
    save_language_pref, scan_app_residuals, scan_local_apps, store_cache_size_bytes,
    uninstall_app_to_trash, verify_codesign_integrity,
};
use crate::ui::{
    cached_github_avatar_image, cached_screenshot_image, clear_app_icon_cache,
    evict_screenshots_except, invalidate_github_avatar_cache, resolve_app_icon,
};
use crate::ui::widgets::{
    CapsuleTone, DotTone, HubCapsuleButton, HubCardView, HubFlippedView, HubHeroView,
    InlineFeedbackSlot, InlineFeedbackState, SurfaceStyle, ThreeWayChoice, ToastTone,
    confirm_alert, make_apple_segmented_tabs, make_bold_title, make_colored_label,
    make_floating_toast, make_inline_form_field, make_inline_picker_button,
    make_inline_row_button, make_label, make_mono_wrapped_label, make_pill, make_symbol_button,
    make_transparent_hit_button, make_wrapped_label, popup_menu_inside_window, sf_symbol,
    show_alert, three_way_alert,
};

const DEFAULT_WIN_W: f64 = 960.0;
const DEFAULT_WIN_H: f64 = 680.0;
const MIN_WIN_W: f64 = 840.0;
const MIN_WIN_H: f64 = 580.0;
const SIDEBAR_W: f64 = 224.0;
const MAX_CARD_W: f64 = 920.0;

static ACTIVE_TASK_COUNT: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static ACTIVE_CONTROLLER: RefCell<Option<Retained<HubWindowController>>> =
        const { RefCell::new(None) };
}

pub fn has_active_tasks() -> bool {
    ACTIVE_TASK_COUNT.load(Ordering::SeqCst) > 0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavTab {
    Featured,
    System,
    Media,
    Developer,
    Installed,
    Updates,
    Submit,
    Settings,
}

#[derive(Debug, Clone)]
struct ActiveTaskState {
    stage: InstallStage,
    cancelled: Arc<AtomicBool>,
    is_fresh_install: bool,
}

struct LiveProgressRefs {
    bar: Retained<NSProgressIndicator>,
    label: Retained<NSTextField>,
}

#[derive(Debug, Clone)]
struct ToastState {
    text: String,
    tone: ToastTone,
    generation: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DevSubTab {
    MyApps,
    SubmitNew,
    Guidelines,
}

#[derive(Clone)]
enum GitHubAuthFlow {
    Idle,
    RequestingCode,
    AwaitingApproval {
        code: GitHubDeviceCode,
        cancelled: Arc<AtomicBool>,
    },
}

struct SubmitFormRefs {
    name: Retained<NSTextField>,
    author: Retained<NSTextField>,
    bundle_id: Retained<NSTextField>,
    icon_url: Retained<NSTextField>,
    repo_url: Retained<NSTextField>,
    download_url: Retained<NSTextField>,
    sha256: Option<Retained<NSTextField>>,
    rust_stack: Retained<NSTextField>,
    tagline: Retained<NSTextField>,
}

type FeedbackSubtitleEntry = (Retained<NSTextField>, String, String);

pub struct HubWindowIvars {
    window: Retained<NSWindow>,
    sidebar_effect: Retained<NSVisualEffectView>,
    sidebar_root: Retained<HubFlippedView>,
    sidebar_divider: Retained<HubCardView>,
    content_canvas: Retained<HubCardView>,
    search_field: Retained<NSSearchField>,
    sidebar_nav_host: Retained<HubFlippedView>,
    content_host: Retained<HubFlippedView>,
    toast_host: Retained<HubFlippedView>,
    active_tab: Cell<NavTab>,
    lang: Cell<Lang>,
    search_query: RefCell<String>,
    is_refreshing: Cell<bool>,
    is_checking_self_update: Cell<bool>,
    is_applying_self_update: Cell<bool>,
    synced_registry: Cell<bool>,
    verified_manifests: Cell<usize>,
    catalog: RefCell<Vec<ManagedAppSpec>>,
    local_apps: RefCell<HashMap<String, LocalAppInfo>>,
    remote_apps: RefCell<HashMap<String, RemoteReleaseInfo>>,
    self_update: RefCell<Option<UpdateManifest>>,
    busy_quick_actions: RefCell<HashSet<String>>,
    active_tasks: RefCell<HashMap<String, ActiveTaskState>>,
    queued_installs: RefCell<VecDeque<String>>,
    live_progress_views: RefCell<HashMap<String, LiveProgressRefs>>,
    submit_draft: RefCell<SubmissionDraft>,
    submit_form_refs: RefCell<Option<SubmitFormRefs>>,
    dev_subtab: Cell<DevSubTab>,
    github_session: RefCell<Option<GitHubSession>>,
    github_repos: RefCell<Vec<GitHubRepoItem>>,
    github_loading_repos: Cell<bool>,
    github_auth_flow: RefCell<GitHubAuthFlow>,
    selected_repo_idx: Cell<Option<usize>>,
    last_inspected_app: RefCell<Option<String>>,
    last_release_probe: RefCell<Option<String>>,
    health_reports: RefCell<Vec<AppHealthReport>>,
    is_scanning_health: Cell<bool>,
    selected_detail_app_id: RefCell<Option<String>>,
    lightbox_screenshot: RefCell<Option<(String, usize)>>,
    detail_carousel_scroll: RefCell<Option<Retained<NSScrollView>>>,
    detail_carousel_step: Cell<f64>,
    loading_screenshots: RefCell<HashSet<String>>,
    active_scroll_view: RefCell<Option<Retained<NSScrollView>>>,
    active_scroll_key: RefCell<String>,
    pending_scroll_y: Cell<Option<f64>>,
    resize_gen: Cell<u64>,
    inline_feedback: RefCell<HashMap<String, InlineFeedbackState>>,
    feedback_slots: RefCell<HashMap<String, Vec<Retained<InlineFeedbackSlot>>>>,
    feedback_subtitles: RefCell<HashMap<String, Vec<FeedbackSubtitleEntry>>>,
    feedback_gen: Cell<u64>,
    toast: RefCell<Option<ToastState>>,
    toast_gen: Cell<u64>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = HubWindowIvars]
    pub struct HubWindowController;

    unsafe impl NSObjectProtocol for HubWindowController {}

    unsafe impl NSWindowDelegate for HubWindowController {
        #[unsafe(method(windowDidResize:))]
        fn window_did_resize(&self, _notification: &NSNotification) {
            if self.ivars().active_tab.get() == NavTab::Submit
                && self.ivars().dev_subtab.get() == DevSubTab::SubmitNew
            {
                let _ = self.capture_submit_draft();
            }
            self.sync_layout_frames();
            // Coalesce rapid live-resize frames (~28ms GCD debounce) so dragging the window
            // doesn't rebuild the entire AppKit view tree 60 times/sec.
            let next_gen = self.ivars().resize_gen.get().wrapping_add(1);
            self.ivars().resize_gen.set(next_gen);
            if let Ok(when) = DispatchTime::try_from(Duration::from_millis(28)) {
                let _ = DispatchQueue::main().after(when, move || {
                    ACTIVE_CONTROLLER.with(|cell| {
                        if let Some(ref ctrl) = *cell.borrow()
                            && ctrl.ivars().resize_gen.get() == next_gen
                        {
                            ctrl.rebuild_ui();
                        }
                    });
                });
            } else {
                self.rebuild_ui();
            }
        }

        #[unsafe(method(windowDidEndLiveResize:))]
        fn window_did_end_live_resize(&self, _notification: &NSNotification) {
            self.ivars()
                .resize_gen
                .set(self.ivars().resize_gen.get().wrapping_add(1));
            self.sync_layout_frames();
            self.rebuild_ui();
        }
    }

    unsafe impl NSControlTextEditingDelegate for HubWindowController {
        #[unsafe(method(controlTextDidChange:))]
        fn control_text_did_change(&self, _notification: &NSNotification) {
            self.on_search_changed();
        }
    }

    unsafe impl NSTextFieldDelegate for HubWindowController {}
    unsafe impl NSSearchFieldDelegate for HubWindowController {}

    impl HubWindowController {
        #[unsafe(method(hubSearchChanged:))]
        fn act_search_changed(&self, _sender: Option<&AnyObject>) {
            self.on_search_changed();
        }

        #[unsafe(method(hubSelectNav:))]
        fn act_select_nav(&self, sender: &NSButton) {
            let tab = match sender.tag() {
                0 => NavTab::Featured,
                1 => NavTab::System,
                2 => NavTab::Media,
                3 => NavTab::Developer,
                4 => NavTab::Installed,
                5 => NavTab::Updates,
                6 => NavTab::Submit,
                _ => NavTab::Settings,
            };
            self.switch_tab(tab);
        }

        #[unsafe(method(hubRefreshAll:))]
        fn act_refresh_all(&self, _sender: Option<&AnyObject>) {
            self.refresh_all_async(true);
        }

        #[unsafe(method(hubUpdateAll:))]
        fn act_update_all(&self, _sender: Option<&AnyObject>) {
            self.enqueue_all_updatable();
        }

        #[unsafe(method(hubPrimaryAppAction:))]
        fn act_primary_app(&self, sender: &NSButton) {
            let Some(spec) = self.app_by_tag(sender.tag()) else {
                return;
            };
            let lang = self.ivars().lang.get();
            let local = self.ivars().local_apps.borrow().get(&spec.id).cloned();
            let remote = self.ivars().remote_apps.borrow().get(&spec.id).cloned();
            let status =
                evaluate_app_status(local.as_ref(), remote.as_ref(), &spec.fallback_version);

            match status {
                AppStatus::NotInstalled | AppStatus::UpdateAvailable { .. } => {
                    if spec.supports_verified_direct_install() {
                        self.start_install_or_upgrade(spec);
                    } else {
                        let url = remote
                            .as_ref()
                            .filter(|r| !r.dmg_url.is_empty())
                            .map(|r| r.dmg_url.as_str())
                            .unwrap_or(&spec.website_url);
                        let _ = open_external_url(url);
                        self.show_toast(
                            &match lang {
                                Lang::Zh => format!("已打开 {} 下载页面", spec.name),
                                Lang::En => format!("Opened download page for {}", spec.name),
                            },
                            ToastTone::Info,
                        );
                    }
                }
                AppStatus::UpToDate => {
                    if let Some(loc) = local {
                        self.launch_local_app(&spec.name, &loc.path);
                    }
                }
            }
        }

        #[unsafe(method(hubOpenAppMenu:))]
        fn act_open_app_more_menu(&self, sender: &NSButton) {
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            let tag = sender.tag();
            let Some(spec) = self.app_by_tag(tag) else {
                return;
            };
            let lang = self.ivars().lang.get();
            let local = self.ivars().local_apps.borrow().get(&spec.id).cloned();
            let remote = self.ivars().remote_apps.borrow().get(&spec.id).cloned();
            let status =
                evaluate_app_status(local.as_ref(), remote.as_ref(), &spec.fallback_version);

            let menu = NSMenu::new(mtm);
            let target: &AnyObject = self;

            let add_item = |title: &str, sym: &str, sel: objc2::runtime::Sel| {
                unsafe {
                    let item = NSMenuItem::initWithTitle_action_keyEquivalent(
                        NSMenuItem::alloc(mtm),
                        &NSString::from_str(title),
                        Some(sel),
                        &NSString::from_str(""),
                    );
                    item.setTag(tag);
                    item.setTarget(Some(target));
                    if let Some(img) = sf_symbol(sym, 13.0, false) {
                        item.setImage(Some(&img));
                    }
                    menu.addItem(&item);
                }
            };

            if matches!(status, AppStatus::UpdateAvailable { .. }) {
                add_item(
                    lang.pick("打开当前版本", "Open Current Version"),
                    "arrow.up.forward.app",
                    objc2::sel!(hubMenuOpenApp:),
                );
            }

            add_item(
                lang.pick("查看更新日志…", "Release Notes…"),
                "doc.text",
                objc2::sel!(hubMenuShowNotes:),
            );
            add_item(
                lang.pick("访问官网详情 ↗", "Open Website ↗"),
                "safari",
                objc2::sel!(hubMenuOpenWebsite:),
            );

            if local.is_some() {
                menu.addItem(&NSMenuItem::separatorItem(mtm));
                add_item(
                    lang.pick("在访达中显示", "Reveal in Finder"),
                    "folder",
                    objc2::sel!(hubMenuRevealApp:),
                );
                add_item(
                    lang.pick("检查启动状态与隔离…", "Check Launch & Quarantine…"),
                    "stethoscope",
                    objc2::sel!(hubMenuDiagnoseApp:),
                );
                add_item(
                    lang.pick("重新安装…", "Reinstall App…"),
                    "arrow.clockwise",
                    objc2::sel!(hubMenuReinstallApp:),
                );

                // Audited, SHA-256-pinned helper scripts (always require explicit risk confirmation + source preview)
                if !spec.audited_scripts.is_empty() {
                    menu.addItem(&NSMenuItem::separatorItem(mtm));
                    for (s_idx, script) in spec.audited_scripts.iter().enumerate() {
                        let encoded_tag = (tag << 16) | (s_idx as isize);
                        let title = match lang {
                            Lang::Zh => format!("运行审核脚本：{}…", script.title(lang)),
                            Lang::En => format!("Run Audited Script: {}…", script.title(lang)),
                        };
                        unsafe {
                            let item = NSMenuItem::initWithTitle_action_keyEquivalent(
                                NSMenuItem::alloc(mtm),
                                &NSString::from_str(&title),
                                Some(objc2::sel!(hubMenuRunAuditedScript:)),
                                &NSString::from_str(""),
                            );
                            item.setTag(encoded_tag);
                            item.setTarget(Some(target));
                            if let Some(img) = sf_symbol("terminal", 13.0, false) {
                                item.setImage(Some(&img));
                            }
                            menu.addItem(&item);
                        }
                    }
                }

                menu.addItem(&NSMenuItem::separatorItem(mtm));
                add_item(
                    lang.pick("卸载应用…", "Uninstall App…"),
                    "trash",
                    objc2::sel!(hubMenuUninstallApp:),
                );
            }

            popup_menu_inside_window(&menu, sender, &self.ivars().window);
        }

        #[unsafe(method(hubMenuOpenApp:))]
        fn act_menu_open_app(&self, sender: &NSMenuItem) {
            if let Some(spec) = self.app_by_tag(sender.tag())
                && let Some(loc) = self.ivars().local_apps.borrow().get(&spec.id).cloned()
            {
                self.launch_local_app(&spec.name, &loc.path);
            }
        }

        #[unsafe(method(hubMenuShowNotes:))]
        fn act_menu_show_notes(&self, sender: &NSMenuItem) {
            if let Some(spec) = self.app_by_tag(sender.tag()) {
                self.show_release_notes_for(&spec);
            }
        }

        #[unsafe(method(hubMenuOpenWebsite:))]
        fn act_menu_open_website(&self, sender: &NSMenuItem) {
            if let Some(spec) = self.app_by_tag(sender.tag()) {
                let lang = self.ivars().lang.get();
                let _ = open_external_url(&spec.website_url);
                self.show_toast(
                    &match lang {
                        Lang::Zh => format!("已在浏览器打开 {} 详情页", spec.name),
                        Lang::En => format!("Opened {} webpage in browser", spec.name),
                    },
                    ToastTone::Info,
                );
            }
        }

        #[unsafe(method(hubMenuDiagnoseApp:))]
        fn act_menu_diagnose_app(&self, sender: &NSMenuItem) {
            let lang = self.ivars().lang.get();
            let Some(spec) = self.app_by_tag(sender.tag()) else {
                return;
            };
            let Some(local) = self.ivars().local_apps.borrow().get(&spec.id).cloned() else {
                return;
            };
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };

            let quarantined = has_quarantine_flag(&local.path);
            let sig_ok = verify_codesign_integrity(&local.path);
            let cmd = quarantine_fix_command(&local.path);

            if !quarantined && sig_ok {
                self.show_toast(
                    &match lang {
                        Lang::Zh => format!("✓ {} 签名完整且无隔离标记，可正常打开", spec.name),
                        Lang::En => format!(
                            "✓ {} signature is valid with no quarantine flag",
                            spec.name
                        ),
                    },
                    ToastTone::Success,
                );
                return;
            }

            if quarantined {
                let body = match lang {
                    Lang::Zh => format!(
                        "检测到 {} 带有 macOS 下载隔离标记（com.apple.quarantine），直接打开可能触发「Apple 无法验证恶意软件」拦截弹窗。\n\n修复命令：\n{cmd}",
                        local.path.display()
                    ),
                    Lang::En => format!(
                        "{} carries macOS com.apple.quarantine and may be blocked on launch.\n\nFix command:\n{cmd}",
                        local.path.display()
                    ),
                };
                match three_way_alert(
                    &match lang {
                        Lang::Zh => format!("修复「{}」无法打开", spec.name),
                        Lang::En => format!("Fix Launch Issue for {}", spec.name),
                    },
                    &body,
                    lang.pick("立即解除隔离标记", "Clear Quarantine Flag"),
                    lang.pick("复制修复命令", "Copy Fix Command"),
                    lang.pick("取消", "Cancel"),
                    NSAlertStyle::Warning,
                    mtm,
                ) {
                    ThreeWayChoice::First => {
                        match clear_quarantine_flag(&local.path) {
                            Ok(()) => {
                                self.rescan_local_state();
                                self.run_health_scan_async(false);
                                self.rebuild_ui();
                                self.show_toast(
                                    &match lang {
                                        Lang::Zh => {
                                            format!("已解除 {} 的隔离标记，现在可正常打开", spec.name)
                                        }
                                        Lang::En => format!(
                                            "Cleared quarantine flag for {}; ready to open",
                                            spec.name
                                        ),
                                    },
                                    ToastTone::Success,
                                );
                            }
                            Err(err) => {
                                let _ = copy_text_to_pasteboard(&cmd);
                                show_alert(
                                    lang.pick("需在终端执行修复", "Run Fix in Terminal"),
                                    &format!(
                                        "{err}\n\n{}\n{cmd}",
                                        lang.pick(
                                            "已自动将修复命令复制到剪贴板：",
                                            "The fix command has been copied to clipboard:"
                                        )
                                    ),
                                    NSAlertStyle::Warning,
                                    lang.pick("好", "OK"),
                                    mtm,
                                );
                            }
                        }
                    }
                    ThreeWayChoice::Second => {
                        let _ = copy_text_to_pasteboard(&cmd);
                        self.show_toast(
                            lang.pick(
                                "已复制 xattr 隔离修复命令到剪贴板",
                                "Copied xattr fix command to clipboard",
                            ),
                            ToastTone::Success,
                        );
                    }
                    ThreeWayChoice::Cancel => {}
                }
            } else {
                let reinstall = confirm_alert(
                    &match lang {
                        Lang::Zh => format!("{} 代码签名完整性异常", spec.name),
                        Lang::En => format!("{} Code Signature Invalid", spec.name),
                    },
                    &match lang {
                        Lang::Zh => format!(
                            "{} 未通过 codesign 严格校验，文件可能已损坏或被修改。建议通过 MistHub 重新下载并校验覆盖安装。",
                            local.path.display()
                        ),
                        Lang::En => format!(
                            "{} failed strict codesign verification. Reinstalling via MistHub will restore a verified copy.",
                            local.path.display()
                        ),
                    },
                    lang.pick("重新安装", "Reinstall"),
                    lang.pick("稍后", "Later"),
                    NSAlertStyle::Warning,
                    mtm,
                );
                if reinstall {
                    self.start_install_or_upgrade(spec);
                }
            }
        }

        #[unsafe(method(hubMenuRevealApp:))]
        fn act_menu_reveal_app(&self, sender: &NSMenuItem) {
            if let Some(spec) = self.app_by_tag(sender.tag()) {
                let lang = self.ivars().lang.get();
                if let Some(loc) = self.ivars().local_apps.borrow().get(&spec.id)
                    && reveal_in_finder(&loc.path)
                {
                    self.show_toast(
                        &match lang {
                            Lang::Zh => format!("已在访达中定位 {}", spec.app_bundle_name),
                            Lang::En => {
                                format!("Revealed {} in Finder", spec.app_bundle_name)
                            }
                        },
                        ToastTone::Info,
                    );
                }
            }
        }

        #[unsafe(method(hubMenuReinstallApp:))]
        fn act_menu_reinstall_app(&self, sender: &NSMenuItem) {
            if let Some(spec) = self.app_by_tag(sender.tag()) {
                self.confirm_and_reinstall(spec);
            }
        }

        #[unsafe(method(hubMenuUninstallApp:))]
        fn act_menu_uninstall_app(&self, sender: &NSMenuItem) {
            if let Some(spec) = self.app_by_tag(sender.tag()) {
                self.confirm_and_uninstall(spec);
            }
        }

        #[unsafe(method(hubCancelTask:))]
        fn act_cancel_task(&self, sender: &NSButton) {
            let Some(spec) = self.app_by_tag(sender.tag()) else {
                return;
            };
            if let Some(task) = self.ivars().active_tasks.borrow().get(&spec.id) {
                task.cancelled.store(true, Ordering::SeqCst);
            }
            self.ivars()
                .queued_installs
                .borrow_mut()
                .retain(|id| id != &spec.id);
        }

        // --- App Detail Navigation & Quick Links ---
        #[unsafe(method(hubOpenAppDetail:))]
        fn act_open_app_detail(&self, sender: &NSButton) {
            let Some(spec) = self.app_by_tag(sender.tag()) else {
                return;
            };
            *self.ivars().lightbox_screenshot.borrow_mut() = None;
            *self.ivars().selected_detail_app_id.borrow_mut() = Some(spec.id.clone());
            evict_screenshots_except(Some(&spec.id));
            self.prefetch_detail_screenshots_async(&spec);
            self.rebuild_ui();
        }

        #[unsafe(method(hubCloseAppDetail:))]
        fn act_close_app_detail(&self, _sender: Option<&AnyObject>) {
            *self.ivars().lightbox_screenshot.borrow_mut() = None;
            *self.ivars().selected_detail_app_id.borrow_mut() = None;
            evict_screenshots_except(None);
            self.rebuild_ui();
        }

        #[unsafe(method(hubOpenScreenshot:))]
        fn act_open_screenshot(&self, sender: &NSButton) {
            let encoded = sender.tag();
            let app_tag = encoded >> 16;
            let shot_idx = (encoded & 0xFFFF) as usize;
            let Some(spec) = self.app_by_tag(app_tag) else {
                return;
            };
            if shot_idx >= spec.screenshots.len() {
                return;
            }
            *self.ivars().lightbox_screenshot.borrow_mut() = Some((spec.id.clone(), shot_idx));
            self.prefetch_detail_screenshots_async(&spec);
            self.rebuild_ui();
        }

        #[unsafe(method(hubCarouselPrev:))]
        fn act_carousel_prev(&self, _sender: Option<&AnyObject>) {
            self.animate_carousel_by(-1.0);
        }

        #[unsafe(method(hubCarouselNext:))]
        fn act_carousel_next(&self, _sender: Option<&AnyObject>) {
            self.animate_carousel_by(1.0);
        }

        #[unsafe(method(hubLightboxClose:))]
        fn act_lightbox_close(&self, _sender: Option<&AnyObject>) {
            *self.ivars().lightbox_screenshot.borrow_mut() = None;
            self.rebuild_ui();
        }

        #[unsafe(method(hubLightboxPrev:))]
        fn act_lightbox_prev(&self, _sender: Option<&AnyObject>) {
            self.animate_gallery_by(-1);
        }

        #[unsafe(method(hubLightboxNext:))]
        fn act_lightbox_next(&self, _sender: Option<&AnyObject>) {
            self.animate_gallery_by(1);
        }

        #[unsafe(method(hubOpenAppRepo:))]
        fn act_open_app_repo(&self, sender: &NSButton) {
            if let Some(spec) = self.app_by_tag(sender.tag()) {
                let _ = open_external_url(&spec.repo_url);
            }
        }

        #[unsafe(method(hubOpenAppIssues:))]
        fn act_open_app_issues(&self, sender: &NSButton) {
            if let Some(spec) = self.app_by_tag(sender.tag()) {
                let _ = open_external_url(&spec.issues_url);
            }
        }

        #[unsafe(method(hubOpenAppWebsiteBtn:))]
        fn act_open_app_website_btn(&self, sender: &NSButton) {
            if let Some(spec) = self.app_by_tag(sender.tag()) {
                let _ = open_external_url(&spec.website_url);
            }
        }

        #[unsafe(method(hubOpenAppNotesBtn:))]
        fn act_open_app_notes_btn(&self, sender: &NSButton) {
            if let Some(spec) = self.app_by_tag(sender.tag()) {
                self.show_release_notes_for(&spec);
            }
        }

        #[unsafe(method(hubRunDetailAuditedScript:))]
        fn act_run_detail_audited_script(&self, sender: &NSButton) {
            self.trigger_audited_script(sender.tag());
        }

        // --- Audited Helper Script Execution (SHA-256 Verified + Risk Warning + Source Preview) ---
        #[unsafe(method(hubMenuRunAuditedScript:))]
        fn act_menu_run_audited_script(&self, sender: &NSMenuItem) {
            self.trigger_audited_script(sender.tag());
        }

        // --- Sidebar Bottom-Left Click & Developer Sub-Tabs ---
        #[unsafe(method(hubClickSidebarFooter:))]
        fn act_click_sidebar_footer(&self, _sender: Option<&AnyObject>) {
            if self.ivars().github_session.borrow().is_some() {
                self.ivars().dev_subtab.set(DevSubTab::MyApps);
                self.switch_tab(NavTab::Submit);
            } else {
                self.switch_tab(NavTab::Settings);
            }
        }

        #[unsafe(method(hubSelectDevSubTab:))]
        fn act_select_dev_subtab(&self, sender: &NSButton) {
            if self.ivars().dev_subtab.get() == DevSubTab::SubmitNew {
                let _ = self.capture_submit_draft();
            }
            let next = match sender.tag() {
                0 => DevSubTab::MyApps,
                1 => DevSubTab::SubmitNew,
                _ => DevSubTab::Guidelines,
            };
            self.ivars().dev_subtab.set(next);
            self.rebuild_ui();
        }

        #[unsafe(method(hubGoDevSubmitNew:))]
        fn act_go_dev_submit_new(&self, _sender: Option<&AnyObject>) {
            self.ivars().dev_subtab.set(DevSubTab::SubmitNew);
            self.switch_tab(NavTab::Submit);
        }

        // --- Developer GitHub OAuth & Submission Actions ---
        #[unsafe(method(hubStartGitHubLogin:))]
        fn act_start_github_login(&self, _sender: Option<&AnyObject>) {
            self.start_github_device_login();
        }

        #[unsafe(method(hubCancelGitHubLogin:))]
        fn act_cancel_github_login(&self, _sender: Option<&AnyObject>) {
            let lang = self.ivars().lang.get();
            if let GitHubAuthFlow::AwaitingApproval { ref cancelled, .. } =
                *self.ivars().github_auth_flow.borrow()
            {
                cancelled.store(true, Ordering::SeqCst);
            }
            *self.ivars().github_auth_flow.borrow_mut() = GitHubAuthFlow::Idle;
            self.rebuild_ui();
            self.show_toast(
                lang.pick("已取消 GitHub 登录授权", "Cancelled GitHub sign-in"),
                ToastTone::Info,
            );
        }

        #[unsafe(method(hubCopyDeviceCode:))]
        fn act_copy_device_code(&self, _sender: Option<&AnyObject>) {
            let lang = self.ivars().lang.get();
            let code = match *self.ivars().github_auth_flow.borrow() {
                GitHubAuthFlow::AwaitingApproval { ref code, .. } => Some(code.user_code.clone()),
                _ => None,
            };
            if let Some(uc) = code {
                let _ = copy_text_to_pasteboard(&uc);
                self.set_feedback_confirmed(
                    "copy_device_code",
                    Some(lang.pick("✓ 已复制", "✓ Copied").to_string()),
                    1250,
                );
                self.show_toast(
                    &match lang {
                        Lang::Zh => format!("已复制授权码 {uc}，请在浏览器粘贴授权"),
                        Lang::En => format!("Copied code {uc} to clipboard"),
                    },
                    ToastTone::Success,
                );
            }
        }

        #[unsafe(method(hubOpenDeviceVerifyUrl:))]
        fn act_open_device_verify_url(&self, _sender: Option<&AnyObject>) {
            let url = match *self.ivars().github_auth_flow.borrow() {
                GitHubAuthFlow::AwaitingApproval { ref code, .. } => {
                    Some(code.verification_uri.clone())
                }
                _ => None,
            };
            if let Some(u) = url {
                let _ = open_external_url(&u);
            }
        }

        #[unsafe(method(hubRefreshGitHubData:))]
        fn act_refresh_github_data(&self, _sender: Option<&AnyObject>) {
            self.refresh_github_profile_and_repos_async(true);
        }

        #[unsafe(method(hubSignOutGitHub:))]
        fn act_sign_out_github(&self, _sender: Option<&AnyObject>) {
            let lang = self.ivars().lang.get();
            if let Some(prev) = self.ivars().github_session.borrow().as_ref() {
                invalidate_github_avatar_cache(&prev.login);
            }
            clear_github_session();
            *self.ivars().github_session.borrow_mut() = None;
            self.ivars().github_repos.borrow_mut().clear();
            self.ivars().github_loading_repos.set(false);
            self.ivars().selected_repo_idx.set(None);
            *self.ivars().last_release_probe.borrow_mut() = None;
            self.ivars().submit_draft.borrow_mut().github_handle.clear();
            self.rebuild_ui();
            self.show_toast(
                lang.pick(
                    "已退出 GitHub 开发者登录（普通下载与更新功能不受影响）",
                    "Signed out of GitHub (downloads & updates still work normally)",
                ),
                ToastTone::Info,
            );
        }

        #[unsafe(method(hubPickLocalAppBundle:))]
        fn act_pick_local_app_bundle(&self, _sender: Option<&AnyObject>) {
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            let lang = self.ivars().lang.get();
            let panel = NSOpenPanel::openPanel(mtm);
            panel.setCanChooseFiles(true);
            panel.setCanChooseDirectories(false);
            panel.setAllowsMultipleSelection(false);
            panel.setTreatsFilePackagesAsDirectories(false);
            panel.setPrompt(Some(&NSString::from_str(lang.pick("读取 .app", "Inspect .app"))));
            panel.setMessage(Some(&NSString::from_str(lang.pick(
                "选择一个已打包的 macOS .app 应用包，自动读取精准的 Bundle ID 与应用名称",
                "Choose a built macOS .app bundle to auto-read its exact Bundle ID and name",
            ))));
            let apps_dir = NSURL::fileURLWithPath(&NSString::from_str("/Applications"));
            panel.setDirectoryURL(Some(&apps_dir));

            let panel_for_cb = panel.clone();
            let handler = RcBlock::new(move |resp: NSModalResponse| {
                if resp != NSModalResponseOK {
                    return;
                }
                let Some(path) = panel_for_cb
                    .URL()
                    .and_then(|u| u.path())
                    .map(|p| PathBuf::from(p.to_string()))
                else {
                    return;
                };
                ACTIVE_CONTROLLER.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow() {
                        ctrl.apply_inspected_local_app_bundle(&path);
                    }
                });
            });
            panel.beginSheetModalForWindow_completionHandler(&self.ivars().window, &handler);
        }

        #[unsafe(method(hubOpenRepoPicker:))]
        fn act_open_repo_picker(&self, sender: &NSButton) {
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            let lang = self.ivars().lang.get();
            let repos = self.ivars().github_repos.borrow().clone();
            let is_loading = self.ivars().github_loading_repos.get();
            let selected = self.ivars().selected_repo_idx.get();

            let menu = NSMenu::new(mtm);
            menu.setAutoenablesItems(false);
            let target: &AnyObject = self;

            let placeholder_item = if is_loading {
                lang.pick("正在同步公开仓库…", "Loading repositories…")
            } else if repos.is_empty() {
                lang.pick("暂无公开仓库（可手动填写）", "No public repos (fill manually)")
            } else {
                lang.pick("选择公开仓库自动填充…", "Select a repository…")
            };
            unsafe {
                let first = NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &NSString::from_str(placeholder_item),
                    Some(objc2::sel!(hubPickGitHubRepo:)),
                    &NSString::from_str(""),
                );
                first.setTag(0);
                first.setTarget(Some(target));
                if selected.is_none() {
                    first.setState(NSControlStateValueOn);
                }
                menu.addItem(&first);
            }

            if !repos.is_empty() {
                menu.addItem(&NSMenuItem::separatorItem(mtm));
            }

            // Cap visible entries to 16 so the popup never overflows vertically even at min window height.
            let max_items = 16usize;
            let catalog = self.ivars().catalog.borrow();
            for (idx, r) in repos.iter().take(max_items).enumerate() {
                let norm = normalize_repo_identity(&r.html_url);
                let listed = catalog
                    .iter()
                    .any(|s| normalize_repo_identity(&s.repo_url) == norm);
                let lang_tag = if r.is_rust() {
                    "[Rust] "
                } else if !r.language.is_empty() {
                    "[其他] "
                } else {
                    ""
                };
                let listed_tag = if listed {
                    lang.pick(" · 已上架", " · Listed")
                } else {
                    ""
                };
                let star_tag = if r.stargazers_count > 0 {
                    format!(" ★{}", r.stargazers_count)
                } else {
                    String::new()
                };
                let mut short_name = r.full_name.clone();
                if short_name.chars().count() > 30 {
                    short_name = short_name.chars().take(29).collect::<String>() + "…";
                }
                let item_title = format!("{lang_tag}{short_name}{star_tag}{listed_tag}");
                unsafe {
                    let item = NSMenuItem::initWithTitle_action_keyEquivalent(
                        NSMenuItem::alloc(mtm),
                        &NSString::from_str(&item_title),
                        Some(objc2::sel!(hubPickGitHubRepo:)),
                        &NSString::from_str(""),
                    );
                    item.setTag((idx + 1) as isize);
                    item.setTarget(Some(target));
                    if selected == Some(idx) {
                        item.setState(NSControlStateValueOn);
                    }
                    menu.addItem(&item);
                }
            }
            if repos.len() > max_items {
                menu.addItem(&NSMenuItem::separatorItem(mtm));
                let extra = repos.len() - max_items;
                let more_lbl = match lang {
                    Lang::Zh => format!("另有 {extra} 个仓库可在下方直接填写链接"),
                    Lang::En => format!("{extra} more repos — paste URL below"),
                };
                unsafe {
                    let hint = NSMenuItem::initWithTitle_action_keyEquivalent(
                        NSMenuItem::alloc(mtm),
                        &NSString::from_str(&more_lbl),
                        None,
                        &NSString::from_str(""),
                    );
                    hint.setEnabled(false);
                    menu.addItem(&hint);
                }
            }

            popup_menu_inside_window(&menu, sender, &self.ivars().window);
        }

        #[unsafe(method(hubPickGitHubRepo:))]
        fn act_pick_github_repo(&self, sender: &NSMenuItem) {
            let lang = self.ivars().lang.get();
            let sel = sender.tag();
            if sel <= 0 {
                self.ivars().selected_repo_idx.set(None);
                self.rebuild_ui();
                return;
            }
            let repo_idx = (sel - 1) as usize;
            let Some(repo) = self.ivars().github_repos.borrow().get(repo_idx).cloned() else {
                return;
            };
            let Some(session) = self.ivars().github_session.borrow().clone() else {
                return;
            };

            // Check if this repo is already listed in the registry
            let repo_norm = normalize_repo_identity(&repo.html_url);
            let already_listed = self
                .ivars()
                .catalog
                .borrow()
                .iter()
                .find(|spec| normalize_repo_identity(&spec.repo_url) == repo_norm)
                .map(|s| s.name.clone());
            if let Some(existing_name) = already_listed {
                self.ivars().selected_repo_idx.set(None);
                self.rebuild_ui();
                self.show_toast(
                    &match lang {
                        Lang::Zh => format!(
                            "仓库 {} 已上架为「{existing_name}」，无需重复提交；可在「我的作品」直接编辑",
                            repo.full_name
                        ),
                        Lang::En => format!(
                            "{} is already listed as {existing_name}; edit it under My Apps",
                            repo.full_name
                        ),
                    },
                    ToastTone::Warning,
                );
                return;
            }

            let mut draft = self.capture_submit_draft();
            draft.mode = SubmissionMode::GithubReleases;
            draft.name = repo.suggested_app_name();
            draft.id.clear();
            draft.author = if repo.owner.eq_ignore_ascii_case(&session.login) {
                session.display_name().to_string()
            } else {
                repo.owner.clone()
            };
            draft.github_handle = session.login.clone();
            draft.bundle_id = repo.suggested_bundle_id();
            draft.repo_url = repo.html_url.clone();
            if !repo.description.is_empty() {
                draft.tagline = repo.description.clone();
            }
            if repo.is_rust() && draft.rust_stack.trim().is_empty() {
                draft.rust_stack = "Rust · macOS Native".to_string();
            }
            *self.ivars().submit_draft.borrow_mut() = draft;
            self.ivars().selected_repo_idx.set(Some(repo_idx));
            *self.ivars().last_release_probe.borrow_mut() = Some(
                match lang {
                    Lang::Zh => format!("正在探测 {} 的最新 GitHub Release…", repo.full_name),
                    Lang::En => format!("Probing latest GitHub Release for {}…", repo.full_name),
                },
            );
            self.rebuild_ui();

            let full_name = repo.full_name.clone();
            let app_name = repo.suggested_app_name();
            let token = session.access_token.clone();

            std::thread::spawn(move || {
                let probe = fetch_latest_release_probe(&token, &full_name);
                DispatchQueue::main().exec_async(move || {
                    ACTIVE_CONTROLLER.with(|cell| {
                        if let Some(ref ctrl) = *cell.borrow() {
                            let lang = ctrl.ivars().lang.get();
                            let (status_line, tone) = match probe {
                                Some(p) => match (&p.asset_name, lang) {
                                    (Some(asset), Lang::Zh) => (
                                        format!(
                                            "✓ 已自动填充 {app_name} · 检测到最新 Release v{}（{asset}）",
                                            p.version
                                        ),
                                        ToastTone::Success,
                                    ),
                                    (Some(asset), Lang::En) => (
                                        format!(
                                            "✓ Filled {app_name} · Found latest Release v{} ({asset})",
                                            p.version
                                        ),
                                        ToastTone::Success,
                                    ),
                                    (None, Lang::Zh) => (
                                        format!(
                                            "✓ 已自动填充 {app_name} · 检测到 Release v{}（暂未见 .dmg/.zip 资产）",
                                            p.version
                                        ),
                                        ToastTone::Info,
                                    ),
                                    (None, Lang::En) => (
                                        format!(
                                            "✓ Filled {app_name} · Found Release v{} (no .dmg/.zip asset yet)",
                                            p.version
                                        ),
                                        ToastTone::Info,
                                    ),
                                },
                                None => (
                                    match lang {
                                        Lang::Zh => format!(
                                            "✓ 已自动填充 {app_name} 的仓库信息（暂未检测到正式 Release）"
                                        ),
                                        Lang::En => format!(
                                            "✓ Auto-filled {app_name} from GitHub (no published Release yet)"
                                        ),
                                    },
                                    ToastTone::Info,
                                ),
                            };
                            *ctrl.ivars().last_release_probe.borrow_mut() =
                                Some(status_line.clone());
                            if ctrl.ivars().active_tab.get() == NavTab::Submit
                                && ctrl.ivars().dev_subtab.get() == DevSubTab::SubmitNew
                            {
                                ctrl.rebuild_ui();
                            }
                            ctrl.show_toast(&status_line, tone);
                        }
                    });
                });
            });
        }

        #[unsafe(method(hubOpenCategoryPicker:))]
        fn act_open_category_picker(&self, sender: &NSButton) {
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            let lang = self.ivars().lang.get();
            let current = self.ivars().submit_draft.borrow().category;
            let menu = NSMenu::new(mtm);
            let target: &AnyObject = self;
            let items = [
                (0isize, AppCategory::System, lang.pick("系统工具", "System")),
                (1isize, AppCategory::Media, lang.pick("媒体影像", "Media")),
                (2isize, AppCategory::Developer, lang.pick("编程开发", "Developer")),
            ];
            for (tag, cat, title) in items {
                unsafe {
                    let item = NSMenuItem::initWithTitle_action_keyEquivalent(
                        NSMenuItem::alloc(mtm),
                        &NSString::from_str(title),
                        Some(objc2::sel!(hubPickSubmitCategory:)),
                        &NSString::from_str(""),
                    );
                    item.setTag(tag);
                    item.setTarget(Some(target));
                    if cat == current {
                        item.setState(NSControlStateValueOn);
                    }
                    menu.addItem(&item);
                }
            }
            popup_menu_inside_window(&menu, sender, &self.ivars().window);
        }

        #[unsafe(method(hubPickSubmitCategory:))]
        fn act_pick_submit_category(&self, sender: &NSMenuItem) {
            let mut draft = self.capture_submit_draft();
            draft.category = match sender.tag() {
                0 => AppCategory::System,
                1 => AppCategory::Media,
                _ => AppCategory::Developer,
            };
            *self.ivars().submit_draft.borrow_mut() = draft;
            self.rebuild_ui();
        }

        #[unsafe(method(hubOpenModePicker:))]
        fn act_open_mode_picker(&self, sender: &NSButton) {
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            let lang = self.ivars().lang.get();
            let current = self.ivars().submit_draft.borrow().mode;
            let menu = NSMenu::new(mtm);
            let target: &AnyObject = self;
            let items = [
                (
                    0isize,
                    SubmissionMode::GithubReleases,
                    lang.pick("GitHub 自动追踪（推荐）", "GitHub Auto-Sync (Recommended)"),
                ),
                (
                    1isize,
                    SubmissionMode::Ed25519Manifest,
                    lang.pick("Ed25519 签名清单 (latest.json)", "Ed25519 Signed Manifest"),
                ),
                (
                    2isize,
                    SubmissionMode::VerifiedArchive,
                    lang.pick("单版本固定安装包 (.dmg / .zip)", "Fixed Archive (.dmg / .zip)"),
                ),
            ];
            for (tag, mode, title) in items {
                unsafe {
                    let item = NSMenuItem::initWithTitle_action_keyEquivalent(
                        NSMenuItem::alloc(mtm),
                        &NSString::from_str(title),
                        Some(objc2::sel!(hubPickSubmitMode:)),
                        &NSString::from_str(""),
                    );
                    item.setTag(tag);
                    item.setTarget(Some(target));
                    if mode == current {
                        item.setState(NSControlStateValueOn);
                    }
                    menu.addItem(&item);
                }
            }
            popup_menu_inside_window(&menu, sender, &self.ivars().window);
        }

        #[unsafe(method(hubPickSubmitMode:))]
        fn act_pick_submit_mode(&self, sender: &NSMenuItem) {
            let mut draft = self.capture_submit_draft();
            draft.mode = match sender.tag() {
                0 => SubmissionMode::GithubReleases,
                1 => SubmissionMode::Ed25519Manifest,
                _ => SubmissionMode::VerifiedArchive,
            };
            *self.ivars().submit_draft.borrow_mut() = draft;
            self.rebuild_ui();
        }

        #[unsafe(method(hubEditListedManifest:))]
        fn act_edit_listed_manifest(&self, sender: &NSButton) {
            let lang = self.ivars().lang.get();
            if let Some(spec) = self.app_by_tag(sender.tag()) {
                let url = spec.github_edit_manifest_url();
                let _ = open_external_url(&url);
                let msg = match lang {
                    Lang::Zh => format!(
                        "已打开 apps/{}.json 编辑页（提 PR 时 CI 将校验维护者权限）",
                        spec.id
                    ),
                    Lang::En => format!(
                        "Opened apps/{}.json editor (CI verifies maintainer ownership on PR)",
                        spec.id
                    ),
                };
                self.show_toast(&msg, ToastTone::Info);
            }
        }

        #[unsafe(method(hubDelistListedApp:))]
        fn act_delist_listed_app(&self, sender: &NSButton) {
            let lang = self.ivars().lang.get();
            if let Some(spec) = self.app_by_tag(sender.tag()) {
                let url = spec.github_delist_issue_url();
                let _ = open_external_url(&url);
                let msg = match lang {
                    Lang::Zh => format!("已打开 {} 的预填下架申请单", spec.name),
                    Lang::En => format!("Opened pre-filled delist request for {}", spec.name),
                };
                self.show_toast(&msg, ToastTone::Info);
            }
        }

        #[unsafe(method(hubCopySubmissionTemplate:))]
        fn act_copy_submission_template(&self, _sender: Option<&AnyObject>) {
            let draft = self.capture_submit_draft();
            let lang = self.ivars().lang.get();
            if let Err(dup) = draft.check_duplicates(&self.ivars().catalog.borrow(), lang) {
                if let Some(mtm) = MainThreadMarker::new() {
                    show_alert(
                        lang.pick("检测到重复上架", "Duplicate App Detected"),
                        &dup,
                        NSAlertStyle::Warning,
                        lang.pick("知道了", "OK"),
                        mtm,
                    );
                }
                return;
            }
            let json_str = draft.to_manifest_json();
            let ok = copy_text_to_pasteboard(&json_str);
            if ok {
                self.set_feedback_confirmed(
                    "copy_submission",
                    Some(lang.pick("✓ 已复制", "✓ Copied").to_string()),
                    1250,
                );
            }
            self.show_toast(
                if ok {
                    lang.pick(
                        "已根据当前表单生成并复制标准 JSON 清单",
                        "Generated & copied manifest JSON from current form",
                    )
                } else {
                    lang.pick("写入剪贴板失败", "Failed to copy manifest JSON")
                },
                if ok {
                    ToastTone::Success
                } else {
                    ToastTone::Warning
                },
            );
        }

        #[unsafe(method(hubSubmitViaIssue:))]
        fn act_submit_via_issue(&self, _sender: Option<&AnyObject>) {
            let lang = self.ivars().lang.get();
            if !self.ensure_github_signed_in_for_submit(lang) {
                return;
            }
            let draft = self.capture_submit_draft();
            if let Err(err) = draft.validate(lang) {
                self.show_toast(&err, ToastTone::Warning);
                return;
            }
            if let Err(dup) = draft.check_duplicates(&self.ivars().catalog.borrow(), lang) {
                if let Some(mtm) = MainThreadMarker::new() {
                    show_alert(
                        lang.pick("已阻止重复上架", "Duplicate Submission Blocked"),
                        &dup,
                        NSAlertStyle::Warning,
                        lang.pick("知道了", "OK"),
                        mtm,
                    );
                }
                return;
            }
            let url = draft.build_github_issue_url();
            let _ = open_external_url(&url);
            self.show_toast(
                lang.pick(
                    "已通过 5 维防重校验，正在打开预填上架表单",
                    "Passed 5-way dedupe check; opened pre-filled submission form",
                ),
                ToastTone::Success,
            );
        }

        #[unsafe(method(hubSubmitViaPr:))]
        fn act_submit_via_pr(&self, _sender: Option<&AnyObject>) {
            let lang = self.ivars().lang.get();
            if !self.ensure_github_signed_in_for_submit(lang) {
                return;
            }
            let draft = self.capture_submit_draft();
            if let Err(err) = draft.validate(lang) {
                self.show_toast(&err, ToastTone::Warning);
                return;
            }
            if let Err(dup) = draft.check_duplicates(&self.ivars().catalog.borrow(), lang) {
                if let Some(mtm) = MainThreadMarker::new() {
                    show_alert(
                        lang.pick("已阻止重复上架", "Duplicate Submission Blocked"),
                        &dup,
                        NSAlertStyle::Warning,
                        lang.pick("知道了", "OK"),
                        mtm,
                    );
                }
                return;
            }
            let url = draft.build_github_new_pr_file_url();
            let _ = open_external_url(&url);
            self.show_toast(
                lang.pick(
                    "已通过 5 维防重校验，正在打开 GitHub PR 清单创建页",
                    "Passed 5-way dedupe check; opened GitHub PR file editor",
                ),
                ToastTone::Success,
            );
        }

        #[unsafe(method(hubCopyScriptExample:))]
        fn act_copy_script_example(&self, _sender: Option<&AnyObject>) {
            const TEMPLATE: &str = r##"# 1. 脚本文件路径：app-scripts/<app-id>/setup-helper.sh
#!/bin/sh
set -e
APP_PATH="${MISTHUB_APP_PATH:-/Applications/YourApp.app}"
[ -d "$APP_PATH" ] || { echo "未找到应用：$APP_PATH"; exit 1; }
echo "检测完成：$MISTHUB_APP_ID ($APP_PATH)"

# 2. 在 apps/<app-id>.json 中声明（SHA-256 由注册表 CI 自动锁定）：
# "auditedScripts": [
#   {
#     "id": "setup-helper",
#     "titleZh": "检测运行环境",
#     "titleEn": "Inspect Runtime",
#     "descriptionZh": "说明脚本用途与影响范围（展示在风险确认弹窗中）",
#     "descriptionEn": "Explain what this script does",
#     "scriptPath": "app-scripts/<app-id>/setup-helper.sh"
#   }
# ]
"##;
            let ok = copy_text_to_pasteboard(TEMPLATE);
            let lang = self.ivars().lang.get();
            if ok {
                self.set_feedback_confirmed(
                    "copy_script_tpl",
                    Some(lang.pick("✓ 已复制", "✓ Copied").to_string()),
                    1250,
                );
            }
            self.show_toast(
                if ok {
                    lang.pick(
                        "已复制辅助脚本与 auditedScripts 清单示例",
                        "Copied audited script & manifest JSON template",
                    )
                } else {
                    lang.pick("写入剪贴板失败", "Failed to copy template")
                },
                if ok {
                    ToastTone::Success
                } else {
                    ToastTone::Warning
                },
            );
        }

        #[unsafe(method(hubOpenRegistryRepo:))]
        fn act_open_registry_repo(&self, _sender: Option<&AnyObject>) {
            let lang = self.ivars().lang.get();
            let _ = open_external_url(REGISTRY_REPO_URL);
            self.show_toast(
                lang.pick(
                    "已在浏览器打开 MistRipple/misthub-registry",
                    "Opened MistRipple/misthub-registry in browser",
                ),
                ToastTone::Info,
            );
        }

        #[unsafe(method(hubChangeLang:))]
        fn act_change_lang(&self, sender: &NSButton) {
            let lang = if sender.tag() == 1 {
                Lang::En
            } else {
                Lang::Zh
            };
            self.ivars().lang.set(lang);
            save_language_pref(lang);
            self.sync_search_placeholder();
            self.rebuild_ui();
            self.show_toast(
                lang.pick("已切换为简体中文", "Switched to English"),
                ToastTone::Info,
            );
        }

        #[unsafe(method(hubScanAppHealth:))]
        fn act_scan_app_health(&self, _sender: Option<&AnyObject>) {
            self.run_health_scan_async(true);
        }

        #[unsafe(method(hubRepairAllQuarantine:))]
        fn act_repair_all_quarantine(&self, _sender: Option<&AnyObject>) {
            let lang = self.ivars().lang.get();
            let targets: Vec<AppHealthReport> = self
                .ivars()
                .health_reports
                .borrow()
                .iter()
                .filter(|r| r.has_quarantine)
                .cloned()
                .collect();
            if targets.is_empty() {
                self.show_toast(
                    lang.pick("当前所有已安装应用均无隔离标记", "No quarantined apps found"),
                    ToastTone::Success,
                );
                return;
            }
            let mut fixed = 0usize;
            let mut failed_cmds = Vec::new();
            for item in &targets {
                if clear_quarantine_flag(&item.path).is_ok() {
                    fixed += 1;
                } else {
                    failed_cmds.push(quarantine_fix_command(&item.path));
                }
            }
            self.rescan_local_state();
            self.run_health_scan_async(false);
            if failed_cmds.is_empty() {
                self.show_toast(
                    &match lang {
                        Lang::Zh => format!("已成功解除 {fixed} 款应用的下载隔离标记"),
                        Lang::En => format!("Cleared quarantine flag on {fixed} app(s)"),
                    },
                    ToastTone::Success,
                );
            } else {
                let joined = failed_cmds.join(" && ");
                let _ = copy_text_to_pasteboard(&joined);
                self.show_toast(
                    &match lang {
                        Lang::Zh => format!(
                            "已修复 {fixed} 款，剩余 {} 款需在终端运行（命令已复制）",
                            failed_cmds.len()
                        ),
                        Lang::En => format!(
                            "Fixed {fixed}; copied Terminal fix command for {} remaining app(s)",
                            failed_cmds.len()
                        ),
                    },
                    ToastTone::Warning,
                );
            }
        }

        #[unsafe(method(hubRepairSingleHealth:))]
        fn act_repair_single_health(&self, sender: &NSButton) {
            let lang = self.ivars().lang.get();
            let Ok(idx) = usize::try_from(sender.tag()) else {
                return;
            };
            let Some(rep) = self.ivars().health_reports.borrow().get(idx).cloned() else {
                return;
            };
            if rep.has_quarantine {
                match clear_quarantine_flag(&rep.path) {
                    Ok(()) => {
                        self.rescan_local_state();
                        self.run_health_scan_async(false);
                        self.show_toast(
                            &match lang {
                                Lang::Zh => format!("已解除 {} 的隔离标记", rep.name),
                                Lang::En => format!("Cleared quarantine flag for {}", rep.name),
                            },
                            ToastTone::Success,
                        );
                    }
                    Err(_) => {
                        let cmd = quarantine_fix_command(&rep.path);
                        let _ = copy_text_to_pasteboard(&cmd);
                        self.show_toast(
                            lang.pick(
                                "权限不足，已复制终端修复命令到剪贴板",
                                "Copied Terminal fix command to clipboard",
                            ),
                            ToastTone::Warning,
                        );
                    }
                }
            } else if let Some(spec) = self.find_spec_by_id(&rep.app_id) {
                self.start_install_or_upgrade(spec);
            }
        }

        #[unsafe(method(hubCopySingleFixCmd:))]
        fn act_copy_single_fix_cmd(&self, sender: &NSButton) {
            let lang = self.ivars().lang.get();
            let Ok(idx) = usize::try_from(sender.tag()) else {
                return;
            };
            if let Some(rep) = self.ivars().health_reports.borrow().get(idx).cloned() {
                let cmd = quarantine_fix_command(&rep.path);
                let _ = copy_text_to_pasteboard(&cmd);
                self.set_feedback_confirmed(
                    &format!("copy_fix:{idx}"),
                    Some(lang.pick("✓ 已复制", "✓ Copied").to_string()),
                    1250,
                );
                self.show_toast(
                    &match lang {
                        Lang::Zh => format!("已复制 {} 的隔离修复命令", rep.name),
                        Lang::En => format!("Copied quarantine fix command for {}", rep.name),
                    },
                    ToastTone::Success,
                );
            }
        }

        #[unsafe(method(hubRepairPickedApp:))]
        fn act_repair_picked_app(&self, _sender: Option<&AnyObject>) {
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            let lang = self.ivars().lang.get();
            let panel = NSOpenPanel::openPanel(mtm);
            panel.setCanChooseFiles(true);
            panel.setCanChooseDirectories(false);
            panel.setAllowsMultipleSelection(false);
            panel.setTreatsFilePackagesAsDirectories(false);
            panel.setPrompt(Some(&NSString::from_str(lang.pick("一键授权", "Authorize"))));
            panel.setMessage(Some(&NSString::from_str(lang.pick(
                "选择本机任意 .app 应用，自动解除 macOS 下载隔离标记",
                "Choose any local .app bundle to clear macOS download quarantine",
            ))));
            let apps_dir = NSURL::fileURLWithPath(&NSString::from_str("/Applications"));
            panel.setDirectoryURL(Some(&apps_dir));

            let panel_for_cb = panel.clone();
            let handler = RcBlock::new(move |resp: NSModalResponse| {
                if resp != NSModalResponseOK {
                    return;
                }
                let Some(path) = panel_for_cb
                    .URL()
                    .and_then(|u| u.path())
                    .map(|p| PathBuf::from(p.to_string()))
                else {
                    return;
                };
                ACTIVE_CONTROLLER.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow() {
                        let lang = ctrl.ivars().lang.get();
                        let is_app = path.is_dir()
                            && path.extension().and_then(|e| e.to_str()) == Some("app");
                        if !is_app {
                            ctrl.show_toast(
                                lang.pick(
                                    "请选择有效的 macOS .app 应用包",
                                    "Please select a valid macOS .app bundle",
                                ),
                                ToastTone::Warning,
                            );
                            return;
                        }
                        let app_name = path
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_else(|| path.display().to_string());
                        if !has_quarantine_flag(&path) {
                            ctrl.show_toast(
                                &match lang {
                                    Lang::Zh => format!("✓ {app_name} 未带隔离标记，可直接正常打开"),
                                    Lang::En => format!("✓ {app_name} has no quarantine flag"),
                                },
                                ToastTone::Success,
                            );
                            return;
                        }
                        match clear_quarantine_flag(&path) {
                            Ok(()) => {
                                ctrl.show_toast(
                                    &match lang {
                                        Lang::Zh => format!("已解除 {app_name} 的隔离标记，现在可以直接打开"),
                                        Lang::En => format!("Cleared quarantine for {app_name}; ready to open"),
                                    },
                                    ToastTone::Success,
                                );
                                ctrl.rescan_local_state();
                                ctrl.run_health_scan_async(false);
                            }
                            Err(err) => {
                                if err.contains("取消") {
                                    ctrl.show_toast(&err, ToastTone::Info);
                                } else {
                                    let cmd = quarantine_fix_command(&path);
                                    let _ = copy_text_to_pasteboard(&cmd);
                                    if let Some(mtm) = MainThreadMarker::new() {
                                        show_alert(
                                            lang.pick("解除隔离失败", "Could Not Clear Quarantine"),
                                            &format!(
                                                "{err}\n\n{}\n{cmd}",
                                                lang.pick(
                                                    "已将修复命令复制到剪贴板，可在终端运行：",
                                                    "Fix command copied to clipboard:"
                                                )
                                            ),
                                            NSAlertStyle::Warning,
                                            lang.pick("好", "OK"),
                                            mtm,
                                        );
                                    }
                                }
                            }
                        }
                    }
                });
            });
            panel.beginSheetModalForWindow_completionHandler(&self.ivars().window, &handler);
        }

        #[unsafe(method(hubOpenPrivacySecurity:))]
        fn act_open_privacy_security(&self, _sender: Option<&AnyObject>) {
            let lang = self.ivars().lang.get();
            let _ = open_privacy_security_settings();
            self.show_toast(
                lang.pick(
                    "已打开系统设置「隐私与安全性」，可在底部点击「仍要打开」",
                    "Opened System Settings -> Privacy & Security (click 'Open Anyway')",
                ),
                ToastTone::Info,
            );
        }

        #[unsafe(method(hubClearStoreCache:))]
        fn act_clear_store_cache(&self, _sender: Option<&AnyObject>) {
            self.clear_store_cache_async();
        }

        #[unsafe(method(hubOpenWebsite:))]
        fn act_open_website(&self, _sender: Option<&AnyObject>) {
            let lang = self.ivars().lang.get();
            let _ = open_external_url(WEBSITE_HOME_URL);
            self.show_toast(
                lang.pick("已在浏览器打开 qulangya.com", "Opened qulangya.com in browser"),
                ToastTone::Info,
            );
        }

        #[unsafe(method(hubOpenGithubOrg:))]
        fn act_open_github_org(&self, _sender: Option<&AnyObject>) {
            let lang = self.ivars().lang.get();
            let _ = open_external_url(GITHUB_ORG_URL);
            self.show_toast(
                lang.pick("已在浏览器打开 GitHub MistRipple", "Opened GitHub MistRipple"),
                ToastTone::Info,
            );
        }

        #[unsafe(method(hubCheckSelfUpdate:))]
        fn act_check_self_update(&self, _sender: Option<&AnyObject>) {
            self.check_misthub_self_update_interactive();
        }

        #[unsafe(method(hubApplySelfUpdate:))]
        fn act_apply_self_update(&self, _sender: Option<&AnyObject>) {
            let manifest = self.ivars().self_update.borrow().clone();
            if let Some(m) = manifest {
                self.apply_misthub_self_update(m);
            }
        }
    }
);

impl HubWindowController {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let style = NSWindowStyleMask::Titled
            | NSWindowStyleMask::Closable
            | NSWindowStyleMask::Miniaturizable
            | NSWindowStyleMask::Resizable
            | NSWindowStyleMask::FullSizeContentView;
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                CGRect::new(
                    CGPoint::new(0.0, 0.0),
                    CGSize::new(DEFAULT_WIN_W, DEFAULT_WIN_H),
                ),
                style,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        window.setMinSize(CGSize::new(MIN_WIN_W, MIN_WIN_H));
        window.setTitle(&NSString::from_str("MistHub"));
        window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        window.setTitlebarAppearsTransparent(true);
        window.setMovableByWindowBackground(true);
        window.center();

        let init_content_w = DEFAULT_WIN_W - SIDEBAR_W;
        let root = HubFlippedView::new(
            CGRect::new(CGPoint::ZERO, CGSize::new(DEFAULT_WIN_W, DEFAULT_WIN_H)),
            mtm,
        );

        // Translucent macOS native Sidebar with a single flipped wrapper so coordinates are 100% top-down!
        let sidebar_effect = NSVisualEffectView::initWithFrame(
            NSVisualEffectView::alloc(mtm),
            CGRect::new(CGPoint::ZERO, CGSize::new(SIDEBAR_W, DEFAULT_WIN_H)),
        );
        sidebar_effect.setMaterial(NSVisualEffectMaterial::Sidebar);
        sidebar_effect.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        sidebar_effect.setState(NSVisualEffectState::FollowsWindowActiveState);
        root.addSubview(&sidebar_effect);

        let sidebar_root = HubFlippedView::new(
            CGRect::new(CGPoint::ZERO, CGSize::new(SIDEBAR_W, DEFAULT_WIN_H)),
            mtm,
        );
        sidebar_effect.addSubview(&sidebar_root);

        // Sleek App Store Search Bar safely below macOS traffic lights (y = 52)
        let search_field = NSSearchField::initWithFrame(
            NSSearchField::alloc(mtm),
            CGRect::new(
                CGPoint::new(14.0, 52.0),
                CGSize::new(SIDEBAR_W - 28.0, 28.0),
            ),
        );
        search_field.setSendsSearchStringImmediately(true);
        search_field.setSendsWholeSearchString(false);
        search_field.setFocusRingType(NSFocusRingType::Exterior);
        sidebar_root.addSubview(&search_field);

        // Navigation + Brand Footer host below search bar
        let sidebar_nav_host = HubFlippedView::new(
            CGRect::new(
                CGPoint::new(0.0, 92.0),
                CGSize::new(SIDEBAR_W, DEFAULT_WIN_H - 92.0),
            ),
            mtm,
        );
        sidebar_root.addSubview(&sidebar_nav_host);

        // Crisp 0.5pt sidebar separator
        let sidebar_divider = HubCardView::new(
            CGRect::new(
                CGPoint::new(SIDEBAR_W, 0.0),
                CGSize::new(0.5, DEFAULT_WIN_H),
            ),
            SurfaceStyle::Hairline,
            false,
            mtm,
        );
        root.addSubview(&sidebar_divider);

        // Right content pane with subtle Apple off-white / dark obsidian depth canvas
        let content_canvas = HubCardView::new(
            CGRect::new(
                CGPoint::new(SIDEBAR_W + 0.5, 0.0),
                CGSize::new(init_content_w - 0.5, DEFAULT_WIN_H),
            ),
            SurfaceStyle::ContentCanvas,
            false,
            mtm,
        );
        root.addSubview(&content_canvas);

        let content_host = HubFlippedView::new(
            CGRect::new(
                CGPoint::ZERO,
                CGSize::new(init_content_w - 0.5, DEFAULT_WIN_H),
            ),
            mtm,
        );
        content_canvas.addSubview(&content_host);

        let toast_host = HubFlippedView::new(
            CGRect::new(
                CGPoint::new(SIDEBAR_W + 0.5, DEFAULT_WIN_H - 56.0),
                CGSize::new(init_content_w - 0.5, 48.0),
            ),
            mtm,
        );
        toast_host.setHidden(true);
        root.addSubview(&toast_host);

        window.setContentView(Some(&root));

        let lang = load_language_pref();
        let saved_session = load_github_session();
        let saved_author = saved_session
            .as_ref()
            .map(|s| s.display_name().to_string())
            .unwrap_or_default();
        let saved_login = saved_session
            .as_ref()
            .map(|s| s.login.clone())
            .unwrap_or_default();
        let has_saved_session = saved_session.is_some();
        let this = mtm.alloc::<Self>().set_ivars(HubWindowIvars {
            window,
            sidebar_effect,
            sidebar_root,
            sidebar_divider,
            content_canvas,
            search_field,
            sidebar_nav_host,
            content_host,
            toast_host,
            active_tab: Cell::new(NavTab::Featured),
            lang: Cell::new(lang),
            search_query: RefCell::new(String::new()),
            is_refreshing: Cell::new(false),
            is_checking_self_update: Cell::new(false),
            is_applying_self_update: Cell::new(false),
            synced_registry: Cell::new(false),
            verified_manifests: Cell::new(0),
            catalog: RefCell::new(load_cached_registry().unwrap_or_default()),
            local_apps: RefCell::new(HashMap::new()),
            remote_apps: RefCell::new(HashMap::new()),
            self_update: RefCell::new(None),
            busy_quick_actions: RefCell::new(HashSet::new()),
            active_tasks: RefCell::new(HashMap::new()),
            queued_installs: RefCell::new(VecDeque::new()),
            live_progress_views: RefCell::new(HashMap::new()),
            submit_draft: RefCell::new(SubmissionDraft {
                mode: SubmissionMode::GithubReleases,
                name: String::new(),
                id: String::new(),
                author: saved_author,
                github_handle: saved_login,
                category: AppCategory::Developer,
                bundle_id: String::new(),
                app_bundle_name: String::new(),
                icon_url: String::new(),
                rust_stack: "Rust · objc2 · AppKit".to_string(),
                repo_url: String::new(),
                asset_regex: DEFAULT_GITHUB_ASSET_REGEX.to_string(),
                download_url: String::new(),
                sha256: String::new(),
                tagline: String::new(),
            }),
            submit_form_refs: RefCell::new(None),
            dev_subtab: Cell::new(DevSubTab::MyApps),
            github_session: RefCell::new(saved_session),
            github_repos: RefCell::new(Vec::new()),
            github_loading_repos: Cell::new(false),
            github_auth_flow: RefCell::new(GitHubAuthFlow::Idle),
            selected_repo_idx: Cell::new(None),
            last_inspected_app: RefCell::new(None),
            last_release_probe: RefCell::new(None),
            health_reports: RefCell::new(Vec::new()),
            is_scanning_health: Cell::new(false),
            selected_detail_app_id: RefCell::new(None),
            lightbox_screenshot: RefCell::new(None),
            detail_carousel_scroll: RefCell::new(None),
            detail_carousel_step: Cell::new(400.0),
            loading_screenshots: RefCell::new(HashSet::new()),
            active_scroll_view: RefCell::new(None),
            active_scroll_key: RefCell::new(String::new()),
            pending_scroll_y: Cell::new(None),
            resize_gen: Cell::new(0),
            inline_feedback: RefCell::new(HashMap::new()),
            feedback_slots: RefCell::new(HashMap::new()),
            feedback_subtitles: RefCell::new(HashMap::new()),
            feedback_gen: Cell::new(0),
            toast: RefCell::new(None),
            toast_gen: Cell::new(0),
        });
        let ctrl: Retained<Self> = unsafe { msg_send![super(this), init] };

        let proto: &ProtocolObject<dyn NSSearchFieldDelegate> = ProtocolObject::from_ref(&*ctrl);
        let win_proto: &ProtocolObject<dyn NSWindowDelegate> = ProtocolObject::from_ref(&*ctrl);
        let target: &AnyObject = &ctrl;
        ctrl.ivars().window.setDelegate(Some(win_proto));
        unsafe {
            ctrl.ivars().search_field.setDelegate(Some(proto));
            ctrl.ivars().search_field.setTarget(Some(target));
            ctrl.ivars()
                .search_field
                .setAction(Some(objc2::sel!(hubSearchChanged:)));
        }
        ctrl.sync_search_placeholder();

        ACTIVE_CONTROLLER.with(|cell| {
            *cell.borrow_mut() = Some(ctrl.clone());
        });

        ctrl.rescan_local_state();
        ctrl.rebuild_ui();
        ctrl.refresh_all_async(false);
        if has_saved_session {
            ctrl.refresh_github_profile_and_repos_async(false);
        }
        ctrl
    }

    fn current_win_size(&self) -> (f64, f64) {
        let sz = self
            .ivars()
            .window
            .contentView()
            .map(|v| v.bounds().size)
            .unwrap_or_else(|| CGSize::new(DEFAULT_WIN_W, DEFAULT_WIN_H));
        (sz.width.max(MIN_WIN_W), sz.height.max(MIN_WIN_H))
    }

    /// Returns `(pane_w, win_h, pad_x, card_w)` — scales smoothly down to 840×580
    /// and centers gracefully up to `MAX_CARD_W` on wide desktop monitors.
    fn content_metrics(&self) -> (f64, f64, f64, f64) {
        let (win_w, win_h) = self.current_win_size();
        let pane_w = (win_w - SIDEBAR_W - 0.5).max(MIN_WIN_W - SIDEBAR_W - 0.5);
        let min_pad = 28.0;
        let card_w = (pane_w - min_pad * 2.0).min(MAX_CARD_W);
        let pad_x = ((pane_w - card_w) * 0.5).floor().max(min_pad);
        (pane_w, win_h, pad_x, card_w)
    }

    fn sync_layout_frames(&self) {
        let (win_w, win_h) = self.current_win_size();
        let pane_w = (win_w - SIDEBAR_W - 0.5).max(1.0);
        let iv = self.ivars();
        iv.sidebar_effect
            .setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(SIDEBAR_W, win_h)));
        iv.sidebar_root
            .setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(SIDEBAR_W, win_h)));
        iv.sidebar_nav_host.setFrame(CGRect::new(
            CGPoint::new(0.0, 92.0),
            CGSize::new(SIDEBAR_W, (win_h - 92.0).max(100.0)),
        ));
        iv.sidebar_divider.setFrame(CGRect::new(
            CGPoint::new(SIDEBAR_W, 0.0),
            CGSize::new(0.5, win_h),
        ));
        iv.content_canvas.setFrame(CGRect::new(
            CGPoint::new(SIDEBAR_W + 0.5, 0.0),
            CGSize::new(pane_w, win_h),
        ));
        iv.content_host
            .setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(pane_w, win_h)));
        iv.toast_host.setFrame(CGRect::new(
            CGPoint::new(SIDEBAR_W + 0.5, win_h - 56.0),
            CGSize::new(pane_w, 48.0),
        ));
    }

    pub fn show(&self) {
        self.ivars().window.makeKeyAndOrderFront(None);
        // Prevent the sidebar search field from stealing a glaring blue focus ring on startup
        let _ = self.ivars().window.makeFirstResponder(None);
    }

    pub fn focus_search(&self) {
        let _ = self
            .ivars()
            .window
            .makeFirstResponder(Some(&self.ivars().search_field));
    }

    pub fn switch_tab(&self, tab: NavTab) {
        if self.ivars().active_tab.get() == NavTab::Submit {
            let _ = self.capture_submit_draft();
        }
        *self.ivars().lightbox_screenshot.borrow_mut() = None;
        *self.ivars().selected_detail_app_id.borrow_mut() = None;
        evict_screenshots_except(None);
        self.ivars().active_tab.set(tab);
        self.rebuild_ui();
        if tab == NavTab::Settings && self.ivars().health_reports.borrow().is_empty() {
            self.run_health_scan_async(false);
        }
    }

    fn current_page_key(&self) -> String {
        if let Some(ref app_id) = *self.ivars().selected_detail_app_id.borrow() {
            return format!("detail:{app_id}");
        }
        let tab = self.ivars().active_tab.get();
        if tab == NavTab::Submit {
            return format!("submit:{:?}", self.ivars().dev_subtab.get());
        }
        format!("tab:{tab:?}")
    }

    fn rebuild_ui(&self) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let next_key = self.current_page_key();
        let saved_y = if *self.ivars().active_scroll_key.borrow() == next_key {
            self.ivars()
                .active_scroll_view
                .borrow()
                .as_ref()
                .map(|s| s.contentView().bounds().origin.y)
                .filter(|&y| y > 0.5)
        } else {
            None
        };
        *self.ivars().active_scroll_key.borrow_mut() = next_key;
        *self.ivars().active_scroll_view.borrow_mut() = None;
        self.ivars().pending_scroll_y.set(saved_y);

        self.ivars().live_progress_views.borrow_mut().clear();
        self.ivars().feedback_slots.borrow_mut().clear();
        self.ivars().feedback_subtitles.borrow_mut().clear();
        *self.ivars().detail_carousel_scroll.borrow_mut() = None;
        *self.ivars().submit_form_refs.borrow_mut() = None;
        self.build_sidebar_nav(mtm);
        self.build_content(mtm);
        self.render_toast(mtm);
    }

    fn build_sidebar_nav(&self, mtm: MainThreadMarker) {
        let host = &self.ivars().sidebar_nav_host;
        clear_subviews(host);

        let lang = self.ivars().lang.get();
        let active_tab = self.ivars().active_tab.get();
        let target: &AnyObject = self;
        let (installed_count, updatable_count) = self.count_summary();
        let has_self_update = self.ivars().self_update.borrow().is_some();
        let total_updates = updatable_count + usize::from(has_self_update);

        let catalog = self.ivars().catalog.borrow();
        let sys_count = catalog
            .iter()
            .filter(|a| a.category == AppCategory::System)
            .count();
        let media_count = catalog
            .iter()
            .filter(|a| a.category == AppCategory::Media)
            .count();
        let dev_count = catalog
            .iter()
            .filter(|a| a.category == AppCategory::Developer)
            .count();

        let apple_blue = NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.478, 1.0, 1.0);

        struct NavItem<'a> {
            tag: isize,
            tab: NavTab,
            sym: &'a str,
            label: &'a str,
            badge: Option<(String, bool)>,
        }

        let sections: [(&str, Vec<NavItem<'_>>); 4] = [
            (
                lang.pick("探索", "DISCOVER"),
                vec![NavItem {
                    tag: 0,
                    tab: NavTab::Featured,
                    sym: "star",
                    label: lang.pick("精选探索", "Discover"),
                    badge: None,
                }],
            ),
            (
                lang.pick("分类", "CATEGORIES"),
                vec![
                    NavItem {
                        tag: 1,
                        tab: NavTab::System,
                        sym: "gearshape.2",
                        label: lang.pick("系统工具", "System"),
                        badge: (sys_count > 0).then(|| (sys_count.to_string(), false)),
                    },
                    NavItem {
                        tag: 2,
                        tab: NavTab::Media,
                        sym: "photo.on.rectangle.angled",
                        label: lang.pick("媒体影像", "Media"),
                        badge: (media_count > 0).then(|| (media_count.to_string(), false)),
                    },
                    NavItem {
                        tag: 3,
                        tab: NavTab::Developer,
                        sym: "chevron.left.forwardslash.chevron.right",
                        label: lang.pick("编程开发", "Developer"),
                        badge: (dev_count > 0).then(|| (dev_count.to_string(), false)),
                    },
                ],
            ),
            (
                lang.pick("管理", "LIBRARY"),
                vec![
                    NavItem {
                        tag: 4,
                        tab: NavTab::Installed,
                        sym: "square.grid.2x2",
                        label: lang.pick("已安装", "Installed"),
                        badge: (installed_count > 0).then(|| (installed_count.to_string(), false)),
                    },
                    NavItem {
                        tag: 5,
                        tab: NavTab::Updates,
                        sym: "arrow.triangle.2.circlepath",
                        label: lang.pick("软件更新", "Updates"),
                        badge: (total_updates > 0).then(|| (total_updates.to_string(), true)),
                    },
                ],
            ),
            (
                lang.pick("更多", "MORE"),
                vec![
                    NavItem {
                        tag: 6,
                        tab: NavTab::Submit,
                        sym: "hammer",
                        label: lang.pick("开发者中心", "Developer Hub"),
                        badge: None,
                    },
                    NavItem {
                        tag: 7,
                        tab: NavTab::Settings,
                        sym: "gearshape",
                        label: lang.pick("设置与关于", "Settings"),
                        badge: None,
                    },
                ],
            ),
        ];

        let mut y = 6.0;
        for (sec_title, items) in sections {
            let sec_lbl = make_colored_label(
                sec_title,
                10.5,
                true,
                &NSColor::tertiaryLabelColor(),
                mtm,
            );
            sec_lbl.setFrame(CGRect::new(
                CGPoint::new(22.0, y),
                CGSize::new(SIDEBAR_W - 36.0, 14.0),
            ));
            host.addSubview(&sec_lbl);
            y += 19.0;

            for item in items {
                let selected = active_tab == item.tab;
                let row = HubCardView::new(
                    CGRect::new(CGPoint::new(12.0, y), CGSize::new(SIDEBAR_W - 24.0, 32.0)),
                    SurfaceStyle::NavRow { selected },
                    false,
                    mtm,
                );

                // Clean Mac App Store monochrome / Apple-Blue SF Symbol (no loud colored boxes)
                let iv = NSImageView::initWithFrame(
                    NSImageView::alloc(mtm),
                    CGRect::new(CGPoint::new(10.0, 7.0), CGSize::new(18.0, 18.0)),
                );
                iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
                if let Some(img) = sf_symbol(item.sym, 14.0, selected) {
                    iv.setImage(Some(&img));
                    let secondary = NSColor::secondaryLabelColor();
                    iv.setContentTintColor(Some(if selected { &apple_blue } else { &secondary }));
                }
                row.addSubview(&iv);

                let lbl = make_label(item.label, 13.0, selected, false, mtm);
                lbl.setFrame(CGRect::new(CGPoint::new(36.0, 7.0), CGSize::new(128.0, 18.0)));
                row.addSubview(&lbl);

                if let Some((txt, is_alert)) = item.badge {
                    if is_alert {
                        let (pill, pw) = make_pill(
                            &txt,
                            SurfaceStyle::Pill {
                                r: 0.0,
                                g: 0.478,
                                b: 1.0,
                                alpha: 0.16,
                            },
                            &apple_blue,
                            CGPoint::ZERO,
                            mtm,
                        );
                        pill.setFrame(CGRect::new(
                            CGPoint::new(SIDEBAR_W - 24.0 - pw - 8.0, 6.5),
                            CGSize::new(pw, 19.0),
                        ));
                        row.addSubview(&pill);
                    } else {
                        let cnt = make_colored_label(
                            &txt,
                            11.5,
                            false,
                            &NSColor::tertiaryLabelColor(),
                            mtm,
                        );
                        cnt.setAlignment(NSTextAlignment::Right);
                        cnt.setFrame(CGRect::new(
                            CGPoint::new(SIDEBAR_W - 24.0 - 34.0, 8.0),
                            CGSize::new(24.0, 16.0),
                        ));
                        row.addSubview(&cnt);
                    }
                }

                let hit = make_transparent_hit_button(
                    CGRect::new(CGPoint::ZERO, CGSize::new(SIDEBAR_W - 24.0, 32.0)),
                    item.tag,
                    mtm,
                );
                unsafe {
                    hit.setTarget(Some(target));
                    hit.setAction(Some(objc2::sel!(hubSelectNav:)));
                }
                row.addSubview(&hit);

                host.addSubview(&row);
                y += 33.0;
            }
            y += 14.0;
        }

        // Mac App Store bottom-left Smart Footer:
        // - Signed out: MistHub app info (never surprise-jumps to a webpage!)
        // - Signed in: Real GitHub circular avatar + user's GitHub name + native account NSMenu
        let (_, win_h) = self.current_win_size();
        let nav_h = (win_h - 92.0).max(460.0);
        let footer_y = nav_h - 60.0;
        let sep = HubCardView::new(
            CGRect::new(
                CGPoint::new(16.0, footer_y),
                CGSize::new(SIDEBAR_W - 32.0, 0.5),
            ),
            SurfaceStyle::Hairline,
            false,
            mtm,
        );
        host.addSubview(&sep);

        let session_opt = self.ivars().github_session.borrow().clone();
        if let Some(session) = session_opt {
            let avatar_v = NSImageView::initWithFrame(
                NSImageView::alloc(mtm),
                CGRect::new(CGPoint::new(16.0, footer_y + 13.0), CGSize::new(32.0, 32.0)),
            );
            avatar_v.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            avatar_v.setWantsLayer(true);
            if let Some(layer) = avatar_v.layer() {
                layer.setCornerRadius(16.0);
                layer.setMasksToBounds(true);
            }
            if let Some(img) = cached_github_avatar_image(&session.login) {
                avatar_v.setImage(Some(&img));
            } else if let Some(sym) = sf_symbol("person.crop.circle.fill", 26.0, false) {
                avatar_v.setImage(Some(&sym));
            }
            host.addSubview(&avatar_v);

            let gh_name = make_label(session.display_name(), 12.5, true, false, mtm);
            gh_name.setFrame(CGRect::new(
                CGPoint::new(56.0, footer_y + 12.0),
                CGSize::new(154.0, 16.0),
            ));
            host.addSubview(&gh_name);

            let gh_sub = make_label(
                &format!("@{} · {}", session.login, lang.pick("开发者", "Developer")),
                10.5,
                false,
                true,
                mtm,
            );
            gh_sub.setFrame(CGRect::new(
                CGPoint::new(56.0, footer_y + 29.0),
                CGSize::new(154.0, 14.0),
            ));
            host.addSubview(&gh_sub);
        } else {
            let (cur_ver, _, _) = current_bundle_info();
            let app_icon = NSImageView::initWithFrame(
                NSImageView::alloc(mtm),
                CGRect::new(CGPoint::new(16.0, footer_y + 13.0), CGSize::new(32.0, 32.0)),
            );
            app_icon.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            let app = NSApplication::sharedApplication(mtm);
            if let Some(icon_img) = app.applicationIconImage() {
                app_icon.setImage(Some(&icon_img));
            }
            host.addSubview(&app_icon);

            let brand_name = make_label("MistHub", 12.5, true, false, mtm);
            brand_name.setFrame(CGRect::new(
                CGPoint::new(56.0, footer_y + 12.0),
                CGSize::new(154.0, 16.0),
            ));
            host.addSubview(&brand_name);

            let brand_sub = make_label(
                &match lang {
                    Lang::Zh => format!("纯 Rust 应用商店 · v{cur_ver}"),
                    Lang::En => format!("Pure-Rust Store · v{cur_ver}"),
                },
                10.5,
                false,
                true,
                mtm,
            );
            brand_sub.setFrame(CGRect::new(
                CGPoint::new(56.0, footer_y + 29.0),
                CGSize::new(154.0, 14.0),
            ));
            host.addSubview(&brand_sub);
        }

        let footer_hit = make_transparent_hit_button(
            CGRect::new(
                CGPoint::new(12.0, footer_y + 6.0),
                CGSize::new(SIDEBAR_W - 24.0, 46.0),
            ),
            0,
            mtm,
        );
        unsafe {
            footer_hit.setTarget(Some(target));
            footer_hit.setAction(Some(objc2::sel!(hubClickSidebarFooter:)));
        }
        host.addSubview(&footer_hit);
    }

    fn build_content(&self, mtm: MainThreadMarker) {
        let host = &self.ivars().content_host;
        clear_subviews(host);

        if let Some(detail_id) = self.ivars().selected_detail_app_id.borrow().clone() {
            if self.ivars().catalog.borrow().iter().any(|s| s.id == detail_id) {
                self.build_app_detail_pane(host, &detail_id, mtm);
                return;
            }
            *self.ivars().selected_detail_app_id.borrow_mut() = None;
        }

        match self.ivars().active_tab.get() {
            NavTab::Featured => self.build_store_pane(host, StoreFilter::All, mtm),
            NavTab::System => {
                self.build_store_pane(host, StoreFilter::Category(AppCategory::System), mtm)
            }
            NavTab::Media => {
                self.build_store_pane(host, StoreFilter::Category(AppCategory::Media), mtm)
            }
            NavTab::Developer => {
                self.build_store_pane(host, StoreFilter::Category(AppCategory::Developer), mtm)
            }
            NavTab::Installed => self.build_store_pane(host, StoreFilter::Installed, mtm),
            NavTab::Updates => self.build_updates_pane(host, mtm),
            NavTab::Submit => self.build_submit_pane(host, mtm),
            NavTab::Settings => self.build_settings_pane(host, mtm),
        }
    }

    fn finalize_scroll_pane(
        &self,
        scroll: &Retained<NSScrollView>,
        doc: &HubFlippedView,
        pane_w: f64,
        scroll_h: f64,
        content_h: f64,
    ) {
        let needs_scroll = content_h > scroll_h + 1.0;
        let total_h = if needs_scroll { content_h } else { scroll_h };
        doc.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(pane_w, total_h)));
        scroll.setHasVerticalScroller(needs_scroll);
        scroll.setAutohidesScrollers(true);
        scroll.setScrollerStyle(NSScrollerStyle::Overlay);
        scroll.setDocumentView(Some(doc));
        if let Some(saved_y) = self.ivars().pending_scroll_y.take()
            && needs_scroll
        {
            let max_y = (total_h - scroll_h).max(0.0);
            let target_y = saved_y.clamp(0.0, max_y);
            if target_y > 0.5 {
                scroll.contentView().scrollToPoint(CGPoint::new(0.0, target_y));
                scroll.reflectScrolledClipView(&scroll.contentView());
            }
        }
        *self.ivars().active_scroll_view.borrow_mut() = Some(scroll.clone());
    }

}

#[derive(Debug, Clone, Copy)]
enum StoreFilter {
    All,
    Category(AppCategory),
    Installed,
}

fn clear_subviews(view: &NSView) {
    let subs = view.subviews();
    for i in (0..subs.count()).rev() {
        subs.objectAtIndex(i).removeFromSuperview();
    }
}

fn stage_label(stage: &InstallStage, lang: Lang) -> String {
    match stage {
        InstallStage::FetchingManifest => lang
            .pick(
                "正在拉取并校验 Ed25519 签名清单…",
                "Fetching & verifying Ed25519 manifest…",
            )
            .to_string(),
        InstallStage::Downloading {
            received,
            total,
            speed,
        } => match lang {
            Lang::Zh => format!(
                "正在下载 {} / {} · {}",
                format_file_size(*received),
                format_file_size((*total).max(*received)),
                format_speed(*speed)
            ),
            Lang::En => format!(
                "Downloading {} / {} · {}",
                format_file_size(*received),
                format_file_size((*total).max(*received)),
                format_speed(*speed)
            ),
        },
        InstallStage::Verifying => lang
            .pick(
                "正在校验 SHA-256 与安装包完整性…",
                "Verifying SHA-256 & archive integrity…",
            )
            .to_string(),
        InstallStage::Extracting => lang
            .pick(
                "正在解压/静默挂载并验证代码签名与 Bundle ID…",
                "Unpacking (.zip/.dmg) & verifying codesign and Bundle ID…",
            )
            .to_string(),
        InstallStage::Installing => lang
            .pick(
                "正在原子安装到 /Applications 目录…",
                "Installing atomically into /Applications…",
            )
            .to_string(),
        InstallStage::PostSetup => lang
            .pick(
                "正在完成系统扩展 / 服务注册…",
                "Completing system extension & service setup…",
            )
            .to_string(),
        InstallStage::Completed { version } => format!("v{version}"),
        InstallStage::Cancelled => lang.pick("已取消", "Cancelled").to_string(),
        InstallStage::Failed(e) => e.clone(),
    }
}
