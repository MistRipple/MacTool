use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSAlertStyle, NSAnimatablePropertyContainer, NSAnimationContext, NSApplication,
    NSBackingStoreType, NSButton, NSColor, NSControlStateValueOn, NSControlTextEditingDelegate,
    NSFocusRingType, NSFont, NSFontWeightBold, NSImageScaling, NSImageView, NSLineBreakMode,
    NSMenu, NSMenuItem, NSModalResponse, NSModalResponseOK, NSOpenPanel, NSProgressIndicator,
    NSProgressIndicatorStyle, NSScrollView, NSScrollerStyle, NSSearchField, NSSearchFieldDelegate,
    NSTextAlignment, NSTextField, NSTextFieldDelegate, NSView, NSVisualEffectBlendingMode,
    NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView, NSWindow, NSWindowDelegate,
    NSWindowStyleMask, NSWindowTitleVisibility,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSNotification, NSObject, NSObjectProtocol, NSString, NSURL};

use misthub::core::catalog::{
    AppCategory, AppStatus, DEFAULT_GITHUB_ASSET_REGEX, GITHUB_ORG_URL, InstallSource,
    LocalAppInfo, ManagedAppSpec, REGISTRY_REPO_URL, RemoteReleaseInfo, SubmissionDraft,
    SubmissionMode, WEBSITE_HOME_URL, builtin_managed_apps, evaluate_app_status,
    normalize_repo_identity,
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
    inspect_app_bundle_for_submission, launch_app, load_language_pref, open_external_url,
    open_privacy_security_settings, quarantine_fix_command, reveal_in_finder, save_language_pref,
    scan_app_residuals, scan_local_apps, store_cache_size_bytes, uninstall_app_to_trash,
    verify_codesign_integrity,
};
use crate::ui::{
    cached_github_avatar_image, cached_screenshot_image, clear_app_icon_cache,
    invalidate_github_avatar_cache, resolve_app_icon,
};
use crate::ui::widgets::{
    CapsuleTone, DotTone, HubCapsuleButton, HubCardView, HubFlippedView, HubHeroView, SurfaceStyle,
    ThreeWayChoice, ToastTone, confirm_alert, make_apple_segmented_tabs, make_bold_title,
    make_colored_label, make_floating_toast, make_inline_form_field, make_inline_picker_button,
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
    synced_website: Cell<bool>,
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

        #[unsafe(method(hubInstallAll:))]
        fn act_install_all(&self, _sender: Option<&AnyObject>) {
            self.enqueue_all_missing();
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
                    lang.pick("检测并修复无法打开…", "Diagnose & Fix Launch Issues…"),
                    "stethoscope",
                    objc2::sel!(hubMenuDiagnoseApp:),
                );
                add_item(
                    lang.pick("重新下载并修复安装…", "Reinstall & Repair…"),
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
                    lang.pick("重新下载并修复安装", "Reinstall & Repair"),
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
            *self.ivars().selected_detail_app_id.borrow_mut() = Some(spec.id.clone());
            self.prefetch_detail_screenshots_async(&spec);
            self.rebuild_ui();
        }

        #[unsafe(method(hubCloseAppDetail:))]
        fn act_close_app_detail(&self, _sender: Option<&AnyObject>) {
            *self.ivars().lightbox_screenshot.borrow_mut() = None;
            *self.ivars().selected_detail_app_id.borrow_mut() = None;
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
                self.show_toast(
                    &match lang {
                        Lang::Zh => format!("已复制 {} 的隔离修复命令", rep.name),
                        Lang::En => format!("Copied quarantine fix command for {}", rep.name),
                    },
                    ToastTone::Success,
                );
            }
        }

        #[unsafe(method(hubCopySelfFixCmd:))]
        fn act_copy_self_fix_cmd(&self, _sender: Option<&AnyObject>) {
            let lang = self.ivars().lang.get();
            let cmd = "xattr -dr com.apple.quarantine /Applications/MistHub.app";
            let ok = copy_text_to_pasteboard(cmd);
            self.show_toast(
                if ok {
                    lang.pick(
                        "已复制隔离修复命令，可在「终端」中粘贴运行",
                        "Copied quarantine fix command for Terminal",
                    )
                } else {
                    lang.pick("写入剪贴板失败", "Failed to copy command")
                },
                if ok {
                    ToastTone::Success
                } else {
                    ToastTone::Warning
                },
            );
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
            let lang = self.ivars().lang.get();
            match clear_store_cache() {
                Ok(freed) => {
                    clear_app_icon_cache();
                    self.rebuild_ui();
                    self.show_toast(
                        &match lang {
                            Lang::Zh => {
                                format!("已清理商店缓存，共释放 {}", format_file_size(freed))
                            }
                            Lang::En => {
                                format!("Cleared store cache ({} freed)", format_file_size(freed))
                            }
                        },
                        ToastTone::Success,
                    );
                }
                Err(e) => {
                    self.show_toast(&e, ToastTone::Warning);
                }
            }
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
            synced_website: Cell::new(false),
            verified_manifests: Cell::new(0),
            catalog: RefCell::new(builtin_managed_apps()),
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
        self.ivars().active_tab.set(tab);
        self.rebuild_ui();
        if tab == NavTab::Settings && self.ivars().health_reports.borrow().is_empty() {
            self.run_health_scan_async(false);
        }
    }

    fn apply_inspected_local_app_bundle(&self, path: &std::path::Path) {
        let lang = self.ivars().lang.get();
        let info = match inspect_app_bundle_for_submission(path) {
            Ok(i) => i,
            Err(err) => {
                self.show_toast(&err, ToastTone::Warning);
                return;
            }
        };

        let existing = self
            .ivars()
            .catalog
            .borrow()
            .iter()
            .find(|s| s.bundle_id.eq_ignore_ascii_case(&info.bundle_id))
            .map(|s| s.name.clone());

        let mut draft = self.capture_submit_draft();
        draft.bundle_id = info.bundle_id.clone();
        draft.app_bundle_name = info.bundle_name.clone();
        if draft.name.trim().is_empty() || self.ivars().selected_repo_idx.get().is_none() {
            draft.name = info.display_name.clone();
        }
        *self.ivars().submit_draft.borrow_mut() = draft;
        *self.ivars().last_inspected_app.borrow_mut() =
            Some(format!("{} · {}", info.bundle_name, info.bundle_id));

        let sign_note = if info.is_signed {
            lang.pick("签名有效", "Signed")
        } else {
            lang.pick("未签名或签名异常", "Unsigned")
        };
        let ext_note = match (&info.finder_sync_ext_id, lang) {
            (Some(eid), Lang::Zh) => format!(" · 访达扩展 {eid}"),
            (Some(eid), Lang::En) => format!(" · FinderSync {eid}"),
            (None, _) => String::new(),
        };
        let min_note = match (&info.min_macos, lang) {
            (Some(v), Lang::Zh) => format!(" · macOS {v}+"),
            (Some(v), Lang::En) => format!(" · macOS {v}+"),
            (None, _) => String::new(),
        };

        let summary = if let Some(ref listed_name) = existing {
            match lang {
                Lang::Zh => format!(
                    "已读取 {}（{}），但该 Bundle ID 已上架为「{listed_name}」，提交时将被防重拦截",
                    info.bundle_name, info.bundle_id
                ),
                Lang::En => format!(
                    "Read {} ({}), but this Bundle ID is already listed as {listed_name}",
                    info.bundle_name, info.bundle_id
                ),
            }
        } else {
            match lang {
                Lang::Zh => format!(
                    "✓ 已读取 {} · Bundle ID: {} · v{}（{sign_note}{min_note}{ext_note}）",
                    info.bundle_name, info.bundle_id, info.version
                ),
                Lang::En => format!(
                    "✓ Inspected {} · Bundle ID: {} · v{} ({sign_note}{min_note}{ext_note})",
                    info.bundle_name, info.bundle_id, info.version
                ),
            }
        };

        *self.ivars().last_release_probe.borrow_mut() = Some(summary.clone());
        self.rebuild_ui();
        self.show_toast(
            &summary,
            if existing.is_some() {
                ToastTone::Warning
            } else {
                ToastTone::Success
            },
        );
    }

    fn run_health_scan_async(&self, interactive: bool) {
        if self.ivars().is_scanning_health.get() {
            return;
        }
        self.ivars().is_scanning_health.set(true);
        if interactive {
            self.rebuild_ui();
        }
        let specs = self.ivars().catalog.borrow().clone();
        let local_map = self.ivars().local_apps.borrow().clone();

        std::thread::spawn(move || {
            let reports = diagnose_all_installed_apps(&specs, &local_map);
            DispatchQueue::main().exec_async(move || {
                ACTIVE_CONTROLLER.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow() {
                        ctrl.ivars().is_scanning_health.set(false);
                        let unhealthy = reports.iter().filter(|r| !r.is_healthy()).count();
                        let total = reports.len();
                        *ctrl.ivars().health_reports.borrow_mut() = reports;
                        if ctrl.ivars().active_tab.get() == NavTab::Settings {
                            ctrl.rebuild_ui();
                        }
                        if interactive {
                            let lang = ctrl.ivars().lang.get();
                            if unhealthy == 0 {
                                ctrl.show_toast(
                                    &match lang {
                                        Lang::Zh => format!(
                                            "检测完成：共 {total} 款已安装应用，全部可正常打开"
                                        ),
                                        Lang::En => format!(
                                            "Scan complete: all {total} installed app(s) are healthy"
                                        ),
                                    },
                                    ToastTone::Success,
                                );
                            } else {
                                ctrl.show_toast(
                                    &match lang {
                                        Lang::Zh => format!(
                                            "检测到 {unhealthy} 款应用存在隔离标记或签名异常，可一键修复"
                                        ),
                                        Lang::En => format!(
                                            "Found {unhealthy} app(s) with quarantine or signature issues"
                                        ),
                                    },
                                    ToastTone::Warning,
                                );
                            }
                        }
                    }
                });
            });
        });
    }

    fn capture_submit_draft(&self) -> SubmissionDraft {
        let prev = self.ivars().submit_draft.borrow().clone();
        if let Some(ref refs) = *self.ivars().submit_form_refs.borrow() {
            let mode = prev.mode;
            let cat = prev.category;
            let dl_input = refs.download_url.stringValue().to_string();
            let (asset_regex, download_url) = if prev.mode == SubmissionMode::GithubReleases {
                (dl_input, prev.download_url.clone())
            } else {
                (prev.asset_regex.clone(), dl_input)
            };
            let sha256 = if prev.mode == SubmissionMode::GithubReleases {
                prev.sha256.clone()
            } else if let Some(ref f_sha) = refs.sha256 {
                f_sha.stringValue().to_string()
            } else {
                prev.sha256.clone()
            };
            let github_handle = self
                .ivars()
                .github_session
                .borrow()
                .as_ref()
                .map(|s| s.login.clone())
                .unwrap_or_default();
            let draft = SubmissionDraft {
                mode,
                id: String::new(),
                name: refs.name.stringValue().to_string(),
                author: refs.author.stringValue().to_string(),
                github_handle,
                category: cat,
                bundle_id: refs.bundle_id.stringValue().to_string(),
                app_bundle_name: prev.app_bundle_name.clone(),
                icon_url: refs.icon_url.stringValue().to_string(),
                rust_stack: refs.rust_stack.stringValue().to_string(),
                repo_url: refs.repo_url.stringValue().to_string(),
                asset_regex,
                download_url,
                sha256,
                tagline: refs.tagline.stringValue().to_string(),
            };
            *self.ivars().submit_draft.borrow_mut() = draft.clone();
            return draft;
        }
        prev
    }

    fn ensure_github_signed_in_for_submit(&self, lang: Lang) -> bool {
        if self.ivars().github_session.borrow().is_some() {
            return true;
        }
        if let Some(mtm) = MainThreadMarker::new() {
            let start = confirm_alert(
                lang.pick("提交应用前需先登录 GitHub", "Sign in with GitHub to Submit"),
                lang.pick(
                    "普通下载和更新无需登录；提交新应用需通过 GitHub 授权以核验维护者身份并自动关联你的 Rust 仓库（仅申请最小只读权限 read:user）。",
                    "Downloading and updating apps never requires sign-in. Submitting an app uses read-only GitHub sign-in to verify maintainer ownership and import your Rust repositories.",
                ),
                lang.pick("使用 GitHub 登录", "Sign in with GitHub"),
                lang.pick("取消", "Cancel"),
                NSAlertStyle::Informational,
                mtm,
            );
            if start {
                self.start_github_device_login();
            }
        }
        false
    }

    fn start_github_device_login(&self) {
        if !matches!(*self.ivars().github_auth_flow.borrow(), GitHubAuthFlow::Idle) {
            return;
        }
        *self.ivars().github_auth_flow.borrow_mut() = GitHubAuthFlow::RequestingCode;
        self.rebuild_ui();

        std::thread::spawn(move || {
            let dc = match request_device_code() {
                Ok(c) => c,
                Err(err) => {
                    DispatchQueue::main().exec_async(move || {
                        ACTIVE_CONTROLLER.with(|cell| {
                            if let Some(ref ctrl) = *cell.borrow() {
                                *ctrl.ivars().github_auth_flow.borrow_mut() = GitHubAuthFlow::Idle;
                                ctrl.rebuild_ui();
                                ctrl.show_toast(&err, ToastTone::Warning);
                            }
                        });
                    });
                    return;
                }
            };

            let cancelled = Arc::new(AtomicBool::new(false));
            let dc_for_ui = dc.clone();
            let cancel_for_ui = Arc::clone(&cancelled);
            DispatchQueue::main().exec_async(move || {
                ACTIVE_CONTROLLER.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow() {
                        let lang = ctrl.ivars().lang.get();
                        let _ = copy_text_to_pasteboard(&dc_for_ui.user_code);
                        let _ = open_external_url(&dc_for_ui.verification_uri);
                        *ctrl.ivars().github_auth_flow.borrow_mut() =
                            GitHubAuthFlow::AwaitingApproval {
                                code: dc_for_ui.clone(),
                                cancelled: cancel_for_ui,
                            };
                        ctrl.rebuild_ui();
                        let msg = match lang {
                            Lang::Zh => format!(
                                "授权码 {} 已自动复制！请在浏览器粘贴并授权",
                                dc_for_ui.user_code
                            ),
                            Lang::En => format!(
                                "Code {} copied! Paste & authorize in your browser",
                                dc_for_ui.user_code
                            ),
                        };
                        ctrl.show_toast(&msg, ToastTone::Info);
                    }
                });
            });

            // Poll GitHub Device Flow until authorized, denied, expired, or cancelled
            let started = std::time::Instant::now();
            let max_wait = Duration::from_secs(dc.expires_in.clamp(60, 900));
            let mut interval_secs = dc.interval.max(5);

            loop {
                let sleep_steps = (interval_secs * 2).max(2);
                for _ in 0..sleep_steps {
                    if cancelled.load(Ordering::SeqCst) || started.elapsed() >= max_wait {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(500));
                }
                if cancelled.load(Ordering::SeqCst) {
                    return;
                }

                match poll_device_token(&dc.device_code) {
                    DevicePollOutcome::Pending => continue,
                    DevicePollOutcome::SlowDown(next_iv) => {
                        interval_secs = next_iv.max(interval_secs + 5);
                        continue;
                    }
                    DevicePollOutcome::Authorized(token) => {
                        match fetch_authenticated_session(&token) {
                            Ok(session) => {
                                let _ = save_github_session(&session);
                                let _ = fetch_avatar_to_cache(&session.avatar_url, &session.login);
                                let repos = fetch_user_public_repos(&session).unwrap_or_default();
                                DispatchQueue::main().exec_async(move || {
                                    ACTIVE_CONTROLLER.with(|cell| {
                                        if let Some(ref ctrl) = *cell.borrow() {
                                            let lang = ctrl.ivars().lang.get();
                                            let login = session.login.clone();
                                            invalidate_github_avatar_cache(&login);
                                            let repo_cnt = repos.len();
                                            {
                                                let mut draft = ctrl.ivars().submit_draft.borrow_mut();
                                                draft.github_handle = session.login.clone();
                                                if draft.author.trim().is_empty() {
                                                    draft.author = session.display_name().to_string();
                                                }
                                            }
                                            *ctrl.ivars().github_session.borrow_mut() = Some(session);
                                            *ctrl.ivars().github_repos.borrow_mut() = repos;
                                            ctrl.ivars().github_loading_repos.set(false);
                                            *ctrl.ivars().github_auth_flow.borrow_mut() =
                                                GitHubAuthFlow::Idle;
                                            ctrl.rebuild_ui();
                                            let msg = match lang {
                                                Lang::Zh => format!(
                                                    "GitHub 登录成功：欢迎 @{login}，已自动加载 {repo_cnt} 个公开仓库"
                                                ),
                                                Lang::En => format!(
                                                    "Signed in as @{login}; loaded {repo_cnt} public repo(s)"
                                                ),
                                            };
                                            ctrl.show_toast(&msg, ToastTone::Success);
                                        }
                                    });
                                });
                            }
                            Err(e) => {
                                DispatchQueue::main().exec_async(move || {
                                    ACTIVE_CONTROLLER.with(|cell| {
                                        if let Some(ref ctrl) = *cell.borrow() {
                                            *ctrl.ivars().github_auth_flow.borrow_mut() =
                                                GitHubAuthFlow::Idle;
                                            ctrl.rebuild_ui();
                                            ctrl.show_toast(&e, ToastTone::Warning);
                                        }
                                    });
                                });
                            }
                        }
                        return;
                    }
                    DevicePollOutcome::Expired => {
                        DispatchQueue::main().exec_async(move || {
                            ACTIVE_CONTROLLER.with(|cell| {
                                if let Some(ref ctrl) = *cell.borrow() {
                                    let lang = ctrl.ivars().lang.get();
                                    *ctrl.ivars().github_auth_flow.borrow_mut() =
                                        GitHubAuthFlow::Idle;
                                    ctrl.rebuild_ui();
                                    ctrl.show_toast(
                                        lang.pick(
                                            "GitHub 授权码已过期，请重新发起登录",
                                            "GitHub device code expired; please sign in again",
                                        ),
                                        ToastTone::Warning,
                                    );
                                }
                            });
                        });
                        return;
                    }
                    DevicePollOutcome::Denied => {
                        DispatchQueue::main().exec_async(move || {
                            ACTIVE_CONTROLLER.with(|cell| {
                                if let Some(ref ctrl) = *cell.borrow() {
                                    let lang = ctrl.ivars().lang.get();
                                    *ctrl.ivars().github_auth_flow.borrow_mut() =
                                        GitHubAuthFlow::Idle;
                                    ctrl.rebuild_ui();
                                    ctrl.show_toast(
                                        lang.pick(
                                            "你取消了 GitHub 授权",
                                            "GitHub authorization was declined",
                                        ),
                                        ToastTone::Info,
                                    );
                                }
                            });
                        });
                        return;
                    }
                    DevicePollOutcome::Error(err) => {
                        DispatchQueue::main().exec_async(move || {
                            ACTIVE_CONTROLLER.with(|cell| {
                                if let Some(ref ctrl) = *cell.borrow() {
                                    *ctrl.ivars().github_auth_flow.borrow_mut() =
                                        GitHubAuthFlow::Idle;
                                    ctrl.rebuild_ui();
                                    ctrl.show_toast(&err, ToastTone::Warning);
                                }
                            });
                        });
                        return;
                    }
                }
            }
        });
    }

    fn refresh_github_profile_and_repos_async(&self, interactive: bool) {
        let Some(existing) = self.ivars().github_session.borrow().clone() else {
            return;
        };
        if self.ivars().github_loading_repos.get() {
            return;
        }
        self.ivars().github_loading_repos.set(true);
        if interactive {
            self.rebuild_ui();
        }

        let token = existing.access_token.clone();
        std::thread::spawn(move || {
            let res = fetch_authenticated_session(&token).map(|session| {
                let _ = save_github_session(&session);
                let _ = fetch_avatar_to_cache(&session.avatar_url, &session.login);
                let repos = fetch_user_public_repos(&session).unwrap_or_default();
                (session, repos)
            });

            DispatchQueue::main().exec_async(move || {
                ACTIVE_CONTROLLER.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow() {
                        ctrl.ivars().github_loading_repos.set(false);
                        let lang = ctrl.ivars().lang.get();
                        match res {
                            Ok((session, repos)) => {
                                let cnt = repos.len();
                                invalidate_github_avatar_cache(&session.login);
                                {
                                    let prev_disp = ctrl
                                        .ivars()
                                        .github_session
                                        .borrow()
                                        .as_ref()
                                        .map(|s| (s.display_name().to_string(), s.login.clone()));
                                    let mut draft = ctrl.ivars().submit_draft.borrow_mut();
                                    let should_update_author = draft.author.trim().is_empty()
                                        || prev_disp.as_ref().is_some_and(|(d, l)| {
                                            draft.author == *d || draft.author == *l
                                        });
                                    if should_update_author {
                                        draft.author = session.display_name().to_string();
                                    }
                                    draft.github_handle = session.login.clone();
                                }
                                *ctrl.ivars().github_session.borrow_mut() = Some(session);
                                *ctrl.ivars().github_repos.borrow_mut() = repos;
                                ctrl.rebuild_ui();
                                if interactive {
                                    ctrl.show_toast(
                                        &match lang {
                                            Lang::Zh => {
                                                format!("已同步 GitHub 账号与 {cnt} 个公开仓库")
                                            }
                                            Lang::En => {
                                                format!("Synced GitHub profile & {cnt} public repo(s)")
                                            }
                                        },
                                        ToastTone::Success,
                                    );
                                }
                            }
                            Err(e) if e == "UNAUTHORIZED" => {
                                if let Some(prev) = ctrl.ivars().github_session.borrow().as_ref() {
                                    invalidate_github_avatar_cache(&prev.login);
                                }
                                clear_github_session();
                                *ctrl.ivars().github_session.borrow_mut() = None;
                                ctrl.ivars().github_repos.borrow_mut().clear();
                                ctrl.rebuild_ui();
                                if interactive {
                                    ctrl.show_toast(
                                        lang.pick(
                                            "GitHub 授权已失效，请重新登录",
                                            "GitHub token expired; please sign in again",
                                        ),
                                        ToastTone::Warning,
                                    );
                                }
                            }
                            Err(e) => {
                                ctrl.rebuild_ui();
                                if interactive {
                                    ctrl.show_toast(&e, ToastTone::Warning);
                                }
                            }
                        }
                    }
                });
            });
        });
    }

    fn sync_search_placeholder(&self) {
        let lang = self.ivars().lang.get();
        let placeholder = lang.pick("搜索", "Search");
        self.ivars()
            .search_field
            .setPlaceholderString(Some(&NSString::from_str(placeholder)));
    }

    fn on_search_changed(&self) {
        let query = self.ivars().search_field.stringValue().to_string();
        let changed = {
            let mut q = self.ivars().search_query.borrow_mut();
            if *q == query {
                false
            } else {
                *q = query;
                true
            }
        };
        if !changed {
            return;
        }
        *self.ivars().selected_detail_app_id.borrow_mut() = None;
        if !self.ivars().search_query.borrow().trim().is_empty()
            && matches!(
                self.ivars().active_tab.get(),
                NavTab::Settings | NavTab::Submit
            )
        {
            self.ivars().active_tab.set(NavTab::Featured);
            if let Some(mtm) = MainThreadMarker::new() {
                self.build_sidebar_nav(mtm);
            }
        }
        if let Some(mtm) = MainThreadMarker::new() {
            self.ivars().live_progress_views.borrow_mut().clear();
            self.build_content(mtm);
        }
    }

    fn launch_local_app(&self, name: &str, path: &std::path::Path) {
        let lang = self.ivars().lang.get();
        if has_quarantine_flag(path)
            && let Some(mtm) = MainThreadMarker::new()
        {
            let cmd = quarantine_fix_command(path);
            let body = match lang {
                Lang::Zh => format!(
                    "检测到 {name} 带有系统下载隔离标记，直接打开可能会弹出「Apple 无法验证恶意软件」拦截提示。\n\n修复命令：\n{cmd}"
                ),
                Lang::En => format!(
                    "{name} carries macOS com.apple.quarantine and may be blocked from opening.\n\nFix command:\n{cmd}"
                ),
            };
            match three_way_alert(
                &match lang {
                    Lang::Zh => format!("解除「{name}」隔离标记后打开？"),
                    Lang::En => format!("Clear Quarantine & Open {name}?"),
                },
                &body,
                lang.pick("解除隔离并打开", "Fix & Open"),
                lang.pick("复制修复命令", "Copy Command"),
                lang.pick("取消", "Cancel"),
                NSAlertStyle::Warning,
                mtm,
            ) {
                ThreeWayChoice::First => {
                    if let Err(err) = clear_quarantine_flag(path) {
                        let _ = copy_text_to_pasteboard(&cmd);
                        show_alert(
                            lang.pick("无法自动解除隔离", "Could Not Clear Automatically"),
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
                        return;
                    }
                    self.rescan_local_state();
                    self.rebuild_ui();
                }
                ThreeWayChoice::Second => {
                    let _ = copy_text_to_pasteboard(&cmd);
                    self.show_toast(
                        lang.pick("已复制 xattr 隔离修复命令", "Copied xattr fix command"),
                        ToastTone::Success,
                    );
                    return;
                }
                ThreeWayChoice::Cancel => return,
            }
        }

        match launch_app(path) {
            Ok(()) => {
                self.show_toast(
                    &match lang {
                        Lang::Zh => format!("正在打开 {name}"),
                        Lang::En => format!("Launching {name}"),
                    },
                    ToastTone::Success,
                );
            }
            Err(e) => {
                if let Some(mtm) = MainThreadMarker::new() {
                    let cmd = quarantine_fix_command(path);
                    match three_way_alert(
                        lang.pick("无法打开应用", "Failed to Launch App"),
                        &format!(
                            "{e}\n\n{}\n{cmd}",
                            lang.pick(
                                "若被 macOS 拦截，可尝试解除隔离标记或前往系统「隐私与安全性」点击「仍要打开」：",
                                "If blocked by macOS, clear quarantine or click 'Open Anyway' in Privacy & Security:"
                            )
                        ),
                        lang.pick("解除隔离并重试", "Clear Quarantine & Retry"),
                        lang.pick("打开隐私与安全性", "Open Privacy & Security"),
                        lang.pick("取消", "Cancel"),
                        NSAlertStyle::Warning,
                        mtm,
                    ) {
                        ThreeWayChoice::First => {
                            let _ = clear_quarantine_flag(path);
                            self.rescan_local_state();
                            if launch_app(path).is_ok() {
                                self.show_toast(
                                    &match lang {
                                        Lang::Zh => format!("已修复并打开 {name}"),
                                        Lang::En => format!("Fixed and launched {name}"),
                                    },
                                    ToastTone::Success,
                                );
                            } else {
                                let _ = copy_text_to_pasteboard(&cmd);
                                self.show_toast(
                                    lang.pick(
                                        "仍无法打开，已复制终端修复命令",
                                        "Still blocked; copied Terminal fix command",
                                    ),
                                    ToastTone::Warning,
                                );
                            }
                        }
                        ThreeWayChoice::Second => {
                            let _ = open_privacy_security_settings();
                        }
                        ThreeWayChoice::Cancel => {}
                    }
                }
            }
        }
    }

    fn show_release_notes_for(&self, spec: &ManagedAppSpec) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let lang = self.ivars().lang.get();
        let remote = self.ivars().remote_apps.borrow().get(&spec.id).cloned();
        let ver = remote
            .as_ref()
            .map(|r| r.version.as_str())
            .unwrap_or(&spec.fallback_version);
        let build_str = remote
            .as_ref()
            .and_then(|r| r.build)
            .map(|b| format!(" (build {b})"))
            .unwrap_or_default();
        let size_str = remote
            .as_ref()
            .and_then(|r| r.size_bytes)
            .map(|s| format!(" · {}", format_file_size(s)))
            .unwrap_or_default();
        let notes = remote
            .as_ref()
            .and_then(|r| r.notes.as_deref())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(lang.pick(
                "暂无详细更新说明，可前往 GitHub Releases 查看完整变更记录。",
                "No detailed release notes provided. Open GitHub Releases for full changelog.",
            ));

        let open_releases = !confirm_alert(
            &format!("{} v{ver}{build_str}{size_str}", spec.name),
            notes,
            lang.pick("好", "OK"),
            lang.pick("打开 GitHub Releases", "Open GitHub Releases"),
            NSAlertStyle::Informational,
            mtm,
        );
        if open_releases {
            let _ = open_external_url(&spec.releases_url);
            self.show_toast(
                &match lang {
                    Lang::Zh => format!("已打开 {} GitHub Releases", spec.name),
                    Lang::En => format!("Opened {} GitHub Releases", spec.name),
                },
                ToastTone::Info,
            );
        }
    }

    fn confirm_and_reinstall(&self, spec: ManagedAppSpec) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let lang = self.ivars().lang.get();
        if !spec.supports_verified_direct_install() {
            let _ = open_external_url(&spec.releases_url);
            self.show_toast(
                &match lang {
                    Lang::Zh => format!("已打开 {} Releases 页面", spec.name),
                    Lang::En => format!("Opened {} Releases page", spec.name),
                },
                ToastTone::Info,
            );
            return;
        }
        let latest_ver = self
            .ivars()
            .remote_apps
            .borrow()
            .get(&spec.id)
            .map(|r| r.version.clone())
            .unwrap_or_else(|| spec.fallback_version.clone());

        let confirmed = confirm_alert(
            &match lang {
                Lang::Zh => format!("重新下载并修复安装 {} v{latest_ver}？", spec.name),
                Lang::En => format!("Reinstall & Repair {} v{latest_ver}?", spec.name),
            },
            lang.pick(
                "将重新拉取最新 Ed25519 签名包（支持 .zip / .dmg）、校验 SHA-256 并原子替换 /Applications 中的应用，用户配置不受影响。",
                "Downloads the latest Ed25519-signed package (.zip or .dmg), verifies SHA-256, and atomically replaces the app while keeping preferences.",
            ),
            lang.pick("开始重装", "Reinstall"),
            lang.pick("取消", "Cancel"),
            NSAlertStyle::Informational,
            mtm,
        );
        if confirmed {
            self.start_install_or_upgrade(spec);
        }
    }

    fn confirm_and_uninstall(&self, spec: ManagedAppSpec) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let Some(local) = self.ivars().local_apps.borrow().get(&spec.id).cloned() else {
            return;
        };
        let lang = self.ivars().lang.get();
        let scan = scan_app_residuals(&spec);

        let title = match lang {
            Lang::Zh => format!("卸载 {}？", spec.name),
            Lang::En => format!("Uninstall {}?", spec.name),
        };

        let mode = if scan.items.is_empty() {
            let body = match lang {
                Lang::Zh => format!(
                    "将停止 {} 并把 {} 安全移入废纸篓（未检测到额外残留配置）。",
                    spec.name,
                    local.path.display()
                ),
                Lang::En => format!(
                    "Stops {} and moves {} safely to Trash (no extra residual data found).",
                    spec.name,
                    local.path.display()
                ),
            };
            if !confirm_alert(
                &title,
                &body,
                lang.pick("移入废纸篓", "Move to Trash"),
                lang.pick("取消", "Cancel"),
                NSAlertStyle::Warning,
                mtm,
            ) {
                return;
            }
            UninstallMode::AppOnly
        } else {
            let mut listing = String::new();
            for item in scan.items.iter().take(5) {
                listing.push_str(&format!(
                    "\n• {} ({})",
                    item.display_path,
                    format_file_size(item.size_bytes)
                ));
            }
            let body = match lang {
                Lang::Zh => format!(
                    "所有删除项均安全移入废纸篓，随时可还原。\n\n检测到 {} 项精确关联配置与缓存（共 {}）：{listing}",
                    scan.items.len(),
                    format_file_size(scan.total_bytes)
                ),
                Lang::En => format!(
                    "All removed items go safely to Trash and can be restored anytime.\n\nDetected {} exact config/cache item(s) ({}):{listing}",
                    scan.items.len(),
                    format_file_size(scan.total_bytes)
                ),
            };
            match three_way_alert(
                &title,
                &body,
                lang.pick("仅删除应用（保留配置）", "App Only (Keep Data)"),
                lang.pick("彻底卸载并清理数据", "Uninstall & Clean Data"),
                lang.pick("取消", "Cancel"),
                NSAlertStyle::Warning,
                mtm,
            ) {
                ThreeWayChoice::First => UninstallMode::AppOnly,
                ThreeWayChoice::Second => UninstallMode::AppAndData,
                ThreeWayChoice::Cancel => return,
            }
        };

        let residual_paths: Vec<std::path::PathBuf> =
            scan.items.into_iter().map(|i| i.path).collect();
        let app_id = spec.id.clone();
        let app_name = spec.name.clone();
        if !self.mark_quick_action_busy(&app_id) {
            return;
        }

        std::thread::spawn(move || {
            let res = uninstall_app_to_trash(&spec, &local.path, mode, &residual_paths);
            DispatchQueue::main().exec_async(move || {
                ACTIVE_CONTROLLER.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow() {
                        ctrl.clear_quick_action_busy(&app_id);
                        let lang = ctrl.ivars().lang.get();
                        match res {
                            Ok(report) => {
                                ctrl.rescan_local_state();
                                ctrl.rebuild_ui();
                                let msg = match (lang, mode) {
                                    (Lang::Zh, UninstallMode::AppAndData) => format!(
                                        "已彻底卸载 {app_name} 及 {} 项配置缓存（已移入废纸篓）",
                                        report.trashed_residuals
                                    ),
                                    (Lang::Zh, UninstallMode::AppOnly) => format!(
                                        "已将 {app_name} 安全移入废纸篓（用户配置已保留）"
                                    ),
                                    (Lang::En, UninstallMode::AppAndData) => format!(
                                        "Uninstalled {app_name} + {} item(s) safely to Trash",
                                        report.trashed_residuals
                                    ),
                                    (Lang::En, UninstallMode::AppOnly) => format!(
                                        "Moved {app_name} safely to Trash (kept user data)"
                                    ),
                                };
                                ctrl.show_toast(&msg, ToastTone::Success);
                            }
                            Err(e) => {
                                ctrl.rebuild_ui();
                                if let Some(mtm) = MainThreadMarker::new() {
                                    show_alert(
                                        lang.pick("卸载失败", "Uninstall Failed"),
                                        &e,
                                        NSAlertStyle::Warning,
                                        lang.pick("好", "OK"),
                                        mtm,
                                    );
                                }
                            }
                        }
                    }
                });
            });
        });
    }

    fn mark_quick_action_busy(&self, app_id: &str) -> bool {
        let inserted = self
            .ivars()
            .busy_quick_actions
            .borrow_mut()
            .insert(app_id.to_string());
        if inserted {
            self.rebuild_ui();
        }
        inserted
    }

    fn clear_quick_action_busy(&self, app_id: &str) {
        self.ivars().busy_quick_actions.borrow_mut().remove(app_id);
    }

    fn show_toast(&self, text: &str, tone: ToastTone) {
        let next_gen = self.ivars().toast_gen.get().wrapping_add(1);
        self.ivars().toast_gen.set(next_gen);
        *self.ivars().toast.borrow_mut() = Some(ToastState {
            text: text.to_string(),
            tone,
            generation: next_gen,
        });
        if let Some(mtm) = MainThreadMarker::new() {
            self.render_toast(mtm);
        }

        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(3800));
            DispatchQueue::main().exec_async(move || {
                ACTIVE_CONTROLLER.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow()
                        && ctrl.ivars().toast_gen.get() == next_gen
                    {
                        *ctrl.ivars().toast.borrow_mut() = None;
                        if let Some(mtm) = MainThreadMarker::new() {
                            ctrl.render_toast(mtm);
                        }
                    }
                });
            });
        });
    }

    fn render_toast(&self, mtm: MainThreadMarker) {
        let host = &self.ivars().toast_host;
        clear_subviews(host);
        let state = self.ivars().toast.borrow().clone();
        if let Some(t) = state {
            let _ = t.generation;
            let (pane_w, _, _, _) = self.content_metrics();
            let pill = make_floating_toast(&t.text, t.tone, pane_w, 4.0, mtm);
            host.addSubview(&pill);
            host.setHidden(false);
        } else {
            host.setHidden(true);
        }
    }

    pub fn refresh_all_async(&self, interactive: bool) {
        if self.ivars().is_refreshing.get() {
            return;
        }
        self.ivars().is_refreshing.set(true);
        self.rescan_local_state();
        self.rebuild_ui();

        let (ver, build, _) = current_bundle_info();
        std::thread::spawn(move || {
            let snap = fetch_all_updates_concurrent(ver, build);
            DispatchQueue::main().exec_async(move || {
                ACTIVE_CONTROLLER.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow() {
                        *ctrl.ivars().catalog.borrow_mut() = snap.catalog;
                        *ctrl.ivars().remote_apps.borrow_mut() = snap.remote_apps;
                        ctrl.ivars().synced_registry.set(snap.synced_registry);
                        ctrl.ivars().synced_website.set(snap.synced_website);
                        ctrl.ivars()
                            .verified_manifests
                            .set(snap.verified_manifests);
                        match snap.self_update {
                            SelfUpdateCheckResult::UpdateAvailable(m) => {
                                *ctrl.ivars().self_update.borrow_mut() = Some(m);
                            }
                            _ => {
                                *ctrl.ivars().self_update.borrow_mut() = None;
                            }
                        }
                        ctrl.ivars().is_refreshing.set(false);
                        clear_app_icon_cache();
                        ctrl.rescan_local_state();
                        ctrl.rebuild_ui();

                        if interactive {
                            let lang = ctrl.ivars().lang.get();
                            let (installed, updatable, _) = ctrl.count_summary();
                            let has_self = ctrl.ivars().self_update.borrow().is_some();
                            let total_updates = updatable + usize::from(has_self);
                            if total_updates > 0 {
                                ctrl.show_toast(
                                    &match lang {
                                        Lang::Zh => {
                                            format!("检查完成：发现 {total_updates} 项软件可更新")
                                        }
                                        Lang::En => format!(
                                            "Check complete: {total_updates} update(s) available"
                                        ),
                                    },
                                    ToastTone::Info,
                                );
                            } else if snap.synced_website || snap.verified_manifests > 0 {
                                ctrl.show_toast(
                                    &match lang {
                                        Lang::Zh => format!(
                                            "检查完成：已安装的 {installed} 款工具均为最新版本"
                                        ),
                                        Lang::En => format!(
                                            "All {installed} installed tool(s) are up to date"
                                        ),
                                    },
                                    ToastTone::Success,
                                );
                            } else {
                                ctrl.show_toast(
                                    lang.pick(
                                        "网络不可达，暂时显示本地缓存状态",
                                        "Network unreachable; showing local status",
                                    ),
                                    ToastTone::Warning,
                                );
                            }
                        }
                    }
                });
            });
        });
    }

    fn rescan_local_state(&self) {
        let specs = self.ivars().catalog.borrow().clone();
        let local = scan_local_apps(&specs);
        *self.ivars().local_apps.borrow_mut() = local;
    }

    fn app_by_tag(&self, tag: isize) -> Option<ManagedAppSpec> {
        let idx = usize::try_from(tag).ok()?;
        self.ivars().catalog.borrow().get(idx).cloned()
    }

    fn find_spec_by_id(&self, id: &str) -> Option<ManagedAppSpec> {
        self.ivars()
            .catalog
            .borrow()
            .iter()
            .find(|s| s.id == id)
            .cloned()
    }

    fn count_summary(&self) -> (usize, usize, usize) {
        let specs = self.ivars().catalog.borrow();
        let local = self.ivars().local_apps.borrow();
        let remote = self.ivars().remote_apps.borrow();
        let mut installed = 0usize;
        let mut updatable = 0usize;
        let mut missing = 0usize;
        for spec in specs.iter() {
            match evaluate_app_status(
                local.get(&spec.id),
                remote.get(&spec.id),
                &spec.fallback_version,
            ) {
                AppStatus::NotInstalled => missing += 1,
                AppStatus::UpToDate => installed += 1,
                AppStatus::UpdateAvailable { .. } => {
                    installed += 1;
                    updatable += 1;
                }
            }
        }
        (installed, updatable, missing)
    }

    fn enqueue_all_updatable(&self) {
        let ids: Vec<String> = {
            let specs = self.ivars().catalog.borrow();
            let local = self.ivars().local_apps.borrow();
            let remote = self.ivars().remote_apps.borrow();
            specs
                .iter()
                .filter(|spec| {
                    spec.supports_verified_direct_install()
                        && matches!(
                            evaluate_app_status(
                                local.get(&spec.id),
                                remote.get(&spec.id),
                                &spec.fallback_version
                            ),
                            AppStatus::UpdateAvailable { .. }
                        )
                })
                .map(|s| s.id.clone())
                .collect()
        };
        self.enqueue_batch(ids);
    }

    fn enqueue_all_missing(&self) {
        let ids: Vec<String> = {
            let specs = self.ivars().catalog.borrow();
            let local = self.ivars().local_apps.borrow();
            specs
                .iter()
                .filter(|spec| {
                    spec.supports_verified_direct_install() && !local.contains_key(&spec.id)
                })
                .map(|s| s.id.clone())
                .collect()
        };
        self.enqueue_batch(ids);
    }

    fn enqueue_batch(&self, ids: Vec<String>) {
        if ids.is_empty() {
            return;
        }
        {
            let mut q = self.ivars().queued_installs.borrow_mut();
            let active = self.ivars().active_tasks.borrow();
            for id in ids {
                if !active.contains_key(&id) && !q.contains(&id) {
                    q.push_back(id);
                }
            }
        }
        self.pump_install_queue();
    }

    fn pump_install_queue(&self) {
        if !self.ivars().active_tasks.borrow().is_empty() {
            return;
        }
        let next_id = self.ivars().queued_installs.borrow_mut().pop_front();
        if let Some(id) = next_id
            && let Some(spec) = self.find_spec_by_id(&id)
        {
            self.start_install_or_upgrade(spec);
        }
    }

    fn start_install_or_upgrade(&self, spec: ManagedAppSpec) {
        if self.ivars().active_tasks.borrow().contains_key(&spec.id) {
            return;
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        let preverified = self
            .ivars()
            .remote_apps
            .borrow()
            .get(&spec.id)
            .and_then(|r| r.verified_manifest.clone());

        self.ivars().active_tasks.borrow_mut().insert(
            spec.id.clone(),
            ActiveTaskState {
                stage: InstallStage::FetchingManifest,
                cancelled: Arc::clone(&cancelled),
            },
        );
        ACTIVE_TASK_COUNT.fetch_add(1, Ordering::SeqCst);
        self.rebuild_ui();

        let app_id = spec.id.clone();
        std::thread::spawn(move || {
            install_or_upgrade_app(spec, preverified, cancelled, move |stage| {
                let id_for_ui = app_id.clone();
                DispatchQueue::main().exec_async(move || {
                    ACTIVE_CONTROLLER.with(|cell| {
                        if let Some(ref ctrl) = *cell.borrow() {
                            ctrl.handle_install_stage(&id_for_ui, stage);
                        }
                    });
                });
            });
        });
    }

    fn handle_install_stage(&self, app_id: &str, stage: InstallStage) {
        let lang = self.ivars().lang.get();
        match stage {
            InstallStage::Downloading {
                received,
                total,
                speed,
            } => {
                if let Some(task) = self.ivars().active_tasks.borrow_mut().get_mut(app_id) {
                    task.stage = InstallStage::Downloading {
                        received,
                        total,
                        speed,
                    };
                }
                if let Some(refs) = self.ivars().live_progress_views.borrow().get(app_id) {
                    refs.bar.setIndeterminate(total == 0);
                    if total > 0 {
                        let pct = ((received as f64 / total as f64) * 100.0).clamp(0.0, 100.0);
                        refs.bar.setDoubleValue(pct);
                    }
                    let txt = match lang {
                        Lang::Zh => format!(
                            "正在下载 {} / {} · {}",
                            format_file_size(received),
                            format_file_size(total.max(received)),
                            format_speed(speed)
                        ),
                        Lang::En => format!(
                            "Downloading {} / {} · {}",
                            format_file_size(received),
                            format_file_size(total.max(received)),
                            format_speed(speed)
                        ),
                    };
                    refs.label.setStringValue(&NSString::from_str(&txt));
                }
            }
            InstallStage::FetchingManifest
            | InstallStage::Verifying
            | InstallStage::Extracting
            | InstallStage::Installing
            | InstallStage::PostSetup => {
                if let Some(task) = self.ivars().active_tasks.borrow_mut().get_mut(app_id) {
                    task.stage = stage.clone();
                }
                if let Some(refs) = self.ivars().live_progress_views.borrow().get(app_id) {
                    refs.bar.setIndeterminate(true);
                    unsafe { refs.bar.startAnimation(None) };
                    let txt = stage_label(&stage, lang);
                    refs.label.setStringValue(&NSString::from_str(&txt));
                }
            }
            InstallStage::Completed { version } => {
                self.ivars().active_tasks.borrow_mut().remove(app_id);
                ACTIVE_TASK_COUNT.fetch_sub(1, Ordering::SeqCst);
                let name = self
                    .find_spec_by_id(app_id)
                    .map(|s| s.name)
                    .unwrap_or_else(|| app_id.to_string());
                let msg = match lang {
                    Lang::Zh => format!("{name} v{version} 已通过 Ed25519 校验并安装就绪"),
                    Lang::En => format!("{name} v{version} verified via Ed25519 and installed"),
                };
                self.rescan_local_state();
                self.rebuild_ui();
                self.show_toast(&msg, ToastTone::Success);
                self.pump_install_queue();
                self.terminate_if_window_closed_and_idle();
            }
            InstallStage::Cancelled => {
                self.ivars().active_tasks.borrow_mut().remove(app_id);
                ACTIVE_TASK_COUNT.fetch_sub(1, Ordering::SeqCst);
                self.rebuild_ui();
                self.show_toast(
                    lang.pick("已取消安装任务", "Installation cancelled"),
                    ToastTone::Info,
                );
                self.pump_install_queue();
                self.terminate_if_window_closed_and_idle();
            }
            InstallStage::Failed(err) => {
                self.ivars().active_tasks.borrow_mut().remove(app_id);
                ACTIVE_TASK_COUNT.fetch_sub(1, Ordering::SeqCst);
                self.rebuild_ui();
                if let Some(mtm) = MainThreadMarker::new() {
                    let name = self
                        .find_spec_by_id(app_id)
                        .map(|s| s.name)
                        .unwrap_or_else(|| app_id.to_string());
                    show_alert(
                        &match lang {
                            Lang::Zh => format!("安装 {name} 失败"),
                            Lang::En => format!("Failed to Install {name}"),
                        },
                        &err,
                        NSAlertStyle::Warning,
                        lang.pick("好", "OK"),
                        mtm,
                    );
                }
                self.pump_install_queue();
                self.terminate_if_window_closed_and_idle();
            }
        }
    }

    fn terminate_if_window_closed_and_idle(&self) {
        if !has_active_tasks()
            && !self.ivars().window.isVisible()
            && let Some(mtm) = MainThreadMarker::new()
        {
            NSApplication::sharedApplication(mtm).terminate(None);
        }
    }

    fn check_misthub_self_update_interactive(&self) {
        if self.ivars().is_checking_self_update.get() || self.ivars().is_applying_self_update.get()
        {
            return;
        }
        self.ivars().is_checking_self_update.set(true);
        self.rebuild_ui();

        let (cur_ver, cur_build, _) = current_bundle_info();
        std::thread::spawn(move || {
            let res = check_misthub_self_update_blocking(&cur_ver, cur_build);
            DispatchQueue::main().exec_async(move || {
                ACTIVE_CONTROLLER.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow() {
                        ctrl.ivars().is_checking_self_update.set(false);
                        let lang = ctrl.ivars().lang.get();
                        let Some(mtm) = MainThreadMarker::new() else {
                            return;
                        };
                        match res {
                            SelfUpdateCheckResult::UpdateAvailable(manifest) => {
                                *ctrl.ivars().self_update.borrow_mut() = Some(manifest.clone());
                                ctrl.rebuild_ui();
                                let apply = confirm_alert(
                                    &format!(
                                        "MistHub v{} {}",
                                        manifest.version,
                                        lang.pick("已发布", "is Available")
                                    ),
                                    &format!(
                                        "{}\n\n{}",
                                        lang.pick(
                                            "MistHub 将自动下载并校验 Ed25519 签名，完成 APFS 原子替换后自动重启。",
                                            "MistHub will download, verify Ed25519 & SHA-256, atomically replace itself, and relaunch."
                                        ),
                                        manifest.notes
                                    ),
                                    lang.pick("立即更新并重启", "Update & Relaunch"),
                                    lang.pick("稍后", "Later"),
                                    NSAlertStyle::Informational,
                                    mtm,
                                );
                                if apply {
                                    ctrl.apply_misthub_self_update(manifest);
                                }
                            }
                            SelfUpdateCheckResult::UpToDate => {
                                *ctrl.ivars().self_update.borrow_mut() = None;
                                ctrl.rebuild_ui();
                                ctrl.show_toast(
                                    &match lang {
                                        Lang::Zh => format!("MistHub v{cur_ver} 已是最新版本"),
                                        Lang::En => format!("MistHub v{cur_ver} is up to date"),
                                    },
                                    ToastTone::Success,
                                );
                            }
                            SelfUpdateCheckResult::NotConfiguredYet => {
                                ctrl.rebuild_ui();
                                let open_rel = !confirm_alert(
                                    lang.pick("MistHub 本地预览版", "MistHub Local Preview"),
                                    &match lang {
                                        Lang::Zh => format!(
                                            "当前为 MistHub v{cur_ver} (build {cur_build}) 首个本地构建版，尚未绑定线上 Ed25519 发布公钥。\n\n使用 `misthub-sign keygen` 生成签名密钥并发布至 MistRipple/misthub-releases 后，此处即可一键校验并热更新 MistHub 自身。"
                                        ),
                                        Lang::En => format!(
                                            "Running MistHub v{cur_ver} (build {cur_build}) local preview before first signed public release.\n\nOnce a release key is generated with `misthub-sign keygen` and published to MistRipple/misthub-releases, MistHub will self-update atomically here."
                                        ),
                                    },
                                    lang.pick("好", "OK"),
                                    lang.pick("打开 MistRipple 主页", "Open MistRipple"),
                                    NSAlertStyle::Informational,
                                    mtm,
                                );
                                if open_rel {
                                    let _ = open_external_url(GITHUB_ORG_URL);
                                }
                            }
                            SelfUpdateCheckResult::Failed(e) => {
                                ctrl.rebuild_ui();
                                let open_rel = !confirm_alert(
                                    lang.pick(
                                        "检查 MistHub 更新失败",
                                        "MistHub Update Check Failed",
                                    ),
                                    &e,
                                    lang.pick("好", "OK"),
                                    lang.pick("前往 Releases", "Open Releases"),
                                    NSAlertStyle::Warning,
                                    mtm,
                                );
                                if open_rel {
                                    let _ = open_external_url(MISTHUB_RELEASES_PAGE_URL);
                                }
                            }
                        }
                    }
                });
            });
        });
    }

    fn apply_misthub_self_update(&self, manifest: UpdateManifest) {
        if self.ivars().is_applying_self_update.get() {
            return;
        }
        let lang = self.ivars().lang.get();
        let (_, _, bundle_path) = current_bundle_info();
        self.ivars().is_applying_self_update.set(true);
        ACTIVE_TASK_COUNT.fetch_add(1, Ordering::SeqCst);
        self.rebuild_ui();
        self.show_toast(
            lang.pick(
                "正在下载并校验 MistHub 更新包，完成后将自动重启…",
                "Downloading & verifying MistHub update; will relaunch automatically…",
            ),
            ToastTone::Info,
        );

        std::thread::spawn(move || {
            let res = stage_and_spawn_misthub_self_update(&manifest, &bundle_path);
            DispatchQueue::main().exec_async(move || {
                ACTIVE_CONTROLLER.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow() {
                        ctrl.ivars().is_applying_self_update.set(false);
                        ACTIVE_TASK_COUNT.fetch_sub(1, Ordering::SeqCst);
                        let lang = ctrl.ivars().lang.get();
                        match res {
                            Ok(()) => {
                                if let Some(mtm) = MainThreadMarker::new() {
                                    NSApplication::sharedApplication(mtm).terminate(None);
                                }
                            }
                            Err(e) => {
                                ctrl.rebuild_ui();
                                if let Some(mtm) = MainThreadMarker::new() {
                                    show_alert(
                                        lang.pick(
                                            "MistHub 自更新失败",
                                            "MistHub Self-Update Failed",
                                        ),
                                        &e,
                                        NSAlertStyle::Warning,
                                        lang.pick("好", "OK"),
                                        mtm,
                                    );
                                }
                            }
                        }
                    }
                });
            });
        });
    }

    // -----------------------------------------------------------------------
    // Authentic Apple Mac App Store Rendering
    // -----------------------------------------------------------------------

    fn rebuild_ui(&self) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        self.ivars().live_progress_views.borrow_mut().clear();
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
        let (installed_count, updatable_count, _) = self.count_summary();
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

    fn trigger_audited_script(&self, encoded: isize) {
        let app_tag = encoded >> 16;
        let script_idx = (encoded & 0xFFFF) as usize;
        let Some(spec) = self.app_by_tag(app_tag) else {
            return;
        };
        let Some(script) = spec.audited_scripts.get(script_idx).cloned() else {
            return;
        };
        let lang = self.ivars().lang.get();
        let Some(local) = self.ivars().local_apps.borrow().get(&spec.id).cloned() else {
            self.show_toast(
                lang.pick(
                    "请先安装该应用，再运行其辅助脚本",
                    "Install the app first before running its helper script",
                ),
                ToastTone::Warning,
            );
            return;
        };
        if !self.mark_quick_action_busy(&spec.id) {
            return;
        }
        self.show_toast(
            lang.pick(
                "正在拉取并校验已审核脚本的 SHA-256…",
                "Fetching & verifying SHA-256 of audited script…",
            ),
            ToastTone::Info,
        );

        let app_id = spec.id.clone();
        let app_name = spec.name.clone();
        let app_path = local.path;
        std::thread::spawn(move || {
            let verified = fetch_and_verify_audited_script(&script);
            DispatchQueue::main().exec_async(move || {
                ACTIVE_CONTROLLER.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow() {
                        ctrl.clear_quick_action_busy(&app_id);
                        ctrl.rebuild_ui();
                        let lang = ctrl.ivars().lang.get();
                        let Some(mtm) = MainThreadMarker::new() else {
                            return;
                        };
                        match verified {
                            Ok(source) => {
                                let preview = if source.chars().count() > 900 {
                                    let cut: String = source.chars().take(900).collect();
                                    format!("{cut}\n…（内容过长，可点击「复制完整脚本」查看全文）")
                                } else {
                                    source.clone()
                                };
                                let sha_short = &script.sha256[..16.min(script.sha256.len())];
                                let body = match lang {
                                    Lang::Zh => format!(
                                        "⚠️ 安全风险提示：即将执行开发者提交并经 MistHub 特别审核的辅助脚本。\n脚本在你的用户权限下运行，请在确认前仔细核对下方完整源码。\n\n用途：{}\n文件：{}\nSHA-256：{sha_short}…（已通过完整性校验）\n\n----- 脚本源码预览 -----\n{preview}",
                                        script.description(lang),
                                        script.script_path,
                                    ),
                                    Lang::En => format!(
                                        "⚠️ Security Warning: You are about to run an audited helper script submitted by the developer and reviewed by MistHub.\nIt runs with your user permissions — inspect the full source below before continuing.\n\nPurpose: {}\nFile: {}\nSHA-256: {sha_short}… (verified)\n\n----- Script Source -----\n{preview}",
                                        script.description(lang),
                                        script.script_path,
                                    ),
                                };
                                match three_way_alert(
                                    &match lang {
                                        Lang::Zh => format!(
                                            "确认执行「{app_name}」辅助脚本：{}？",
                                            script.title(lang)
                                        ),
                                        Lang::En => format!(
                                            "Run Helper Script for {app_name}: {}?",
                                            script.title(lang)
                                        ),
                                    },
                                    &body,
                                    lang.pick("确认执行脚本", "Run Script"),
                                    lang.pick("复制完整脚本", "Copy Full Script"),
                                    lang.pick("取消", "Cancel"),
                                    NSAlertStyle::Critical,
                                    mtm,
                                ) {
                                    ThreeWayChoice::First => {
                                        if !ctrl.mark_quick_action_busy(&app_id) {
                                            return;
                                        }
                                        let run_id = app_id.clone();
                                        let run_title = script.title(lang).to_string();
                                        std::thread::spawn(move || {
                                            let exec_res = execute_audited_script(
                                                &source, &app_path, &run_id,
                                            );
                                            DispatchQueue::main().exec_async(move || {
                                                ACTIVE_CONTROLLER.with(|cell| {
                                                    if let Some(ref c) = *cell.borrow() {
                                                        c.clear_quick_action_busy(&run_id);
                                                        c.rescan_local_state();
                                                        c.rebuild_ui();
                                                        let l = c.ivars().lang.get();
                                                        match exec_res {
                                                            Ok(msg) => {
                                                                if msg.contains('\n')
                                                                    || msg.chars().count() > 64
                                                                {
                                                                    if let Some(m) =
                                                                        MainThreadMarker::new()
                                                                    {
                                                                        let copied = confirm_alert(
                                                                            &format!(
                                                                                "{}：{run_title}",
                                                                                l.pick(
                                                                                    "脚本执行完成",
                                                                                    "Script Completed"
                                                                                )
                                                                            ),
                                                                            &msg,
                                                                            l.pick(
                                                                                "复制输出",
                                                                                "Copy Output",
                                                                            ),
                                                                            l.pick("好", "OK"),
                                                                            NSAlertStyle::Informational,
                                                                            m,
                                                                        );
                                                                        if copied {
                                                                            let _ =
                                                                                copy_text_to_pasteboard(
                                                                                    &msg,
                                                                                );
                                                                            c.show_toast(
                                                                                l.pick(
                                                                                    "已复制脚本输出",
                                                                                    "Copied script output",
                                                                                ),
                                                                                ToastTone::Info,
                                                                            );
                                                                        }
                                                                    }
                                                                } else {
                                                                    c.show_toast(
                                                                        &format!(
                                                                            "✓ {run_title}：{msg}"
                                                                        ),
                                                                        ToastTone::Success,
                                                                    );
                                                                }
                                                            }
                                                            Err(err) => {
                                                                if let Some(m) =
                                                                    MainThreadMarker::new()
                                                                {
                                                                    show_alert(
                                                                        l.pick(
                                                                            "脚本执行失败",
                                                                            "Script Failed",
                                                                        ),
                                                                        &err,
                                                                        NSAlertStyle::Warning,
                                                                        l.pick("好", "OK"),
                                                                        m,
                                                                    );
                                                                }
                                                            }
                                                        }
                                                    }
                                                });
                                            });
                                        });
                                    }
                                    ThreeWayChoice::Second => {
                                        let _ = copy_text_to_pasteboard(&source);
                                        ctrl.show_toast(
                                            lang.pick(
                                                "已复制完整脚本源码到剪贴板，可自行审阅",
                                                "Copied full script source to clipboard",
                                            ),
                                            ToastTone::Info,
                                        );
                                    }
                                    ThreeWayChoice::Cancel => {}
                                }
                            }
                            Err(err) => {
                                show_alert(
                                    lang.pick("脚本校验失败（已拦截）", "Script Blocked"),
                                    &err,
                                    NSAlertStyle::Warning,
                                    lang.pick("好", "OK"),
                                    mtm,
                                );
                            }
                        }
                    }
                });
            });
        });
    }

    fn prefetch_detail_screenshots_async(&self, spec: &ManagedAppSpec) {
        if spec.screenshots.is_empty() {
            return;
        }
        let app_id = spec.id.clone();
        if !self
            .ivars()
            .loading_screenshots
            .borrow_mut()
            .insert(app_id.clone())
        {
            return;
        }
        let urls: Vec<String> = spec.screenshots.iter().take(5).cloned().collect();
        std::thread::spawn(move || {
            let mut any_new = false;
            for (idx, url) in urls.iter().enumerate() {
                if fetch_screenshot_to_cache(&app_id, idx, url).is_some() {
                    any_new = true;
                }
            }
            DispatchQueue::main().exec_async(move || {
                ACTIVE_CONTROLLER.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow() {
                        ctrl.ivars().loading_screenshots.borrow_mut().remove(&app_id);
                        if any_new
                            && ctrl
                                .ivars()
                                .selected_detail_app_id
                                .borrow()
                                .as_deref()
                                == Some(app_id.as_str())
                        {
                            ctrl.rebuild_ui();
                        }
                    }
                });
            });
        });
    }

    fn animate_carousel_by(&self, dir: f64) {
        let Some(scroll) = self.ivars().detail_carousel_scroll.borrow().clone() else {
            return;
        };
        let clip = scroll.contentView();
        let cur = clip.bounds().origin;
        let vis_w = clip.bounds().size.width;
        let doc_w = scroll
            .documentView()
            .map(|d| d.frame().size.width)
            .unwrap_or(vis_w);
        let max_x = (doc_w - vis_w).max(0.0);
        let step = self.ivars().detail_carousel_step.get().max(260.0);
        let target_x = (cur.x + dir * step).clamp(0.0, max_x);
        if (target_x - cur.x).abs() < 1.0 {
            return;
        }
        NSAnimationContext::beginGrouping();
        let ctx = NSAnimationContext::currentContext();
        ctx.setDuration(0.28);
        ctx.setAllowsImplicitAnimation(true);
        let anim_clip = clip.animator();
        anim_clip.setBoundsOrigin(CGPoint::new(target_x, cur.y));
        NSAnimationContext::endGrouping();
    }

    fn animate_gallery_by(&self, delta: isize) {
        let Some((app_id, cur_idx)) = self.ivars().lightbox_screenshot.borrow().clone() else {
            return;
        };
        let total = self
            .ivars()
            .catalog
            .borrow()
            .iter()
            .find(|s| s.id == app_id)
            .map(|s| s.screenshots.len().min(5))
            .unwrap_or(0);
        if total <= 1 {
            return;
        }
        let step = self.ivars().detail_carousel_step.get().max(300.0);
        let synced_idx = self
            .ivars()
            .detail_carousel_scroll
            .borrow()
            .as_ref()
            .map(|scroll| {
                let x = scroll.contentView().bounds().origin.x;
                ((x / step).round() as isize).clamp(0, (total as isize) - 1) as usize
            })
            .unwrap_or(cur_idx);
        let next_idx = if delta < 0 {
            synced_idx.saturating_sub(1)
        } else {
            (synced_idx + 1).min(total - 1)
        };
        *self.ivars().lightbox_screenshot.borrow_mut() = Some((app_id, next_idx));

        if let Some(scroll) = self.ivars().detail_carousel_scroll.borrow().clone() {
            let clip = scroll.contentView();
            let cur = clip.bounds().origin;
            let vis_w = clip.bounds().size.width;
            let doc_w = scroll
                .documentView()
                .map(|d| d.frame().size.width)
                .unwrap_or(vis_w);
            let max_x = (doc_w - vis_w).max(0.0);
            let target_x = ((next_idx as f64) * step).clamp(0.0, max_x);
            if (target_x - cur.x).abs() < 0.5 {
                return;
            }

            NSAnimationContext::beginGrouping();
            let ctx = NSAnimationContext::currentContext();
            ctx.setDuration(0.30);
            ctx.setAllowsImplicitAnimation(true);
            clip.animator().setBoundsOrigin(CGPoint::new(target_x, cur.y));
            NSAnimationContext::endGrouping();
        }
    }

    fn build_screenshot_gallery_pane(
        &self,
        host: &HubFlippedView,
        spec: &ManagedAppSpec,
        cat_idx: usize,
        active_idx: usize,
        mtm: MainThreadMarker,
    ) {
        let tag = cat_idx as isize;
        let lang = self.ivars().lang.get();
        let target: &AnyObject = self;
        let (pane_w, win_h, _, _) = self.content_metrics();
        let local = self.ivars().local_apps.borrow().get(&spec.id).cloned();
        let remote = self.ivars().remote_apps.borrow().get(&spec.id).cloned();
        let is_busy = self.ivars().busy_quick_actions.borrow().contains(&spec.id);
        let status = evaluate_app_status(local.as_ref(), remote.as_ref(), &spec.fallback_version);

        let shots: Vec<&String> = spec.screenshots.iter().take(5).collect();
        if shots.is_empty() {
            *self.ivars().lightbox_screenshot.borrow_mut() = None;
            return;
        }
        let active_idx = active_idx.min(shots.len() - 1);

        // -------------------------------------------------------------------
        // Top Mac App Store Gallery Toolbar: (<) Back | [icon] App Name | [Get/Open]
        // -------------------------------------------------------------------
        let top_h = 58.0;

        let back_bg = HubCardView::new(
            CGRect::new(CGPoint::new(18.0, 14.0), CGSize::new(30.0, 30.0)),
            SurfaceStyle::Pill {
                r: 0.5,
                g: 0.5,
                b: 0.55,
                alpha: 0.22,
            },
            false,
            mtm,
        );
        let back_btn = make_symbol_button(
            "chevron.left",
            lang.pick("返回应用详情", "Back to App"),
            CGRect::new(CGPoint::ZERO, CGSize::new(30.0, 30.0)),
            0,
            Some(&NSColor::labelColor()),
            target,
            objc2::sel!(hubLightboxClose:),
            mtm,
        );
        back_bg.addSubview(&back_btn);
        host.addSubview(&back_bg);

        // Center: tiny 20×20 app icon + bold app name (exact Mac App Store header)
        let title_lbl = make_bold_title(&spec.name, 14.0, mtm);
        title_lbl.sizeToFit();
        let tw = title_lbl.frame().size.width.min(pane_w - 260.0);
        let center_w = 20.0 + 8.0 + tw;
        let center_x = ((pane_w - center_w) * 0.5).max(64.0);

        let mini_icon = NSImageView::initWithFrame(
            NSImageView::alloc(mtm),
            CGRect::new(CGPoint::new(center_x, 19.0), CGSize::new(20.0, 20.0)),
        );
        mini_icon.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        if let Some(img) = resolve_app_icon(&spec.id, local.as_ref().map(|l| l.path.as_path())) {
            mini_icon.setImage(Some(&img));
        }
        host.addSubview(&mini_icon);

        title_lbl.setFrame(CGRect::new(
            CGPoint::new(center_x + 28.0, 20.0),
            CGSize::new(tw + 4.0, 19.0),
        ));
        host.addSubview(&title_lbl);

        // Right: primary action capsule (Get / Update / Open)
        let (primary_title, primary_w) = match status {
            AppStatus::NotInstalled if !spec.supports_verified_direct_install() => {
                (lang.pick("官网下载", "Website"), 88.0)
            }
            AppStatus::NotInstalled => (lang.pick("获取", "Get"), 72.0),
            AppStatus::UpdateAvailable { .. } => (lang.pick("更新", "Update"), 72.0),
            AppStatus::UpToDate => (lang.pick("打开", "Open"), 72.0),
        };
        let primary_btn = HubCapsuleButton::new(
            primary_title,
            CGRect::new(
                CGPoint::new(pane_w - 18.0 - primary_w, 15.0),
                CGSize::new(primary_w, 28.0),
            ),
            CapsuleTone::PrimaryAccent,
            13.0,
            tag,
            target,
            objc2::sel!(hubPrimaryAppAction:),
            mtm,
        );
        primary_btn.set_enabled(!is_busy);
        host.addSubview(&primary_btn);

        // -------------------------------------------------------------------
        // Full-Pane Horizontal Gallery with Prev/Next Peeking on Left & Right Edges
        // -------------------------------------------------------------------
        let stage_y = top_h + 6.0;
        let stage_h = (win_h - stage_y - 24.0).max(260.0);
        let edge_pad = 34.0;
        let slide_gap = 18.0;
        let slide_w = (pane_w - edge_pad * 2.0).max(360.0);
        let step = slide_w + slide_gap;
        self.ivars().detail_carousel_step.set(step);

        let doc_w = edge_pad * 2.0
            + (shots.len() as f64) * slide_w
            + (shots.len().saturating_sub(1) as f64) * slide_gap;

        let g_scroll = NSScrollView::initWithFrame(
            NSScrollView::alloc(mtm),
            CGRect::new(CGPoint::new(0.0, stage_y), CGSize::new(pane_w, stage_h)),
        );
        g_scroll.setDrawsBackground(false);
        g_scroll.setHasVerticalScroller(false);
        g_scroll.setHasHorizontalScroller(shots.len() > 1);
        g_scroll.setAutohidesScrollers(true);
        g_scroll.setScrollerStyle(NSScrollerStyle::Overlay);

        let g_doc = HubFlippedView::new(
            CGRect::new(CGPoint::ZERO, CGSize::new(doc_w.max(pane_w), stage_h)),
            mtm,
        );

        let is_loading = self.ivars().loading_screenshots.borrow().contains(&spec.id);
        for (idx, shot_url) in shots.iter().enumerate() {
            let sx = edge_pad + (idx as f64) * step;
            if let Some(img) = cached_screenshot_image(&spec.id, idx, shot_url) {
                let isz = img.size();
                let ratio = if isz.width > 1.0 && isz.height > 1.0 {
                    isz.width / isz.height
                } else {
                    16.0 / 10.0
                };
                let (fit_w, fit_h) = if slide_w / stage_h > ratio {
                    (stage_h * ratio, stage_h)
                } else {
                    (slide_w, slide_w / ratio)
                };
                // Tight edge-to-edge frame around the exact screenshot aspect ratio (zero dead bars)
                let slide = HubCardView::new(
                    CGRect::new(
                        CGPoint::new(sx + (slide_w - fit_w) * 0.5, (stage_h - fit_h) * 0.5),
                        CGSize::new(fit_w, fit_h),
                    ),
                    SurfaceStyle::ScreenshotFrame,
                    true,
                    mtm,
                );
                let iv = NSImageView::initWithFrame(
                    NSImageView::alloc(mtm),
                    CGRect::new(CGPoint::ZERO, CGSize::new(fit_w, fit_h)),
                );
                iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
                iv.setImage(Some(&img));
                slide.addSubview(&iv);
                g_doc.addSubview(&slide);
            } else {
                let slide = HubCardView::new(
                    CGRect::new(CGPoint::new(sx, 0.0), CGSize::new(slide_w, stage_h)),
                    SurfaceStyle::ScreenshotFrame,
                    true,
                    mtm,
                );
                let loading_lbl = make_colored_label(
                    if is_loading {
                        lang.pick("正在加载高清原图…", "Loading screenshot…")
                    } else {
                        lang.pick("图片加载中", "Screenshot")
                    },
                    13.0,
                    false,
                    &NSColor::secondaryLabelColor(),
                    mtm,
                );
                loading_lbl.setAlignment(NSTextAlignment::Center);
                loading_lbl.setFrame(CGRect::new(
                    CGPoint::new(20.0, stage_h * 0.5 - 10.0),
                    CGSize::new(slide_w - 40.0, 20.0),
                ));
                slide.addSubview(&loading_lbl);
                g_doc.addSubview(&slide);
            }
        }

        g_scroll.setDocumentView(Some(&g_doc));
        // Immediately center the clicked screenshot (leaving prev/next peeking naturally on both sides!)
        let max_x = (doc_w - pane_w).max(0.0);
        let init_x = ((active_idx as f64) * step).clamp(0.0, max_x);
        g_scroll.contentView().scrollToPoint(CGPoint::new(init_x, 0.0));
        g_scroll.reflectScrolledClipView(&g_scroll.contentView());

        *self.ivars().detail_carousel_scroll.borrow_mut() = Some(g_scroll.clone());
        host.addSubview(&g_scroll);

        // Clean frosted vertical ‹ / › buttons overlaid on left & right edges (exact Mac App Store!)
        if shots.len() > 1 {
            let chev_w = 28.0;
            let chev_h = 54.0;
            let chev_y = stage_y + (stage_h - chev_h) * 0.5;

            let l_bg = HubCardView::new(
                CGRect::new(CGPoint::new(12.0, chev_y), CGSize::new(chev_w, chev_h)),
                SurfaceStyle::CarouselChevron,
                false,
                mtm,
            );
            let l_btn = make_symbol_button(
                "chevron.left",
                lang.pick("上一张", "Previous"),
                CGRect::new(CGPoint::ZERO, CGSize::new(chev_w, chev_h)),
                0,
                Some(&NSColor::whiteColor()),
                target,
                objc2::sel!(hubLightboxPrev:),
                mtm,
            );
            l_bg.addSubview(&l_btn);
            host.addSubview(&l_bg);

            let r_bg = HubCardView::new(
                CGRect::new(
                    CGPoint::new(pane_w - 12.0 - chev_w, chev_y),
                    CGSize::new(chev_w, chev_h),
                ),
                SurfaceStyle::CarouselChevron,
                false,
                mtm,
            );
            let r_btn = make_symbol_button(
                "chevron.right",
                lang.pick("下一张", "Next"),
                CGRect::new(CGPoint::ZERO, CGSize::new(chev_w, chev_h)),
                0,
                Some(&NSColor::whiteColor()),
                target,
                objc2::sel!(hubLightboxNext:),
                mtm,
            );
            r_bg.addSubview(&r_btn);
            host.addSubview(&r_bg);
        }
    }

    fn build_app_detail_pane(&self, host: &HubFlippedView, app_id: &str, mtm: MainThreadMarker) {
        let Some((cat_idx, spec)) = self
            .ivars()
            .catalog
            .borrow()
            .iter()
            .enumerate()
            .find(|(_, s)| s.id == app_id)
            .map(|(i, s)| (i, s.clone()))
        else {
            return;
        };

        // If a screenshot is zoomed, transition cleanly to the Mac App Store Full-Pane Gallery Page!
        if let Some((ref lb_id, lb_idx)) = self.ivars().lightbox_screenshot.borrow().clone()
            && lb_id == &spec.id
            && !spec.screenshots.is_empty()
        {
            self.build_screenshot_gallery_pane(host, &spec, cat_idx, lb_idx, mtm);
            return;
        }

        let tag = cat_idx as isize;
        let lang = self.ivars().lang.get();
        let target: &AnyObject = self;
        let (pane_w, win_h, pad_x, card_w) = self.content_metrics();
        let local = self.ivars().local_apps.borrow().get(&spec.id).cloned();
        let remote = self.ivars().remote_apps.borrow().get(&spec.id).cloned();
        let active_task = self.ivars().active_tasks.borrow().get(&spec.id).cloned();
        let is_busy = self.ivars().busy_quick_actions.borrow().contains(&spec.id);
        let status = evaluate_app_status(local.as_ref(), remote.as_ref(), &spec.fallback_version);

        // Clean borderless Mac App Store back button at top-left
        let back_btn = NSButton::initWithFrame(
            NSButton::alloc(mtm),
            CGRect::new(CGPoint::new(pad_x - 4.0, 20.0), CGSize::new(96.0, 26.0)),
        );
        back_btn.setBordered(false);
        back_btn.setTitle(&NSString::from_str(lang.pick("‹ 返回", "‹ Back")));
        back_btn.setFont(Some(&NSFont::systemFontOfSize_weight(13.5, unsafe {
            objc2_app_kit::NSFontWeightMedium
        })));
        back_btn.setAlignment(NSTextAlignment::Left);
        back_btn.setContentTintColor(Some(&NSColor::controlAccentColor()));
        unsafe {
            back_btn.setTarget(Some(target));
            back_btn.setAction(Some(objc2::sel!(hubCloseAppDetail:)));
        }
        host.addSubview(&back_btn);

        let scroll_y = 52.0;
        let scroll_h = win_h - scroll_y;
        let scroll = NSScrollView::initWithFrame(
            NSScrollView::alloc(mtm),
            CGRect::new(CGPoint::new(0.0, scroll_y), CGSize::new(pane_w, scroll_h)),
        );
        scroll.setDrawsBackground(false);
        let doc = HubFlippedView::new(
            CGRect::new(CGPoint::ZERO, CGSize::new(pane_w, scroll_h)),
            mtm,
        );
        let mut y = 6.0;

        // -------------------------------------------------------------------
        // 1. Clean Apple App Store Header directly on canvas (no boxy card!)
        // -------------------------------------------------------------------
        let icon_sz = 96.0;
        let icon_v = NSImageView::initWithFrame(
            NSImageView::alloc(mtm),
            CGRect::new(CGPoint::new(pad_x, y), CGSize::new(icon_sz, icon_sz)),
        );
        icon_v.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        if let Some(img) = resolve_app_icon(&spec.id, local.as_ref().map(|l| l.path.as_path())) {
            icon_v.setImage(Some(&img));
        } else if let Some(sym) = sf_symbol("app.fill", 48.0, false) {
            icon_v.setImage(Some(&sym));
        }
        doc.addSubview(&icon_v);

        let text_x = pad_x + icon_sz + 20.0;
        let text_w = (card_w - icon_sz - 20.0).max(240.0);

        let name_lbl = make_bold_title(&spec.name, 23.0, mtm);
        name_lbl.setFrame(CGRect::new(
            CGPoint::new(text_x, y + 2.0),
            CGSize::new(text_w, 28.0),
        ));
        doc.addSubview(&name_lbl);

        let tagline = make_colored_label(
            lang.pick(&spec.tagline_zh, &spec.tagline_en),
            13.5,
            false,
            &NSColor::secondaryLabelColor(),
            mtm,
        );
        tagline.setFrame(CGRect::new(
            CGPoint::new(text_x, y + 32.0),
            CGSize::new(text_w, 19.0),
        ));
        doc.addSubview(&tagline);

        // Action row directly below tagline (exact Mac App Store alignment)
        let act_y = y + 62.0;
        if let Some(ref task) = active_task {
            let cancel_w = 64.0;
            let cancel_btn = HubCapsuleButton::new(
                lang.pick("取消", "Cancel"),
                CGRect::new(CGPoint::new(text_x, act_y), CGSize::new(cancel_w, 28.0)),
                CapsuleTone::SoftNeutral,
                12.0,
                tag,
                target,
                objc2::sel!(hubCancelInstall:),
                mtm,
            );
            let can_cancel = matches!(
                task.stage,
                InstallStage::FetchingManifest | InstallStage::Downloading { .. }
            );
            cancel_btn.set_enabled(can_cancel);
            doc.addSubview(&cancel_btn);

            let bar_x = text_x + cancel_w + 14.0;
            let bar_w = (pad_x + card_w - bar_x).max(160.0);
            let bar = NSProgressIndicator::initWithFrame(
                NSProgressIndicator::alloc(mtm),
                CGRect::new(CGPoint::new(bar_x, act_y + 2.0), CGSize::new(bar_w, 12.0)),
            );
            bar.setStyle(NSProgressIndicatorStyle::Bar);
            bar.setMinValue(0.0);
            bar.setMaxValue(100.0);
            match &task.stage {
                InstallStage::Downloading {
                    received, total, ..
                } if *total > 0 => {
                    bar.setIndeterminate(false);
                    bar.setDoubleValue((*received as f64 / *total as f64) * 100.0);
                }
                _ => {
                    bar.setIndeterminate(true);
                    unsafe { bar.startAnimation(None) };
                }
            }
            doc.addSubview(&bar);
            let p_lbl = make_label(&stage_label(&task.stage, lang), 11.0, false, true, mtm);
            p_lbl.setFrame(CGRect::new(
                CGPoint::new(bar_x, act_y + 16.0),
                CGSize::new(bar_w, 15.0),
            ));
            doc.addSubview(&p_lbl);
            self.ivars().live_progress_views.borrow_mut().insert(
                spec.id.clone(),
                LiveProgressRefs { bar, label: p_lbl },
            );
        } else {
            let (primary_title, tone, primary_w) = match status {
                AppStatus::NotInstalled if !spec.supports_verified_direct_install() => (
                    lang.pick("官网下载", "Website"),
                    CapsuleTone::PrimaryAccent,
                    92.0,
                ),
                AppStatus::NotInstalled => {
                    (lang.pick("获取", "Get"), CapsuleTone::PrimaryAccent, 76.0)
                }
                AppStatus::UpdateAvailable { .. } => {
                    (lang.pick("更新", "Update"), CapsuleTone::PrimaryAccent, 76.0)
                }
                AppStatus::UpToDate => (lang.pick("打开", "Open"), CapsuleTone::PrimaryAccent, 76.0),
            };
            let primary_btn = HubCapsuleButton::new(
                primary_title,
                CGRect::new(CGPoint::new(text_x, act_y), CGSize::new(primary_w, 28.0)),
                tone,
                13.0,
                tag,
                target,
                objc2::sel!(hubPrimaryAppAction:),
                mtm,
            );
            primary_btn.set_enabled(!is_busy);
            doc.addSubview(&primary_btn);

            let more_x = text_x + primary_w + 10.0;
            let more_btn = make_symbol_button(
                "ellipsis.circle",
                lang.pick("更多操作", "More actions"),
                CGRect::new(CGPoint::new(more_x, act_y + 1.0), CGSize::new(26.0, 26.0)),
                tag,
                None,
                target,
                objc2::sel!(hubOpenAppMenu:),
                mtm,
            );
            more_btn.setEnabled(!is_busy);
            doc.addSubview(&more_btn);

            let trust_lbl = make_colored_label(
                &format!("{} · {}", spec.trust_tier.badge_label(lang), spec.license),
                11.5,
                false,
                &NSColor::tertiaryLabelColor(),
                mtm,
            );
            trust_lbl.setFrame(CGRect::new(
                CGPoint::new(more_x + 34.0, act_y + 6.0),
                CGSize::new((pad_x + card_w - (more_x + 34.0)).max(120.0), 16.0),
            ));
            doc.addSubview(&trust_lbl);
        }

        y += icon_sz + 18.0;

        // -------------------------------------------------------------------
        // 2. Hairline-Framed 5-Column Apple App Store Spec Bar (directly on canvas)
        // -------------------------------------------------------------------
        let top_line = HubCardView::new(
            CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, 1.0)),
            SurfaceStyle::Hairline,
            false,
            mtm,
        );
        doc.addSubview(&top_line);
        y += 12.0;

        let latest_ver = remote
            .as_ref()
            .map(|r| r.version.as_str())
            .unwrap_or(&spec.fallback_version);
        let size_str = remote
            .as_ref()
            .and_then(|r| r.size_bytes)
            .map(format_file_size)
            .unwrap_or_else(|| spec.fallback_size_label.clone());
        let arch_display = match spec.arch.as_str() {
            "universal" => "Universal",
            "x86_64" => "Intel",
            _ => "arm64",
        };
        let (heat_val, heat_sub) =
            if let Some(d) = remote.as_ref().and_then(|r| r.downloads).filter(|&d| d > 0) {
                (
                    format_downloads_compact(d, lang),
                    lang.pick("累计下载", "Installs"),
                )
            } else if let Some(s) = spec.github_stars.filter(|&s| s > 0) {
                (format!("★ {s}"), "GitHub Stars")
            } else {
                ("—".to_string(), lang.pick("累计下载", "Installs"))
            };
        let cols = [
            (
                lang.pick("版本", "VERSION"),
                format!("v{latest_ver}"),
                lang.pick("当前最新", "Latest"),
            ),
            (
                lang.pick("系统要求", "MACOS"),
                format!("{}+", spec.min_macos),
                "macOS",
            ),
            (
                lang.pick("架构", "ARCH"),
                arch_display.to_string(),
                lang.pick("原生编译", "Native"),
            ),
            (lang.pick("热度", "DOWNLOADS"), heat_val, heat_sub),
            (
                lang.pick("体积", "SIZE"),
                size_str,
                lang.pick("纯 Rust", "Pure Rust"),
            ),
        ];
        let spec_bar_h = 54.0;
        let col_w = card_w / (cols.len() as f64);
        for (i, (k, v, sub)) in cols.iter().enumerate() {
            let cx = pad_x + col_w * (i as f64);
            if i > 0 {
                let div = HubCardView::new(
                    CGRect::new(CGPoint::new(cx, y + 6.0), CGSize::new(1.0, spec_bar_h - 12.0)),
                    SurfaceStyle::Hairline,
                    false,
                    mtm,
                );
                doc.addSubview(&div);
            }
            let kl = make_colored_label(k, 10.0, true, &NSColor::tertiaryLabelColor(), mtm);
            kl.setAlignment(NSTextAlignment::Center);
            kl.setFrame(CGRect::new(
                CGPoint::new(cx + 4.0, y),
                CGSize::new(col_w - 8.0, 14.0),
            ));
            doc.addSubview(&kl);

            let vl = make_bold_title(v, 16.5, mtm);
            vl.setAlignment(NSTextAlignment::Center);
            vl.setFrame(CGRect::new(
                CGPoint::new(cx + 4.0, y + 17.0),
                CGSize::new(col_w - 8.0, 21.0),
            ));
            doc.addSubview(&vl);

            let sl = make_colored_label(sub, 10.5, false, &NSColor::tertiaryLabelColor(), mtm);
            sl.setAlignment(NSTextAlignment::Center);
            sl.setFrame(CGRect::new(
                CGPoint::new(cx + 4.0, y + 39.0),
                CGSize::new(col_w - 8.0, 14.0),
            ));
            doc.addSubview(&sl);
        }
        y += spec_bar_h + 12.0;

        let bot_line = HubCardView::new(
            CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, 1.0)),
            SurfaceStyle::Hairline,
            false,
            mtm,
        );
        doc.addSubview(&bot_line);
        y += 20.0;

        // -------------------------------------------------------------------
        // 3. Edge-to-Edge Mac App Store Horizontal Screenshot Carousel (max 5)
        // -------------------------------------------------------------------
        let shots: Vec<&String> = spec.screenshots.iter().take(5).collect();
        if !shots.is_empty() {
            let tile_w = ((card_w - 20.0) * 0.56).clamp(340.0, 440.0).round();
            let tile_h = (tile_w * 0.625).round();
            let gap = 14.0;
            self.ivars().detail_carousel_step.set(tile_w + gap);

            let content_w = (shots.len() as f64) * tile_w
                + (shots.len().saturating_sub(1) as f64) * gap;
            let needs_h_scroll = content_w > card_w + 1.0;

            let carousel_wrap = HubFlippedView::new(
                CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, tile_h)),
                mtm,
            );

            let h_scroll = NSScrollView::initWithFrame(
                NSScrollView::alloc(mtm),
                CGRect::new(CGPoint::ZERO, CGSize::new(card_w, tile_h)),
            );
            h_scroll.setDrawsBackground(false);
            h_scroll.setHasVerticalScroller(false);
            h_scroll.setHasHorizontalScroller(needs_h_scroll);
            h_scroll.setAutohidesScrollers(true);
            h_scroll.setScrollerStyle(NSScrollerStyle::Overlay);

            let h_doc = HubFlippedView::new(
                CGRect::new(
                    CGPoint::ZERO,
                    CGSize::new(content_w.max(card_w), tile_h),
                ),
                mtm,
            );

            let is_loading = self.ivars().loading_screenshots.borrow().contains(&spec.id);
            for (idx, shot_url) in shots.iter().enumerate() {
                let tx = (idx as f64) * (tile_w + gap);
                // Edge-to-edge 10pt rounded screenshot frame — zero white padding!
                let tile = HubCardView::new(
                    CGRect::new(CGPoint::new(tx, 0.0), CGSize::new(tile_w, tile_h)),
                    SurfaceStyle::ScreenshotFrame,
                    true,
                    mtm,
                );
                if let Some(img) = cached_screenshot_image(&spec.id, idx, shot_url) {
                    let iv = NSImageView::initWithFrame(
                        NSImageView::alloc(mtm),
                        CGRect::new(CGPoint::ZERO, CGSize::new(tile_w, tile_h)),
                    );
                    iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
                    iv.setImage(Some(&img));
                    tile.addSubview(&iv);
                } else {
                    let ph = make_colored_label(
                        if is_loading {
                            lang.pick("正在加载预览图…", "Loading screenshot…")
                        } else {
                            lang.pick("点击查看大图", "Click to view")
                        },
                        12.0,
                        false,
                        &NSColor::tertiaryLabelColor(),
                        mtm,
                    );
                    ph.setAlignment(NSTextAlignment::Center);
                    ph.setFrame(CGRect::new(
                        CGPoint::new(12.0, tile_h * 0.5 - 9.0),
                        CGSize::new(tile_w - 24.0, 18.0),
                    ));
                    tile.addSubview(&ph);
                }

                let shot_tag = (tag << 16) | (idx as isize);
                let hit = make_transparent_hit_button(
                    CGRect::new(CGPoint::ZERO, CGSize::new(tile_w, tile_h)),
                    shot_tag,
                    mtm,
                );
                unsafe {
                    hit.setTarget(Some(target));
                    hit.setAction(Some(objc2::sel!(hubOpenScreenshot:)));
                }
                tile.addSubview(&hit);
                h_doc.addSubview(&tile);
            }

            h_scroll.setDocumentView(Some(&h_doc));
            *self.ivars().detail_carousel_scroll.borrow_mut() = Some(h_scroll.clone());
            carousel_wrap.addSubview(&h_scroll);

            // Frosted vertical chevron buttons on left/right edges (just like Mac App Store!)
            if needs_h_scroll {
                let chev_w = 28.0;
                let chev_h = 54.0;
                let chev_y = (tile_h - chev_h) * 0.5;

                let left_bg = HubCardView::new(
                    CGRect::new(CGPoint::new(8.0, chev_y), CGSize::new(chev_w, chev_h)),
                    SurfaceStyle::CarouselChevron,
                    false,
                    mtm,
                );
                let left_btn = make_symbol_button(
                    "chevron.left",
                    lang.pick("上一张", "Previous"),
                    CGRect::new(CGPoint::ZERO, CGSize::new(chev_w, chev_h)),
                    0,
                    Some(&NSColor::whiteColor()),
                    target,
                    objc2::sel!(hubCarouselPrev:),
                    mtm,
                );
                left_bg.addSubview(&left_btn);
                carousel_wrap.addSubview(&left_bg);

                let right_bg = HubCardView::new(
                    CGRect::new(
                        CGPoint::new(card_w - chev_w - 8.0, chev_y),
                        CGSize::new(chev_w, chev_h),
                    ),
                    SurfaceStyle::CarouselChevron,
                    false,
                    mtm,
                );
                let right_btn = make_symbol_button(
                    "chevron.right",
                    lang.pick("下一张", "Next"),
                    CGRect::new(CGPoint::ZERO, CGSize::new(chev_w, chev_h)),
                    0,
                    Some(&NSColor::whiteColor()),
                    target,
                    objc2::sel!(hubCarouselNext:),
                    mtm,
                );
                right_bg.addSubview(&right_btn);
                carousel_wrap.addSubview(&right_bg);
            }

            doc.addSubview(&carousel_wrap);
            y += tile_h + 12.0;

            // Quiet "Mac" platform caption row below carousel (matching Mac App Store)
            let mac_iv = NSImageView::initWithFrame(
                NSImageView::alloc(mtm),
                CGRect::new(CGPoint::new(pad_x, y + 1.0), CGSize::new(15.0, 14.0)),
            );
            if let Some(sym) = sf_symbol("laptopcomputer", 12.0, false) {
                mac_iv.setImage(Some(&sym));
                mac_iv.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
            }
            doc.addSubview(&mac_iv);

            let mac_lbl = make_colored_label(
                &format!(
                    "Mac · {} ({})",
                    lang.pick(&spec.residency_zh, &spec.residency_en),
                    spec.rust_stack
                ),
                11.5,
                false,
                &NSColor::secondaryLabelColor(),
                mtm,
            );
            mac_lbl.setFrame(CGRect::new(
                CGPoint::new(pad_x + 21.0, y),
                CGSize::new(card_w - 21.0, 16.0),
            ));
            doc.addSubview(&mac_lbl);
            y += 28.0;
        }

        // -------------------------------------------------------------------
        // 4. Clean Full-Width Description & Single-Row Horizontal Quick Links
        // -------------------------------------------------------------------
        let desc_div = HubCardView::new(
            CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, 1.0)),
            SurfaceStyle::Hairline,
            false,
            mtm,
        );
        doc.addSubview(&desc_div);
        y += 20.0;

        let summary_text = lang.pick(&spec.summary_zh, &spec.summary_en);
        let sum_lbl = make_wrapped_label(
            summary_text,
            13.5,
            false,
            CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, 200.0)),
            mtm,
        );
        let sum_h = sum_lbl
            .sizeThatFits(CGSize::new(card_w, 240.0))
            .height
            .ceil()
            .max(20.0);
        sum_lbl.setFrame(CGRect::new(
            CGPoint::new(pad_x, y),
            CGSize::new(card_w, sum_h),
        ));
        doc.addSubview(&sum_lbl);

        let highlight_text = format!(
            "{}  ·  {}  ·  {}",
            lang.pick(&spec.residency_zh, &spec.residency_en),
            spec.trust_tier.badge_label(lang),
            spec.license,
        );
        let hi_y = y + sum_h + 10.0;

        let quick_links = [
            (
                lang.pick("访问官网", "Website"),
                "safari",
                objc2::sel!(hubOpenAppWebsiteBtn:),
            ),
            (
                lang.pick("开源仓库", "GitHub"),
                "chevron.left.forwardslash.chevron.right",
                objc2::sel!(hubOpenAppRepo:),
            ),
            (
                lang.pick("问题反馈", "Support"),
                "questionmark.circle",
                objc2::sel!(hubOpenAppIssues:),
            ),
        ];
        let link_gap = 18.0;
        let mut link_btns = Vec::with_capacity(quick_links.len());
        let mut links_total_w = 0.0;
        for (i, (title, sym, sel)) in quick_links.iter().enumerate() {
            let btn = make_inline_row_button(
                title,
                sym,
                true,
                CGRect::new(CGPoint::ZERO, CGSize::new(120.0, 20.0)),
                target,
                *sel,
                mtm,
            );
            btn.setTag(tag);
            btn.sizeToFit();
            let bw = btn.frame().size.width.ceil() + 4.0;
            if i > 0 {
                links_total_w += link_gap;
            }
            links_total_w += bw;
            link_btns.push((btn, bw));
        }

        let hi_probe = make_colored_label(
            &highlight_text,
            12.0,
            false,
            &NSColor::secondaryLabelColor(),
            mtm,
        );
        hi_probe.sizeToFit();
        let hi_natural_w = hi_probe.frame().size.width.ceil();

        if hi_natural_w + 24.0 + links_total_w <= card_w {
            // Same horizontal row: highlight on left, links lined up cleanly on right
            hi_probe.setFrame(CGRect::new(
                CGPoint::new(pad_x, hi_y + 1.0),
                CGSize::new(hi_natural_w + 4.0, 18.0),
            ));
            doc.addSubview(&hi_probe);

            let mut lx = pad_x + card_w - links_total_w;
            for (btn, bw) in link_btns {
                btn.setFrame(CGRect::new(
                    CGPoint::new(lx, hi_y),
                    CGSize::new(bw, 20.0),
                ));
                doc.addSubview(&btn);
                lx += bw + link_gap;
            }
            y = hi_y + 22.0 + 20.0;
        } else {
            // Narrow window fallback: highlight full-width, links on one clean row below
            let hi_lbl = make_wrapped_label(
                &highlight_text,
                12.0,
                true,
                CGRect::new(CGPoint::new(pad_x, hi_y), CGSize::new(card_w, 60.0)),
                mtm,
            );
            let hi_h = hi_lbl
                .sizeThatFits(CGSize::new(card_w, 80.0))
                .height
                .ceil()
                .max(18.0);
            hi_lbl.setFrame(CGRect::new(
                CGPoint::new(pad_x, hi_y),
                CGSize::new(card_w, hi_h),
            ));
            doc.addSubview(&hi_lbl);

            let links_y = hi_y + hi_h + 10.0;
            let mut lx = pad_x;
            for (btn, bw) in link_btns {
                btn.setFrame(CGRect::new(
                    CGPoint::new(lx, links_y),
                    CGSize::new(bw, 20.0),
                ));
                doc.addSubview(&btn);
                lx += bw + link_gap;
            }
            y = links_y + 22.0 + 20.0;
        }

        // -------------------------------------------------------------------
        // 5. Mac App Store "Information" 2-Column Structured Spec Table
        // -------------------------------------------------------------------
        let info_div = HubCardView::new(
            CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, 1.0)),
            SurfaceStyle::Hairline,
            false,
            mtm,
        );
        doc.addSubview(&info_div);
        y += 18.0;

        let info_title = make_bold_title(lang.pick("信息", "Information"), 17.0, mtm);
        info_title.setFrame(CGRect::new(
            CGPoint::new(pad_x, y),
            CGSize::new(card_w, 22.0),
        ));
        doc.addSubview(&info_title);
        y += 30.0;

        let info_gutter = 36.0;
        let info_col_w = ((card_w - info_gutter) * 0.5).max(200.0);
        let info_row_h = 34.0;
        let left_info_rows = [
            (lang.pick("开发者", "Developer"), spec.author.as_str()),
            ("Bundle ID", spec.bundle_id.as_str()),
            (lang.pick("技术栈", "Tech Stack"), spec.rust_stack.as_str()),
            (lang.pick("开源协议", "License"), spec.license.as_str()),
        ];
        let right_info_rows = [
            (lang.pick("分类", "Category"), spec.category.title(lang)),
            (
                lang.pick("应用包名", "Bundle"),
                spec.app_bundle_name.as_str(),
            ),
            (
                lang.pick("运行方式", "Residency"),
                lang.pick(&spec.residency_zh, &spec.residency_en),
            ),
        ];

        for (i, (k, v)) in left_info_rows.iter().enumerate() {
            let ry = y + (i as f64) * info_row_h;
            let kl = make_colored_label(k, 12.0, false, &NSColor::secondaryLabelColor(), mtm);
            kl.setFrame(CGRect::new(
                CGPoint::new(pad_x, ry + 8.0),
                CGSize::new(82.0, 17.0),
            ));
            doc.addSubview(&kl);

            let vl = make_colored_label(v, 12.0, false, &NSColor::labelColor(), mtm);
            vl.setAlignment(NSTextAlignment::Right);
            vl.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
            vl.setFrame(CGRect::new(
                CGPoint::new(pad_x + 86.0, ry + 8.0),
                CGSize::new((info_col_w - 86.0).max(80.0), 17.0),
            ));
            doc.addSubview(&vl);

            if i + 1 < left_info_rows.len() {
                let row_line = HubCardView::new(
                    CGRect::new(
                        CGPoint::new(pad_x, ry + info_row_h - 1.0),
                        CGSize::new(info_col_w, 1.0),
                    ),
                    SurfaceStyle::Hairline,
                    false,
                    mtm,
                );
                doc.addSubview(&row_line);
            }
        }

        let right_col_x = pad_x + info_col_w + info_gutter;
        for (i, (k, v)) in right_info_rows.iter().enumerate() {
            let ry = y + (i as f64) * info_row_h;
            let kl = make_colored_label(k, 12.0, false, &NSColor::secondaryLabelColor(), mtm);
            kl.setFrame(CGRect::new(
                CGPoint::new(right_col_x, ry + 8.0),
                CGSize::new(82.0, 17.0),
            ));
            doc.addSubview(&kl);

            let vl = make_colored_label(v, 12.0, false, &NSColor::labelColor(), mtm);
            vl.setAlignment(NSTextAlignment::Right);
            vl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            vl.setFrame(CGRect::new(
                CGPoint::new(right_col_x + 86.0, ry + 8.0),
                CGSize::new((info_col_w - 86.0).max(80.0), 17.0),
            ));
            doc.addSubview(&vl);

            let row_line = HubCardView::new(
                CGRect::new(
                    CGPoint::new(right_col_x, ry + info_row_h - 1.0),
                    CGSize::new(info_col_w, 1.0),
                ),
                SurfaceStyle::Hairline,
                false,
                mtm,
            );
            doc.addSubview(&row_line);
        }

        // Row 4 on right column: clickable Release Notes link
        let notes_ry = y + 3.0 * info_row_h;
        let notes_k = make_colored_label(
            lang.pick("更新日志", "Release Notes"),
            12.0,
            false,
            &NSColor::secondaryLabelColor(),
            mtm,
        );
        notes_k.setFrame(CGRect::new(
            CGPoint::new(right_col_x, notes_ry + 8.0),
            CGSize::new(88.0, 17.0),
        ));
        doc.addSubview(&notes_k);

        let notes_btn = make_inline_row_button(
            &format!("v{latest_ver}"),
            "arrow.up.right",
            true,
            CGRect::new(
                CGPoint::new(right_col_x + 92.0, notes_ry + 6.0),
                CGSize::new((info_col_w - 92.0).max(80.0), 21.0),
            ),
            target,
            objc2::sel!(hubOpenAppNotesBtn:),
            mtm,
        );
        notes_btn.setTag(tag);
        doc.addSubview(&notes_btn);

        y += 4.0 * info_row_h + 22.0;

        // -------------------------------------------------------------------
        // 6. Audited Helper Scripts (100% Registry-Driven, SHA-256 Pinned)
        // -------------------------------------------------------------------
        if !spec.audited_scripts.is_empty() {
            let sc_div = HubCardView::new(
                CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, 1.0)),
                SurfaceStyle::Hairline,
                false,
                mtm,
            );
            doc.addSubview(&sc_div);
            y += 18.0;

            let sec_sc = make_bold_title(
                lang.pick("已审核辅助脚本", "Audited Helper Scripts"),
                17.0,
                mtm,
            );
            sec_sc.setFrame(CGRect::new(
                CGPoint::new(pad_x, y),
                CGSize::new(card_w, 22.0),
            ));
            doc.addSubview(&sec_sc);
            y += 28.0;

            let row_h = 60.0;
            let sc_h = row_h * (spec.audited_scripts.len() as f64);
            let sc_card = HubCardView::new(
                CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, sc_h)),
                SurfaceStyle::ElevatedCard,
                false,
                mtm,
            );
            for (s_idx, script) in spec.audited_scripts.iter().enumerate() {
                let ry = row_h * (s_idx as f64);
                if s_idx > 0 {
                    let div = HubCardView::new(
                        CGRect::new(CGPoint::new(18.0, ry), CGSize::new(card_w - 36.0, 1.0)),
                        SurfaceStyle::Hairline,
                        false,
                        mtm,
                    );
                    sc_card.addSubview(&div);
                }

                let sha_short = &script.sha256[..10.min(script.sha256.len())];
                let t_str = format!("{}  ·  sha256:{sha_short}…", script.title(lang));
                let tl = make_bold_title(&t_str, 13.0, mtm);
                tl.setFrame(CGRect::new(
                    CGPoint::new(18.0, ry + 10.0),
                    CGSize::new(card_w - 130.0, 18.0),
                ));
                sc_card.addSubview(&tl);

                let dl = make_colored_label(
                    script.description(lang),
                    11.5,
                    false,
                    &NSColor::secondaryLabelColor(),
                    mtm,
                );
                dl.setFrame(CGRect::new(
                    CGPoint::new(18.0, ry + 31.0),
                    CGSize::new(card_w - 130.0, 16.0),
                ));
                sc_card.addSubview(&dl);

                let run_w = 78.0;
                let encoded_tag = (tag << 16) | (s_idx as isize);
                let run_btn = HubCapsuleButton::new(
                    lang.pick("运行…", "Run…"),
                    CGRect::new(
                        CGPoint::new(card_w - 18.0 - run_w, ry + 16.0),
                        CGSize::new(run_w, 28.0),
                    ),
                    CapsuleTone::SoftNeutral,
                    12.0,
                    encoded_tag,
                    target,
                    objc2::sel!(hubRunDetailAuditedScript:),
                    mtm,
                );
                run_btn.set_enabled(local.is_some() && !is_busy);
                sc_card.addSubview(&run_btn);
            }
            doc.addSubview(&sc_card);
            y += sc_h + 10.0;

            let sc_foot_text = lang.pick(
                "所有脚本均托管于 MistRipple/misthub-registry 公开仓库并经审核锁定 SHA-256；点击「运行…」前会先完整展示源码与风险警告。",
                "All scripts live in MistRipple/misthub-registry with pinned SHA-256; full source and a security warning are always shown before running.",
            );
            let sc_foot = make_wrapped_label(
                sc_foot_text,
                11.5,
                true,
                CGRect::new(CGPoint::new(pad_x + 2.0, y), CGSize::new(card_w - 4.0, 44.0)),
                mtm,
            );
            let sc_foot_h = sc_foot
                .sizeThatFits(CGSize::new(card_w - 4.0, 60.0))
                .height
                .ceil()
                .max(16.0);
            sc_foot.setFrame(CGRect::new(
                CGPoint::new(pad_x + 2.0, y),
                CGSize::new(card_w - 4.0, sc_foot_h),
            ));
            doc.addSubview(&sc_foot);
            y += sc_foot_h + 8.0;
        }

        Self::finalize_scroll_pane(&scroll, &doc, pane_w, scroll_h, y + 24.0);
        host.addSubview(&scroll);
    }

    fn finalize_scroll_pane(
        scroll: &NSScrollView,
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
    }

    fn build_store_pane(&self, host: &HubFlippedView, filter: StoreFilter, mtm: MainThreadMarker) {
        let lang = self.ivars().lang.get();
        let target: &AnyObject = self;
        let (pane_w, win_h, pad_x, card_w) = self.content_metrics();
        let (_, updatable_count, missing_count) = self.count_summary();
        let query = self.ivars().search_query.borrow().trim().to_string();

        // Clean Apple Page Header
        let title_str = if !query.is_empty() {
            match lang {
                Lang::Zh => format!("搜索 “{query}”"),
                Lang::En => format!("Search “{query}”"),
            }
        } else {
            match filter {
                StoreFilter::All => lang.pick("精选探索", "Discover").to_string(),
                StoreFilter::Category(cat) => cat.title(lang).to_string(),
                StoreFilter::Installed => lang.pick("已安装", "Installed").to_string(),
            }
        };
        let header_title = make_bold_title(&title_str, 24.0, mtm);
        header_title.setFrame(CGRect::new(
            CGPoint::new(pad_x, 24.0),
            CGSize::new(380.0, 30.0),
        ));
        host.addSubview(&header_title);

        // Top-right soft capsule controls
        let mut rx = pane_w - pad_x;
        let refresh_w = 88.0;
        rx -= refresh_w;
        let refresh_btn = HubCapsuleButton::new(
            if self.ivars().is_refreshing.get() {
                lang.pick("检查中…", "Checking…")
            } else {
                lang.pick("检查更新", "Refresh")
            },
            CGRect::new(CGPoint::new(rx, 26.0), CGSize::new(refresh_w, 28.0)),
            CapsuleTone::SoftNeutral,
            12.0,
            0,
            target,
            objc2::sel!(hubRefreshAll:),
            mtm,
        );
        refresh_btn.set_enabled(!self.ivars().is_refreshing.get());
        host.addSubview(&refresh_btn);

        if updatable_count > 0 {
            let upd_w = 114.0;
            rx -= upd_w + 8.0;
            let upd_btn = HubCapsuleButton::new(
                &match lang {
                    Lang::Zh => format!("全部更新 ({updatable_count})"),
                    Lang::En => format!("Update All ({updatable_count})"),
                },
                CGRect::new(CGPoint::new(rx, 26.0), CGSize::new(upd_w, 28.0)),
                CapsuleTone::PrimaryAccent,
                12.0,
                0,
                target,
                objc2::sel!(hubUpdateAll:),
                mtm,
            );
            host.addSubview(&upd_btn);
        } else if matches!(filter, StoreFilter::All) && missing_count > 0 {
            let inst_w = 96.0;
            rx -= inst_w + 8.0;
            let inst_btn = HubCapsuleButton::new(
                lang.pick("一键装齐", "Install All"),
                CGRect::new(CGPoint::new(rx, 26.0), CGSize::new(inst_w, 28.0)),
                CapsuleTone::PrimaryAccent,
                12.0,
                0,
                target,
                objc2::sel!(hubInstallAll:),
                mtm,
            );
            host.addSubview(&inst_btn);
        }

        let scroll_y = 66.0;
        let scroll_h = win_h - scroll_y;
        let scroll = NSScrollView::initWithFrame(
            NSScrollView::alloc(mtm),
            CGRect::new(CGPoint::new(0.0, scroll_y), CGSize::new(pane_w, scroll_h)),
        );
        scroll.setDrawsBackground(false);

        let catalog = self.ivars().catalog.borrow();
        let local_map = self.ivars().local_apps.borrow();
        let remote_map = self.ivars().remote_apps.borrow();
        let active_tasks = self.ivars().active_tasks.borrow();
        let self_upd = self.ivars().self_update.borrow().clone();

        let filtered: Vec<(usize, &ManagedAppSpec)> = catalog
            .iter()
            .enumerate()
            .filter(|(_, spec)| {
                let matches_tab = match filter {
                    StoreFilter::All => true,
                    StoreFilter::Category(cat) => spec.category == cat,
                    StoreFilter::Installed => local_map.contains_key(&spec.id),
                };
                matches_tab && spec.matches_query(&query)
            })
            .collect();

        let doc = HubFlippedView::new(
            CGRect::new(CGPoint::ZERO, CGSize::new(pane_w, scroll_h)),
            mtm,
        );
        let mut cur_y = 6.0;

        if let Some(m) = self_upd {
            let banner = self.build_self_update_banner(&m, card_w, mtm);
            banner.setFrame(CGRect::new(
                CGPoint::new(pad_x, cur_y),
                CGSize::new(card_w, 48.0),
            ));
            doc.addSubview(&banner);
            cur_y += 62.0;
        }

        // Apple Mac App Store Editorial Hero Banner on Featured
        if matches!(filter, StoreFilter::All) && query.is_empty() {
            let hero = self.build_featured_hero(card_w, mtm);
            hero.setFrame(CGRect::new(
                CGPoint::new(pad_x, cur_y),
                CGSize::new(card_w, 166.0),
            ));
            doc.addSubview(&hero);
            cur_y += 186.0;

            let sec_lbl = make_bold_title(
                lang.pick("精选纯 Rust 原生应用", "Curated Pure-Rust Essentials"),
                15.0,
                mtm,
            );
            sec_lbl.setFrame(CGRect::new(
                CGPoint::new(pad_x + 2.0, cur_y),
                CGSize::new(360.0, 20.0),
            ));
            doc.addSubview(&sec_lbl);

            let sync_note = make_colored_label(
                &if self.ivars().synced_registry.get() {
                    match lang {
                        Lang::Zh => format!(
                            "已直连 misthub-registry · 已验签 {} 项 · 支持 .zip / .dmg",
                            self.ivars().verified_manifests.get()
                        ),
                        Lang::En => format!(
                            "Connected misthub-registry · {} verified · .zip & .dmg",
                            self.ivars().verified_manifests.get()
                        ),
                    }
                } else {
                    lang.pick("支持 .zip / .dmg 验签安装", ".zip & .dmg verified")
                        .to_string()
                },
                11.5,
                false,
                &NSColor::tertiaryLabelColor(),
                mtm,
            );
            sync_note.setAlignment(NSTextAlignment::Right);
            sync_note.setFrame(CGRect::new(
                CGPoint::new(pad_x + card_w - 280.0, cur_y + 2.0),
                CGSize::new(278.0, 16.0),
            ));
            doc.addSubview(&sync_note);
            cur_y += 30.0;
        }

        if filtered.is_empty() {
            let empty_card = HubCardView::new(
                CGRect::new(CGPoint::new(pad_x, cur_y + 6.0), CGSize::new(card_w, 176.0)),
                SurfaceStyle::ElevatedCard,
                false,
                mtm,
            );
            let (sym, e_title, e_sub, btn_title, btn_tag) = if !query.is_empty() {
                (
                    "magnifyingglass",
                    lang.pick("未找到匹配的 Rust 工具", "No Matching Rust Tools"),
                    lang.pick(
                        "试试换一个关键词，或者点击下方浏览全部精选应用。",
                        "Try another keyword, or browse all curated Rust apps.",
                    ),
                    lang.pick("浏览精选探索", "Browse Discover"),
                    0isize,
                )
            } else if matches!(filter, StoreFilter::Category(AppCategory::Developer)) {
                (
                    "chevron.left.forwardslash.chevron.right",
                    lang.pick("编程开发分类虚位以待", "Developer Tools Coming Soon"),
                    lang.pick(
                        "MistHub 只收录纯 Rust 打造的 macOS 原生应用（已完整打通 .zip 与 .dmg 静默校验安装）。欢迎开发者提交编辑器、终端与开发效率神器！",
                        "MistHub exclusively curates pure-Rust native macOS apps (.zip & .dmg verified). Built a Rust dev tool? Submit it to be featured!",
                    ),
                    lang.pick("查看开发者上架指南", "Open Submission Guide"),
                    6isize,
                )
            } else {
                (
                    "square.grid.2x2",
                    lang.pick("还没有安装任何已收录工具", "No Listed Tools Installed Yet"),
                    lang.pick(
                        "前往「精选探索」即可一键安装经过 Ed25519 签名校验的纯 Rust macOS 原生工具。",
                        "Open Discover to install Ed25519-verified pure-Rust macOS utilities.",
                    ),
                    lang.pick("前往精选探索", "Browse Discover"),
                    0isize,
                )
            };

            let iv = NSImageView::initWithFrame(
                NSImageView::alloc(mtm),
                CGRect::new(CGPoint::new((card_w - 30.0) * 0.5, 22.0), CGSize::new(30.0, 30.0)),
            );
            iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            if let Some(img) = sf_symbol(sym, 24.0, false) {
                iv.setImage(Some(&img));
                iv.setContentTintColor(Some(&NSColor::tertiaryLabelColor()));
            }
            empty_card.addSubview(&iv);

            let title_lbl = make_bold_title(e_title, 15.5, mtm);
            title_lbl.setAlignment(NSTextAlignment::Center);
            title_lbl.setFrame(CGRect::new(
                CGPoint::new(28.0, 60.0),
                CGSize::new(card_w - 56.0, 22.0),
            ));
            empty_card.addSubview(&title_lbl);

            let sub_lbl = make_wrapped_label(
                e_sub,
                12.5,
                true,
                CGRect::new(CGPoint::new(54.0, 86.0), CGSize::new(card_w - 108.0, 36.0)),
                mtm,
            );
            sub_lbl.setAlignment(NSTextAlignment::Center);
            empty_card.addSubview(&sub_lbl);

            let go_btn = HubCapsuleButton::new(
                btn_title,
                CGRect::new(
                    CGPoint::new((card_w - 166.0) * 0.5, 132.0),
                    CGSize::new(166.0, 30.0),
                ),
                CapsuleTone::PrimaryAccent,
                12.5,
                btn_tag,
                target,
                objc2::sel!(hubSelectNav:),
                mtm,
            );
            empty_card.addSubview(&go_btn);
            doc.addSubview(&empty_card);
            cur_y += 180.0;
        } else {
            for (idx, spec) in filtered {
                let local = local_map.get(&spec.id);
                let remote = remote_map.get(&spec.id);
                let active_task = active_tasks.get(&spec.id);
                let card = self.build_app_card(
                    idx as isize,
                    spec,
                    local,
                    remote,
                    active_task,
                    card_w,
                    mtm,
                );
                let ch = card.frame().size.height;
                card.setFrame(CGRect::new(
                    CGPoint::new(pad_x, cur_y),
                    CGSize::new(card_w, ch),
                ));
                doc.addSubview(&card);
                cur_y += ch + 16.0;
            }
        }

        Self::finalize_scroll_pane(&scroll, &doc, pane_w, scroll_h, cur_y + 4.0);
        host.addSubview(&scroll);
    }

    fn build_featured_hero(&self, card_w: f64, mtm: MainThreadMarker) -> Retained<HubHeroView> {
        let lang = self.ivars().lang.get();
        let target: &AnyObject = self;
        let hero = HubHeroView::new(CGRect::new(CGPoint::ZERO, CGSize::new(card_w, 166.0)), mtm);

        let eyebrow = make_colored_label(
            "PURE RUST · MACOS NATIVE STORE",
            10.5,
            true,
            &NSColor::whiteColor().colorWithAlphaComponent(0.72),
            mtm,
        );
        eyebrow.setFrame(CGRect::new(CGPoint::new(24.0, 20.0), CGSize::new(340.0, 14.0)));
        hero.addSubview(&eyebrow);

        let headline = make_colored_label(
            lang.pick("纯 Rust 原生，轻如系统自带", "Pure Rust. Native Speed."),
            22.0,
            true,
            &NSColor::whiteColor(),
            mtm,
        );
        headline.setFrame(CGRect::new(CGPoint::new(24.0, 39.0), CGSize::new(400.0, 28.0)));
        hero.addSubview(&headline);

        let desc = make_wrapped_label(
            lang.pick(
                "只收录纯 Rust 打造的 macOS 必备工具 — 零 Electron 臃肿、零多余后台，全程 Ed25519 验签保护。",
                "Exclusively curating pure-Rust macOS essentials—zero Electron bloat, Ed25519 verified .zip & .dmg installs.",
            ),
            12.5,
            false,
            CGRect::new(CGPoint::new(24.0, 74.0), CGSize::new(card_w - 265.0, 38.0)),
            mtm,
        );
        desc.setTextColor(Some(&NSColor::whiteColor().colorWithAlphaComponent(0.84)));
        hero.addSubview(&desc);

        let cta1 = HubCapsuleButton::new(
            lang.pick("提交我的 Rust 工具", "Submit Your Rust App"),
            CGRect::new(CGPoint::new(24.0, 122.0), CGSize::new(146.0, 30.0)),
            CapsuleTone::HeroSolidWhite,
            12.0,
            6,
            target,
            objc2::sel!(hubSelectNav:),
            mtm,
        );
        hero.addSubview(&cta1);

        let cta2 = HubCapsuleButton::new(
            lang.pick("访问官网 ↗", "Visit Website ↗"),
            CGRect::new(CGPoint::new(180.0, 122.0), CGSize::new(104.0, 30.0)),
            CapsuleTone::HeroGlass,
            12.0,
            0,
            target,
            objc2::sel!(hubOpenWebsite:),
            mtm,
        );
        hero.addSubview(&cta2);

        // Right-side floating Apple editorial icon triad (dynamically populated from catalog)
        let slots: [(f64, f64, f64); 3] = [
            (card_w - 208.0, 26.0, 62.0),
            (card_w - 134.0, 78.0, 62.0),
            (card_w - 86.0, 20.0, 56.0),
        ];
        let featured_ids: Vec<String> = self
            .ivars()
            .catalog
            .borrow()
            .iter()
            .take(3)
            .map(|s| s.id.clone())
            .collect();
        let local_map = self.ivars().local_apps.borrow();
        for (idx, app_id) in featured_ids.iter().enumerate() {
            let (x, y, sz) = slots[idx];
            let pedestal = HubCardView::new(
                CGRect::new(CGPoint::new(x, y), CGSize::new(sz, sz)),
                SurfaceStyle::HeroIconPedestal,
                false,
                mtm,
            );
            let pad = 6.0;
            let iv = NSImageView::initWithFrame(
                NSImageView::alloc(mtm),
                CGRect::new(CGPoint::new(pad, pad), CGSize::new(sz - pad * 2.0, sz - pad * 2.0)),
            );
            iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            let local_path = local_map.get(app_id).map(|l| l.path.as_path());
            if let Some(img) = resolve_app_icon(app_id, local_path) {
                iv.setImage(Some(&img));
            } else if let Some(sym) = sf_symbol("app.fill", 28.0, false) {
                iv.setImage(Some(&sym));
            }
            pedestal.addSubview(&iv);
            hero.addSubview(&pedestal);
        }

        hero
    }

    #[allow(clippy::too_many_arguments)]
    fn build_app_card(
        &self,
        tag: isize,
        spec: &ManagedAppSpec,
        local: Option<&LocalAppInfo>,
        remote: Option<&RemoteReleaseInfo>,
        active_task: Option<&ActiveTaskState>,
        card_w: f64,
        mtm: MainThreadMarker,
    ) -> Retained<HubCardView> {
        let lang = self.ivars().lang.get();
        let target: &AnyObject = self;
        let status = evaluate_app_status(local, remote, &spec.fallback_version);
        let has_progress = active_task.is_some();

        let card_h = if has_progress { 154.0 } else { 104.0 };

        let card = HubCardView::new(
            CGRect::new(CGPoint::ZERO, CGSize::new(card_w, card_h)),
            SurfaceStyle::ElevatedCard,
            false,
            mtm,
        );

        // Clean 60×60 App Store icon
        let icon_view = NSImageView::initWithFrame(
            NSImageView::alloc(mtm),
            CGRect::new(CGPoint::new(18.0, 20.0), CGSize::new(60.0, 60.0)),
        );
        icon_view.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        if let Some(img) = resolve_app_icon(&spec.id, local.map(|l| l.path.as_path())) {
            icon_view.setImage(Some(&img));
        } else if let Some(sym) = sf_symbol("app.fill", 32.0, false) {
            icon_view.setImage(Some(&sym));
        }
        card.addSubview(&icon_view);

        // Clean 3-line editorial typography (no pill soup!)
        let text_x = 94.0;
        let name_lbl = make_bold_title(&spec.name, 16.5, mtm);
        name_lbl.sizeToFit();
        let name_w = name_lbl.frame().size.width;
        name_lbl.setFrame(CGRect::new(
            CGPoint::new(text_x, 19.0),
            CGSize::new(name_w + 4.0, 21.0),
        ));
        card.addSubview(&name_lbl);

        let latest_ver = remote
            .map(|r| r.version.as_str())
            .unwrap_or(&spec.fallback_version);
        let badge_x = text_x + name_w + 10.0;
        match &status {
            AppStatus::UpdateAvailable { latest_version } => {
                let installed_ver = local.map(|l| l.version.as_str()).unwrap_or("?");
                let (pill, _) = make_pill(
                    &format!("v{installed_ver} → v{latest_version}"),
                    SurfaceStyle::Pill {
                        r: 0.94,
                        g: 0.48,
                        b: 0.08,
                        alpha: 0.16,
                    },
                    &NSColor::systemOrangeColor(),
                    CGPoint::new(badge_x, 20.5),
                    mtm,
                );
                card.addSubview(&pill);
            }
            AppStatus::UpToDate => {
                let installed_ver = local.map(|l| l.version.as_str()).unwrap_or(latest_ver);
                if local.is_some_and(|l| l.has_quarantine) {
                    let (pill, _) = make_pill(
                        &match lang {
                            Lang::Zh => format!("v{installed_ver} · 需解除隔离"),
                            Lang::En => format!("v{installed_ver} · Quarantined"),
                        },
                        SurfaceStyle::Pill {
                            r: 0.94,
                            g: 0.48,
                            b: 0.08,
                            alpha: 0.16,
                        },
                        &NSColor::systemOrangeColor(),
                        CGPoint::new(badge_x, 20.5),
                        mtm,
                    );
                    card.addSubview(&pill);
                } else {
                    let ver_text = if local.is_some_and(|l| l.via_homebrew) {
                        format!("v{installed_ver} · Homebrew")
                    } else {
                        format!("v{installed_ver}")
                    };
                    let ver_lbl = make_colored_label(
                        &ver_text,
                        11.5,
                        false,
                        &NSColor::tertiaryLabelColor(),
                        mtm,
                    );
                    ver_lbl.setFrame(CGRect::new(
                        CGPoint::new(badge_x, 22.0),
                        CGSize::new(180.0, 16.0),
                    ));
                    card.addSubview(&ver_lbl);
                }
            }
            AppStatus::NotInstalled => {
                let ver_lbl = make_colored_label(
                    &format!("v{latest_ver}"),
                    11.5,
                    false,
                    &NSColor::tertiaryLabelColor(),
                    mtm,
                );
                ver_lbl.setFrame(CGRect::new(
                    CGPoint::new(badge_x, 22.0),
                    CGSize::new(120.0, 16.0),
                ));
                card.addSubview(&ver_lbl);
            }
        }

        // Right-side App Store Capsule CTA + single clean `•••` menu
        let is_busy = self.ivars().busy_quick_actions.borrow().contains(&spec.id);
        let mut rx = card_w - 18.0;
        if let Some(task) = active_task {
            let can_cancel = matches!(
                task.stage,
                InstallStage::FetchingManifest | InstallStage::Downloading { .. }
            );
            let w = 80.0;
            rx -= w;
            let btn = HubCapsuleButton::new(
                if can_cancel {
                    lang.pick("取消", "Cancel")
                } else {
                    lang.pick("处理中…", "Working…")
                },
                CGRect::new(CGPoint::new(rx, 34.0), CGSize::new(w, 28.0)),
                CapsuleTone::SoftNeutral,
                12.0,
                tag,
                target,
                objc2::sel!(hubCancelTask:),
                mtm,
            );
            btn.set_enabled(can_cancel);
            card.addSubview(&btn);
        } else {
            rx -= 28.0;
            let more_btn = make_symbol_button(
                "ellipsis.circle",
                lang.pick("更多操作（日志、访达定位、重装、卸载）", "More actions"),
                CGRect::new(CGPoint::new(rx, 35.0), CGSize::new(26.0, 26.0)),
                tag,
                None,
                target,
                objc2::sel!(hubOpenAppMenu:),
                mtm,
            );
            more_btn.setEnabled(!is_busy);
            card.addSubview(&more_btn);

            rx -= 8.0;
            let (primary_title, tone, primary_w) = match status {
                AppStatus::NotInstalled if !spec.supports_verified_direct_install() => (
                    lang.pick("官网下载", "Website"),
                    CapsuleTone::PrimaryAccent,
                    88.0,
                ),
                AppStatus::NotInstalled => {
                    (lang.pick("获取", "Get"), CapsuleTone::PrimaryAccent, 74.0)
                }
                AppStatus::UpdateAvailable { .. } => {
                    (lang.pick("更新", "Update"), CapsuleTone::PrimaryAccent, 74.0)
                }
                AppStatus::UpToDate => (lang.pick("打开", "Open"), CapsuleTone::SoftAccent, 74.0),
            };
            rx -= primary_w;
            let primary_btn = HubCapsuleButton::new(
                primary_title,
                CGRect::new(CGPoint::new(rx, 34.0), CGSize::new(primary_w, 28.0)),
                tone,
                13.0,
                tag,
                target,
                objc2::sel!(hubPrimaryAppAction:),
                mtm,
            );
            primary_btn.set_enabled(!is_busy);
            card.addSubview(&primary_btn);
        }

        // Line 2: Clean tagline
        let tagline = make_label(
            lang.pick(&spec.tagline_zh, &spec.tagline_en),
            13.0,
            false,
            false,
            mtm,
        );
        tagline.setFrame(CGRect::new(
            CGPoint::new(text_x, 44.0),
            CGSize::new(rx - text_x - 16.0, 18.0),
        ));
        card.addSubview(&tagline);

        // Line 3: Calm compact metadata
        let size_str = remote
            .and_then(|r| r.size_bytes)
            .map(format_file_size)
            .unwrap_or_else(|| spec.fallback_size_label.clone());
        let dl_part = remote
            .and_then(|r| r.downloads)
            .map(|d| format!(" · {}", format_downloads(d, lang)))
            .unwrap_or_default();
        let meta = format!(
            "{} · {} · {} · {size_str}{dl_part}",
            spec.category.title(lang),
            spec.trust_tier.badge_label(lang),
            spec.rust_stack,
        );
        let meta_lbl = make_colored_label(&meta, 11.5, false, &NSColor::tertiaryLabelColor(), mtm);
        meta_lbl.setFrame(CGRect::new(
            CGPoint::new(text_x, 65.0),
            CGSize::new(rx - text_x - 16.0, 16.0),
        ));
        card.addSubview(&meta_lbl);

        // Transparent hit zone on the left info area to open the native App Store Detail View
        let hit_w = (rx - 10.0).max(200.0);
        let detail_hit = make_transparent_hit_button(
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(hit_w, 96.0)),
            tag,
            mtm,
        );
        unsafe {
            detail_hit.setTarget(Some(target));
            detail_hit.setAction(Some(objc2::sel!(hubOpenAppDetail:)));
        }
        card.addSubview(&detail_hit);

        // Bottom Inset Strip (Download Progress OR Installed Quick Controls)
        if let Some(task) = active_task {
            let inset = HubCardView::new(
                CGRect::new(CGPoint::new(16.0, 94.0), CGSize::new(card_w - 32.0, 46.0)),
                SurfaceStyle::CardFooterInset,
                false,
                mtm,
            );
            let bar = NSProgressIndicator::initWithFrame(
                NSProgressIndicator::alloc(mtm),
                CGRect::new(CGPoint::new(12.0, 10.0), CGSize::new(card_w - 56.0, 12.0)),
            );
            bar.setStyle(NSProgressIndicatorStyle::Bar);
            bar.setMinValue(0.0);
            bar.setMaxValue(100.0);
            match &task.stage {
                InstallStage::Downloading {
                    received, total, ..
                } if *total > 0 => {
                    bar.setIndeterminate(false);
                    bar.setDoubleValue((*received as f64 / *total as f64) * 100.0);
                }
                _ => {
                    bar.setIndeterminate(true);
                    unsafe { bar.startAnimation(None) };
                }
            }
            inset.addSubview(&bar);

            let prog_lbl = make_label(&stage_label(&task.stage, lang), 11.0, false, true, mtm);
            prog_lbl.setFrame(CGRect::new(
                CGPoint::new(12.0, 25.0),
                CGSize::new(card_w - 56.0, 15.0),
            ));
            inset.addSubview(&prog_lbl);
            card.addSubview(&inset);

            self.ivars().live_progress_views.borrow_mut().insert(
                spec.id.clone(),
                LiveProgressRefs {
                    bar,
                    label: prog_lbl,
                },
            );
        }

        card
    }

    fn build_updates_pane(&self, host: &HubFlippedView, mtm: MainThreadMarker) {
        let lang = self.ivars().lang.get();
        let target: &AnyObject = self;
        let (pane_w, win_h, pad_x, card_w) = self.content_metrics();
        let (_, updatable_count, _) = self.count_summary();
        let (self_ver, self_build, _) = current_bundle_info();

        let title = make_bold_title(lang.pick("软件更新", "Updates"), 24.0, mtm);
        title.setFrame(CGRect::new(CGPoint::new(pad_x, 24.0), CGSize::new(300.0, 30.0)));
        host.addSubview(&title);

        let mut rx = pane_w - pad_x;
        let check_w = 104.0;
        rx -= check_w;
        let check_btn = HubCapsuleButton::new(
            if self.ivars().is_refreshing.get() {
                lang.pick("检查中…", "Checking…")
            } else {
                lang.pick("检查全部更新", "Check Updates")
            },
            CGRect::new(CGPoint::new(rx, 26.0), CGSize::new(check_w, 28.0)),
            CapsuleTone::SoftNeutral,
            12.0,
            0,
            target,
            objc2::sel!(hubRefreshAll:),
            mtm,
        );
        check_btn.set_enabled(!self.ivars().is_refreshing.get());
        host.addSubview(&check_btn);

        if updatable_count > 0 {
            let upd_w = 114.0;
            rx -= upd_w + 8.0;
            let upd_btn = HubCapsuleButton::new(
                &match lang {
                    Lang::Zh => format!("全部更新 ({updatable_count})"),
                    Lang::En => format!("Update All ({updatable_count})"),
                },
                CGRect::new(CGPoint::new(rx, 26.0), CGSize::new(upd_w, 28.0)),
                CapsuleTone::PrimaryAccent,
                12.0,
                0,
                target,
                objc2::sel!(hubUpdateAll:),
                mtm,
            );
            host.addSubview(&upd_btn);
        }

        let scroll_y = 68.0;
        let scroll_h = win_h - scroll_y;
        let scroll = NSScrollView::initWithFrame(
            NSScrollView::alloc(mtm),
            CGRect::new(CGPoint::new(0.0, scroll_y), CGSize::new(pane_w, scroll_h)),
        );
        scroll.setDrawsBackground(false);

        let doc = HubFlippedView::new(
            CGRect::new(CGPoint::ZERO, CGSize::new(pane_w, scroll_h)),
            mtm,
        );
        let mut cur_y = 6.0;

        let self_upd = self.ivars().self_update.borrow().clone();
        if let Some(m) = self_upd {
            let banner = self.build_self_update_banner(&m, card_w, mtm);
            banner.setFrame(CGRect::new(
                CGPoint::new(pad_x, cur_y),
                CGSize::new(card_w, 48.0),
            ));
            doc.addSubview(&banner);
            cur_y += 62.0;
        } else {
            let hub_card = HubCardView::new(
                CGRect::new(CGPoint::new(pad_x, cur_y), CGSize::new(card_w, 72.0)),
                SurfaceStyle::ElevatedCard,
                false,
                mtm,
            );
            let icon = NSImageView::initWithFrame(
                NSImageView::alloc(mtm),
                CGRect::new(CGPoint::new(16.0, 16.0), CGSize::new(40.0, 40.0)),
            );
            icon.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            let app = NSApplication::sharedApplication(mtm);
            if let Some(icon_img) = app.applicationIconImage() {
                icon.setImage(Some(&icon_img));
            }
            hub_card.addSubview(&icon);

            let t = make_bold_title(&format!("MistHub v{self_ver}"), 14.5, mtm);
            t.setFrame(CGRect::new(CGPoint::new(68.0, 16.0), CGSize::new(260.0, 19.0)));
            hub_card.addSubview(&t);

            let s = make_label(
                &match lang {
                    Lang::Zh => format!("Build {self_build} · 商店本体支持 Ed25519 + APFS 原子热更新"),
                    Lang::En => format!("Build {self_build} · Ed25519 + APFS atomic self-update ready"),
                },
                12.0,
                false,
                true,
                mtm,
            );
            s.setFrame(CGRect::new(CGPoint::new(68.0, 38.0), CGSize::new(420.0, 16.0)));
            hub_card.addSubview(&s);

            let btn = HubCapsuleButton::new(
                if self.ivars().is_checking_self_update.get() {
                    lang.pick("检查中…", "Checking…")
                } else {
                    lang.pick("检查商店更新", "Check Client")
                },
                CGRect::new(CGPoint::new(card_w - 118.0, 22.0), CGSize::new(102.0, 28.0)),
                CapsuleTone::SoftAccent,
                12.0,
                0,
                target,
                objc2::sel!(hubCheckSelfUpdate:),
                mtm,
            );
            btn.set_enabled(!self.ivars().is_checking_self_update.get());
            hub_card.addSubview(&btn);
            doc.addSubview(&hub_card);
            cur_y += 88.0;
        }

        let catalog = self.ivars().catalog.borrow();
        let local_map = self.ivars().local_apps.borrow();
        let remote_map = self.ivars().remote_apps.borrow();
        let active_tasks = self.ivars().active_tasks.borrow();

        let updatable_apps: Vec<(usize, &ManagedAppSpec)> = catalog
            .iter()
            .enumerate()
            .filter(|(_, spec)| {
                matches!(
                    evaluate_app_status(
                        local_map.get(&spec.id),
                        remote_map.get(&spec.id),
                        &spec.fallback_version
                    ),
                    AppStatus::UpdateAvailable { .. }
                ) || active_tasks.contains_key(&spec.id)
            })
            .collect();

        if updatable_apps.is_empty() {
            let ok_card = HubCardView::new(
                CGRect::new(CGPoint::new(pad_x, cur_y), CGSize::new(card_w, 72.0)),
                SurfaceStyle::ElevatedCard,
                false,
                mtm,
            );
            let iv = NSImageView::initWithFrame(
                NSImageView::alloc(mtm),
                CGRect::new(CGPoint::new(18.0, 22.0), CGSize::new(28.0, 28.0)),
            );
            iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            if let Some(img) = sf_symbol("checkmark.seal.fill", 24.0, true) {
                iv.setImage(Some(&img));
                iv.setContentTintColor(Some(&NSColor::systemGreenColor()));
            }
            ok_card.addSubview(&iv);

            let ok_title = make_bold_title(
                lang.pick("全部已安装软件均为最新版本", "All Installed Apps Are Up to Date"),
                14.0,
                mtm,
            );
            ok_title.setFrame(CGRect::new(CGPoint::new(56.0, 17.0), CGSize::new(400.0, 19.0)));
            ok_card.addSubview(&ok_title);

            let ok_sub = make_label(
                lang.pick(
                    "点击下方任意应用卡片的「•••」可查看更新日志或执行重装修复。",
                    "Click “•••” on any installed app below to view release notes or reinstall.",
                ),
                12.0,
                false,
                true,
                mtm,
            );
            ok_sub.setFrame(CGRect::new(CGPoint::new(56.0, 39.0), CGSize::new(480.0, 16.0)));
            ok_card.addSubview(&ok_sub);
            doc.addSubview(&ok_card);
            cur_y += 92.0;
        } else {
            for (idx, spec) in updatable_apps {
                let card = self.build_app_card(
                    idx as isize,
                    spec,
                    local_map.get(&spec.id),
                    remote_map.get(&spec.id),
                    active_tasks.get(&spec.id),
                    card_w,
                    mtm,
                );
                let ch = card.frame().size.height;
                card.setFrame(CGRect::new(
                    CGPoint::new(pad_x, cur_y),
                    CGSize::new(card_w, ch),
                ));
                doc.addSubview(&card);
                cur_y += ch + 16.0;
            }
        }

        let recent_installed: Vec<(usize, &ManagedAppSpec)> = catalog
            .iter()
            .enumerate()
            .filter(|(_, spec)| {
                matches!(
                    evaluate_app_status(
                        local_map.get(&spec.id),
                        remote_map.get(&spec.id),
                        &spec.fallback_version
                    ),
                    AppStatus::UpToDate
                ) && !active_tasks.contains_key(&spec.id)
            })
            .collect();

        if !recent_installed.is_empty() {
            let sec = make_colored_label(
                lang.pick("已是最新", "UP TO DATE"),
                11.5,
                true,
                &NSColor::secondaryLabelColor(),
                mtm,
            );
            sec.setFrame(CGRect::new(
                CGPoint::new(pad_x + 4.0, cur_y),
                CGSize::new(card_w, 16.0),
            ));
            doc.addSubview(&sec);
            cur_y += 24.0;

            for (idx, spec) in recent_installed {
                let card = self.build_app_card(
                    idx as isize,
                    spec,
                    local_map.get(&spec.id),
                    remote_map.get(&spec.id),
                    None,
                    card_w,
                    mtm,
                );
                let ch = card.frame().size.height;
                card.setFrame(CGRect::new(
                    CGPoint::new(pad_x, cur_y),
                    CGSize::new(card_w, ch),
                ));
                doc.addSubview(&card);
                cur_y += ch + 16.0;
            }
        }

        Self::finalize_scroll_pane(&scroll, &doc, pane_w, scroll_h, cur_y + 12.0);
        host.addSubview(&scroll);
    }

    fn build_submit_pane(&self, host: &HubFlippedView, mtm: MainThreadMarker) {
        let lang = self.ivars().lang.get();
        let target: &AnyObject = self;
        let (pane_w, win_h, pad_x, card_w) = self.content_metrics();
        let subtab = self.ivars().dev_subtab.get();

        // Clean macOS Sequoia toolbar header: crisp title left, soft-gray/white-thumb tabs right
        let title = make_bold_title(lang.pick("开发者中心", "Developer Hub"), 22.0, mtm);
        title.setFrame(CGRect::new(
            CGPoint::new(pad_x, 20.0),
            CGSize::new(220.0, 28.0),
        ));
        host.addSubview(&title);

        let owned_count = self
            .ivars()
            .github_session
            .borrow()
            .as_ref()
            .map(|s| {
                let handles = s.all_handles();
                self.ivars()
                    .catalog
                    .borrow()
                    .iter()
                    .filter(|spec| handles.iter().any(|h| spec.is_maintained_by(h)))
                    .count()
            })
            .unwrap_or(0);

        let my_apps_tab_lbl = if owned_count > 0 {
            match lang {
                Lang::Zh => format!("我的作品 ({owned_count})"),
                Lang::En => format!("My Apps ({owned_count})"),
            }
        } else {
            lang.pick("我的作品", "My Apps").to_string()
        };

        let seg_w = 276.0;
        let selected_idx = match subtab {
            DevSubTab::MyApps => 0,
            DevSubTab::SubmitNew => 1,
            DevSubTab::Guidelines => 2,
        };
        let subtab_seg = make_apple_segmented_tabs(
            &[
                my_apps_tab_lbl.as_str(),
                lang.pick("提交新应用", "Submit"),
                lang.pick("上架规范", "Rules"),
            ],
            selected_idx,
            CGRect::new(
                CGPoint::new(pane_w - pad_x - seg_w, 19.0),
                CGSize::new(seg_w, 28.0),
            ),
            target,
            objc2::sel!(hubSelectDevSubTab:),
            mtm,
        );
        host.addSubview(&subtab_seg);

        let hdr_sep = HubCardView::new(
            CGRect::new(CGPoint::new(0.0, 65.5), CGSize::new(pane_w, 0.5)),
            SurfaceStyle::Hairline,
            false,
            mtm,
        );
        host.addSubview(&hdr_sep);

        let scroll_y = 66.0;
        let scroll_h = win_h - scroll_y;
        let scroll = NSScrollView::initWithFrame(
            NSScrollView::alloc(mtm),
            CGRect::new(CGPoint::new(0.0, scroll_y), CGSize::new(pane_w, scroll_h)),
        );
        scroll.setDrawsBackground(false);

        let doc = HubFlippedView::new(
            CGRect::new(CGPoint::ZERO, CGSize::new(pane_w, scroll_h)),
            mtm,
        );

        let end_y = match subtab {
            DevSubTab::MyApps => self.build_dev_my_apps_view(&doc, pad_x, card_w, mtm),
            DevSubTab::SubmitNew => self.build_dev_submit_new_view(&doc, pad_x, card_w, mtm),
            DevSubTab::Guidelines => self.build_dev_guidelines_view(&doc, pad_x, card_w, mtm),
        };

        Self::finalize_scroll_pane(&scroll, &doc, pane_w, scroll_h, end_y + 16.0);
        host.addSubview(&scroll);
    }

    fn build_dev_auth_card(
        &self,
        pad_x: f64,
        y: f64,
        card_w: f64,
        for_submit: bool,
        mtm: MainThreadMarker,
    ) -> (Retained<HubCardView>, f64) {
        let lang = self.ivars().lang.get();
        let target: &AnyObject = self;
        let auth_flow = self.ivars().github_auth_flow.borrow().clone();

        match auth_flow {
            GitHubAuthFlow::AwaitingApproval { code, .. } => {
                let card_h = 228.0;
                let auth_card = HubCardView::new(
                    CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, card_h)),
                    SurfaceStyle::ElevatedCard,
                    false,
                    mtm,
                );

                let head = make_bold_title(
                    lang.pick("在浏览器中完成 GitHub 授权", "Authorize MistHub on GitHub"),
                    18.0,
                    mtm,
                );
                head.setFrame(CGRect::new(
                    CGPoint::new(26.0, 22.0),
                    CGSize::new(card_w - 52.0, 24.0),
                ));
                auth_card.addSubview(&head);

                let desc = make_wrapped_label(
                    lang.pick(
                        "8 位一次性授权码已自动复制到剪贴板，并在浏览器打开了 github.com/login/device。粘贴下方授权码并点击授权后，MistHub 将自动完成登录并加载你的公开 Rust 仓库。",
                        "Your 8-character code is copied to clipboard and github.com/login/device has opened in your browser. Paste the code and authorize — MistHub will sign in automatically.",
                    ),
                    12.5,
                    true,
                    CGRect::new(CGPoint::new(26.0, 50.0), CGSize::new(card_w - 52.0, 38.0)),
                    mtm,
                );
                auth_card.addSubview(&desc);

                let code_box = HubCardView::new(
                    CGRect::new(CGPoint::new(26.0, 100.0), CGSize::new(240.0, 54.0)),
                    SurfaceStyle::CodeWell,
                    false,
                    mtm,
                );
                let code_lbl =
                    NSTextField::labelWithString(&NSString::from_str(&code.user_code), mtm);
                code_lbl.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(
                    25.0,
                    unsafe { NSFontWeightBold },
                )));
                code_lbl.setAlignment(NSTextAlignment::Center);
                code_lbl.setTextColor(Some(&NSColor::controlAccentColor()));
                code_lbl.setFrame(CGRect::new(
                    CGPoint::new(8.0, 11.0),
                    CGSize::new(224.0, 32.0),
                ));
                code_box.addSubview(&code_lbl);
                auth_card.addSubview(&code_box);

                let spin = NSProgressIndicator::initWithFrame(
                    NSProgressIndicator::alloc(mtm),
                    CGRect::new(CGPoint::new(284.0, 119.0), CGSize::new(16.0, 16.0)),
                );
                spin.setStyle(NSProgressIndicatorStyle::Spinning);
                spin.setIndeterminate(true);
                unsafe { spin.startAnimation(None) };
                auth_card.addSubview(&spin);

                let wait_lbl = make_label(
                    lang.pick("正在等待浏览器授权确认…", "Waiting for browser authorization…"),
                    12.5,
                    true,
                    true,
                    mtm,
                );
                wait_lbl.setFrame(CGRect::new(
                    CGPoint::new(308.0, 118.0),
                    CGSize::new(card_w - 332.0, 18.0),
                ));
                auth_card.addSubview(&wait_lbl);

                let copy_code_btn = HubCapsuleButton::new(
                    lang.pick("复制授权码", "Copy Code"),
                    CGRect::new(CGPoint::new(26.0, 174.0), CGSize::new(112.0, 32.0)),
                    CapsuleTone::PrimaryAccent,
                    12.0,
                    0,
                    target,
                    objc2::sel!(hubCopyDeviceCode:),
                    mtm,
                );
                auth_card.addSubview(&copy_code_btn);

                let reopen_btn = HubCapsuleButton::new(
                    lang.pick("重新打开授权页 ↗", "Open Verify Page ↗"),
                    CGRect::new(CGPoint::new(148.0, 174.0), CGSize::new(148.0, 32.0)),
                    CapsuleTone::SoftAccent,
                    12.0,
                    0,
                    target,
                    objc2::sel!(hubOpenDeviceVerifyUrl:),
                    mtm,
                );
                auth_card.addSubview(&reopen_btn);

                let cancel_btn = HubCapsuleButton::new(
                    lang.pick("取消", "Cancel"),
                    CGRect::new(CGPoint::new(306.0, 174.0), CGSize::new(82.0, 32.0)),
                    CapsuleTone::SoftNeutral,
                    12.0,
                    0,
                    target,
                    objc2::sel!(hubCancelGitHubLogin:),
                    mtm,
                );
                auth_card.addSubview(&cancel_btn);

                (auth_card, card_h)
            }
            GitHubAuthFlow::Idle | GitHubAuthFlow::RequestingCode => {
                let is_req = matches!(auth_flow, GitHubAuthFlow::RequestingCode);
                let card_h = 210.0;
                let auth_card = HubCardView::new(
                    CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, card_h)),
                    SurfaceStyle::ElevatedCard,
                    false,
                    mtm,
                );

                let icon_bg = HubCardView::new(
                    CGRect::new(CGPoint::new(28.0, 28.0), CGSize::new(54.0, 54.0)),
                    SurfaceStyle::Pill {
                        r: 0.0,
                        g: 0.478,
                        b: 1.0,
                        alpha: 0.12,
                    },
                    false,
                    mtm,
                );
                if let Some(sym) = sf_symbol("person.badge.key.fill", 26.0, true) {
                    let iv = NSImageView::initWithFrame(
                        NSImageView::alloc(mtm),
                        CGRect::new(CGPoint::new(12.0, 12.0), CGSize::new(30.0, 30.0)),
                    );
                    iv.setImage(Some(&sym));
                    iv.setContentTintColor(Some(&NSColor::controlAccentColor()));
                    icon_bg.addSubview(&iv);
                }
                auth_card.addSubview(&icon_bg);

                let headline = if for_submit {
                    lang.pick(
                        "提交纯 Rust 应用前请先登录 GitHub",
                        "Sign in with GitHub to Submit a Rust App",
                    )
                } else {
                    lang.pick(
                        "使用 GitHub 登录开发者中心",
                        "Sign in to the Developer Hub",
                    )
                };
                let auth_title = make_bold_title(headline, 18.0, mtm);
                auth_title.setFrame(CGRect::new(
                    CGPoint::new(98.0, 28.0),
                    CGSize::new(card_w - 126.0, 24.0),
                ));
                auth_card.addSubview(&auth_title);

                let auth_desc = make_wrapped_label(
                    lang.pick(
                        "普通用户下载、更新和卸载软件完全免登录。\n开发者授权登录后，MistHub 会自动加载你名下已上架的作品以及公开 Rust 仓库，选定仓库即可一键自动填表（仅申请最小只读权限 read:user）。",
                        "Downloading, updating, and uninstalling apps never requires sign-in.\nSigning in with GitHub loads your listed apps and public Rust repos for one-click submission (read-only read:user scope).",
                    ),
                    12.5,
                    true,
                    CGRect::new(CGPoint::new(98.0, 58.0), CGSize::new(card_w - 126.0, 60.0)),
                    mtm,
                );
                auth_card.addSubview(&auth_desc);

                let login_btn = HubCapsuleButton::new(
                    if is_req {
                        lang.pick("正在连接 GitHub 授权…", "Connecting to GitHub…")
                    } else {
                        lang.pick("使用 GitHub 授权登录", "Sign in with GitHub")
                    },
                    CGRect::new(CGPoint::new(98.0, 138.0), CGSize::new(192.0, 36.0)),
                    CapsuleTone::PrimaryAccent,
                    13.0,
                    0,
                    target,
                    objc2::sel!(hubStartGitHubLogin:),
                    mtm,
                );
                login_btn.set_enabled(!is_req);
                auth_card.addSubview(&login_btn);

                let priv_lbl = make_label(
                    lang.pick(
                        "官方 OAuth Device Flow · 零密码 · 随时可退出",
                        "Official OAuth Device Flow · No passwords · Sign out anytime",
                    ),
                    11.5,
                    false,
                    true,
                    mtm,
                );
                priv_lbl.setFrame(CGRect::new(
                    CGPoint::new(304.0, 148.0),
                    CGSize::new(card_w - 324.0, 16.0),
                ));
                auth_card.addSubview(&priv_lbl);

                (auth_card, card_h)
            }
        }
    }

    fn build_dev_my_apps_view(
        &self,
        doc: &HubFlippedView,
        pad_x: f64,
        card_w: f64,
        mtm: MainThreadMarker,
    ) -> f64 {
        let lang = self.ivars().lang.get();
        let target: &AnyObject = self;
        let mut y = 22.0;

        let Some(session) = self.ivars().github_session.borrow().clone() else {
            let (card, h) = self.build_dev_auth_card(pad_x, y, card_w, false, mtm);
            doc.addSubview(&card);
            return y + h + 16.0;
        };

        let handles = session.all_handles();
        let owned_apps: Vec<(usize, ManagedAppSpec)> = self
            .ivars()
            .catalog
            .borrow()
            .iter()
            .enumerate()
            .filter(|(_, spec)| handles.iter().any(|h| spec.is_maintained_by(h)))
            .map(|(idx, spec)| (idx, spec.clone()))
            .collect();

        let repos = self.ivars().github_repos.borrow().clone();
        let rust_repo_count = repos.iter().filter(|r| r.is_rust()).count();
        let is_loading_repos = self.ivars().github_loading_repos.get();

        // 1. Clean Developer Account Card
        let profile_h = 80.0;
        let profile_card = HubCardView::new(
            CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, profile_h)),
            SurfaceStyle::ElevatedCard,
            false,
            mtm,
        );

        let avatar_v = NSImageView::initWithFrame(
            NSImageView::alloc(mtm),
            CGRect::new(CGPoint::new(20.0, 17.0), CGSize::new(46.0, 46.0)),
        );
        avatar_v.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        avatar_v.setWantsLayer(true);
        if let Some(layer) = avatar_v.layer() {
            layer.setCornerRadius(23.0);
            layer.setMasksToBounds(true);
        }
        if let Some(img) = cached_github_avatar_image(&session.login) {
            avatar_v.setImage(Some(&img));
        } else if let Some(sym) = sf_symbol("person.crop.circle.fill", 34.0, false) {
            avatar_v.setImage(Some(&sym));
        }
        profile_card.addSubview(&avatar_v);

        let display_title = if session.name.trim().is_empty()
            || session.name.eq_ignore_ascii_case(&session.login)
        {
            format!("@{}", session.login)
        } else {
            format!("{}  (@{})", session.display_name(), session.login)
        };
        let p_title = make_bold_title(&display_title, 15.5, mtm);
        p_title.setFrame(CGRect::new(
            CGPoint::new(78.0, 18.0),
            CGSize::new(card_w - 280.0, 20.0),
        ));
        profile_card.addSubview(&p_title);

        let p_sub_str = if is_loading_repos {
            lang.pick(
                "正在同步 GitHub 仓库与组织归属…",
                "Syncing GitHub repositories & organizations…",
            )
            .to_string()
        } else {
            match lang {
                Lang::Zh => format!(
                    "已上架 {} 款作品 · 已同步 {} 个公开仓库（{} 个 Rust 仓库）",
                    owned_apps.len(),
                    repos.len(),
                    rust_repo_count
                ),
                Lang::En => format!(
                    "{} listed app(s) · {} public repo(s) synced ({} Rust)",
                    owned_apps.len(),
                    repos.len(),
                    rust_repo_count
                ),
            }
        };
        let p_sub = make_label(&p_sub_str, 12.0, false, true, mtm);
        p_sub.setFrame(CGRect::new(
            CGPoint::new(78.0, 42.0),
            CGSize::new(card_w - 280.0, 17.0),
        ));
        profile_card.addSubview(&p_sub);

        let signout_w = 84.0;
        let refresh_w = 90.0;
        let signout_x = card_w - 20.0 - signout_w;
        let refresh_x = signout_x - 8.0 - refresh_w;

        let refresh_btn = HubCapsuleButton::new(
            if is_loading_repos {
                lang.pick("同步中…", "Syncing…")
            } else {
                lang.pick("同步仓库", "Sync Repos")
            },
            CGRect::new(
                CGPoint::new(refresh_x, 26.0),
                CGSize::new(refresh_w, 28.0),
            ),
            CapsuleTone::SoftAccent,
            11.5,
            0,
            target,
            objc2::sel!(hubRefreshGitHubData:),
            mtm,
        );
        refresh_btn.set_enabled(!is_loading_repos);
        profile_card.addSubview(&refresh_btn);

        let signout_btn = HubCapsuleButton::new(
            lang.pick("退出登录", "Sign Out"),
            CGRect::new(
                CGPoint::new(signout_x, 26.0),
                CGSize::new(signout_w, 28.0),
            ),
            CapsuleTone::SoftNeutral,
            11.5,
            0,
            target,
            objc2::sel!(hubSignOutGitHub:),
            mtm,
        );
        profile_card.addSubview(&signout_btn);

        doc.addSubview(&profile_card);
        y += profile_h + 24.0;

        // 2. Section Header + quick jump to Submit New App
        let sec_lbl = make_colored_label(
            lang.pick("我上架的纯 RUST 应用", "MY LISTED PURE-RUST APPS"),
            11.5,
            true,
            &NSColor::secondaryLabelColor(),
            mtm,
        );
        sec_lbl.setFrame(CGRect::new(
            CGPoint::new(pad_x + 4.0, y + 4.0),
            CGSize::new(300.0, 16.0),
        ));
        doc.addSubview(&sec_lbl);

        let new_btn = HubCapsuleButton::new(
            lang.pick("+ 提交新应用", "+ Submit App"),
            CGRect::new(
                CGPoint::new(pad_x + card_w - 112.0, y - 2.0),
                CGSize::new(112.0, 26.0),
            ),
            CapsuleTone::PrimaryAccent,
            11.5,
            0,
            target,
            objc2::sel!(hubGoDevSubmitNew:),
            mtm,
        );
        doc.addSubview(&new_btn);
        y += 32.0;

        // 3. Spacious Individual App Cards
        if owned_apps.is_empty() {
            let empty_h = 136.0;
            let empty_card = HubCardView::new(
                CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, empty_h)),
                SurfaceStyle::ElevatedCard,
                false,
                mtm,
            );
            let e_title = make_bold_title(
                lang.pick("还没有已上架的作品", "No Listed Apps Yet"),
                15.5,
                mtm,
            );
            e_title.setFrame(CGRect::new(
                CGPoint::new(24.0, 24.0),
                CGSize::new(card_w - 48.0, 20.0),
            ));
            empty_card.addSubview(&e_title);

            let e_sub = make_label(
                &match lang {
                    Lang::Zh => format!(
                        "当前账号 @{} 名下暂未收录应用，可切换到「提交新应用」从你的 GitHub 仓库一键导入。",
                        session.login
                    ),
                    Lang::En => format!(
                        "No apps listed under @{} yet. Switch to Submit App to auto-import from your GitHub repos.",
                        session.login
                    ),
                },
                12.5,
                false,
                true,
                mtm,
            );
            e_sub.setFrame(CGRect::new(
                CGPoint::new(24.0, 50.0),
                CGSize::new(card_w - 48.0, 18.0),
            ));
            empty_card.addSubview(&e_sub);

            let go_btn = HubCapsuleButton::new(
                lang.pick("前往提交首个 Rust 应用 →", "Submit Your First Rust App →"),
                CGRect::new(CGPoint::new(24.0, 84.0), CGSize::new(196.0, 32.0)),
                CapsuleTone::PrimaryAccent,
                12.0,
                0,
                target,
                objc2::sel!(hubGoDevSubmitNew:),
                mtm,
            );
            empty_card.addSubview(&go_btn);

            doc.addSubview(&empty_card);
            y += empty_h + 16.0;
        } else {
            let remote_map = self.ivars().remote_apps.borrow();
            for (cat_idx, spec) in owned_apps {
                let row_h = 80.0;
                let card = HubCardView::new(
                    CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, row_h)),
                    SurfaceStyle::ElevatedCard,
                    false,
                    mtm,
                );

                let icon_v = NSImageView::initWithFrame(
                    NSImageView::alloc(mtm),
                    CGRect::new(CGPoint::new(20.0, 18.0), CGSize::new(44.0, 44.0)),
                );
                icon_v.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
                let local_path = self
                    .ivars()
                    .local_apps
                    .borrow()
                    .get(&spec.id)
                    .map(|l| l.path.clone());
                if let Some(img) = resolve_app_icon(&spec.id, local_path.as_deref()) {
                    icon_v.setImage(Some(&img));
                } else if let Some(sym) = sf_symbol("app.fill", 24.0, false) {
                    icon_v.setImage(Some(&sym));
                }
                card.addSubview(&icon_v);

                let remote = remote_map.get(&spec.id);
                let ver = remote
                    .map(|r| r.version.as_str())
                    .unwrap_or(&spec.fallback_version);
                let dl_suffix = remote
                    .and_then(|r| r.downloads)
                    .map(|d| format!(" · {}", format_downloads(d, lang)))
                    .unwrap_or_default();

                let title_str = format!(
                    "{}  v{ver} · {}{dl_suffix}",
                    spec.name,
                    spec.trust_tier.badge_label(lang)
                );
                let t_lbl = make_bold_title(&title_str, 14.5, mtm);
                t_lbl.setFrame(CGRect::new(
                    CGPoint::new(78.0, 18.0),
                    CGSize::new(card_w - 290.0, 19.0),
                ));
                card.addSubview(&t_lbl);

                let mode_txt = match spec.install_source {
                    InstallSource::Ed25519Manifest { .. } => {
                        lang.pick("Ed25519 签名清单（发布即刻生效）", "Ed25519 Signed Manifest")
                    }
                    InstallSource::VerifiedArchive { .. } => {
                        lang.pick("SHA-256 校验包 / 自动同步", "SHA-256 Verified / Auto-Synced")
                    }
                    InstallSource::ExternalOnly => {
                        lang.pick("等待首次同步", "Pending Initial Sync")
                    }
                };
                let sub_lbl = make_label(
                    &format!("{} · {mode_txt}", spec.bundle_id),
                    12.0,
                    false,
                    true,
                    mtm,
                );
                sub_lbl.setFrame(CGRect::new(
                    CGPoint::new(78.0, 42.0),
                    CGSize::new(card_w - 290.0, 17.0),
                ));
                card.addSubview(&sub_lbl);

                let delist_w = 88.0;
                let edit_w = 96.0;
                let delist_x = card_w - 20.0 - delist_w;
                let edit_x = delist_x - 8.0 - edit_w;

                let edit_btn = HubCapsuleButton::new(
                    lang.pick("编辑清单 ↗", "Edit JSON ↗"),
                    CGRect::new(CGPoint::new(edit_x, 26.0), CGSize::new(edit_w, 28.0)),
                    CapsuleTone::SoftAccent,
                    11.5,
                    cat_idx as isize,
                    target,
                    objc2::sel!(hubEditListedManifest:),
                    mtm,
                );
                card.addSubview(&edit_btn);

                let delist_btn = HubCapsuleButton::new(
                    lang.pick("申请下架 ↗", "Delist ↗"),
                    CGRect::new(CGPoint::new(delist_x, 26.0), CGSize::new(delist_w, 28.0)),
                    CapsuleTone::SoftNeutral,
                    11.5,
                    cat_idx as isize,
                    target,
                    objc2::sel!(hubDelistListedApp:),
                    mtm,
                );
                card.addSubview(&delist_btn);

                doc.addSubview(&card);
                y += row_h + 12.0;
            }
        }
        y
    }

    fn build_dev_submit_new_view(
        &self,
        doc: &HubFlippedView,
        pad_x: f64,
        card_w: f64,
        mtm: MainThreadMarker,
    ) -> f64 {
        let lang = self.ivars().lang.get();
        let target: &AnyObject = self;
        let mut y = 20.0;

        let Some(session) = self.ivars().github_session.borrow().clone() else {
            let (card, h) = self.build_dev_auth_card(pad_x, y, card_w, true, mtm);
            doc.addSubview(&card);
            return y + h + 16.0;
        };

        let draft = self.ivars().submit_draft.borrow().clone();
        let repos = self.ivars().github_repos.borrow().clone();
        let is_loading_repos = self.ivars().github_loading_repos.get();

        // Authentic macOS Sequoia System Settings Inset Grouped Form constants
        let row_h = 42.0;
        let inset_x = 16.0;
        let label_w = 152.0;
        let field_x = inset_x + label_w + 12.0;
        let field_w = card_w - field_x - inset_x;

        let add_row_divider = |card: &HubCardView, ry: f64| {
            let sep = HubCardView::new(
                CGRect::new(
                    CGPoint::new(inset_x, ry),
                    CGSize::new(card_w - inset_x * 2.0, 0.5),
                ),
                SurfaceStyle::Hairline,
                false,
                mtm,
            );
            card.addSubview(&sep);
        };

        let add_row_label = |card: &HubCardView, ry: f64, title: &str| {
            let lbl = make_label(title, 13.0, false, false, mtm);
            lbl.setFrame(CGRect::new(
                CGPoint::new(inset_x, ry + 12.0),
                CGSize::new(label_w, 18.0),
            ));
            card.addSubview(&lbl);
        };

        // -------------------------------------------------------------------
        // Group 1: Auto-Import Sources (GitHub Repo + Local .app Info.plist)
        // -------------------------------------------------------------------
        let sec1 = make_colored_label(
            lang.pick("自动导入", "AUTO-FILL"),
            12.0,
            true,
            &NSColor::secondaryLabelColor(),
            mtm,
        );
        sec1.setFrame(CGRect::new(
            CGPoint::new(pad_x + 12.0, y),
            CGSize::new(300.0, 16.0),
        ));
        doc.addSubview(&sec1);
        y += 22.0;

        let src_card = HubCardView::new(
            CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, row_h * 2.0)),
            SurfaceStyle::ElevatedCard,
            false,
            mtm,
        );
        // Row 0: GitHub repository picker
        add_row_label(
            &src_card,
            0.0,
            lang.pick("从 GitHub 仓库导入", "From GitHub Repo"),
        );

        let (repo_label, repo_is_placeholder) = if let Some(sel_idx) = self.ivars().selected_repo_idx.get()
            && let Some(r) = repos.get(sel_idx)
        {
            (r.full_name.clone(), false)
        } else if is_loading_repos {
            (
                lang.pick("正在同步公开仓库…", "Loading repositories…").to_string(),
                true,
            )
        } else if repos.is_empty() {
            (
                lang.pick("暂无公开仓库（可手动填写）", "No public repos (fill manually)")
                    .to_string(),
                true,
            )
        } else {
            (
                lang.pick("选择公开仓库自动填充…", "Select a repository…").to_string(),
                true,
            )
        };
        let repo_picker = make_inline_picker_button(
            &repo_label,
            repo_is_placeholder,
            CGRect::new(CGPoint::new(field_x, 8.0), CGSize::new(field_w, 26.0)),
            target,
            objc2::sel!(hubOpenRepoPicker:),
            mtm,
        );
        src_card.addSubview(&repo_picker);

        // Row 1: Local .app bundle inspection (reads exact CFBundleIdentifier from Info.plist)
        add_row_divider(&src_card, row_h);
        add_row_label(
            &src_card,
            row_h,
            lang.pick("从本机 .app 读取", "From Local .app"),
        );
        let inspected_opt = self.ivars().last_inspected_app.borrow().clone();
        let (app_btn_title, app_btn_sym, app_btn_accent) = match inspected_opt {
            Some(ref label) => (label.as_str(), "checkmark.circle.fill", false),
            None => (
                lang.pick("选择 .app 自动识别 Bundle ID…", "Choose .app to Read Bundle ID…"),
                "folder",
                true,
            ),
        };
        let app_picker = make_inline_row_button(
            app_btn_title,
            app_btn_sym,
            app_btn_accent,
            CGRect::new(CGPoint::new(field_x, row_h + 8.0), CGSize::new(field_w, 26.0)),
            target,
            objc2::sel!(hubPickLocalAppBundle:),
            mtm,
        );
        src_card.addSubview(&app_picker);
        doc.addSubview(&src_card);
        y += row_h * 2.0 + 7.0;

        let probe_opt = self.ivars().last_release_probe.borrow().clone();
        let is_probe_ok = probe_opt.as_ref().is_some_and(|s| s.starts_with('✓'));
        let probe_hint = probe_opt.unwrap_or_else(|| {
            lang.pick(
                "可直接选择本机已打包的 .app 自动读取精准 Bundle ID，也可从 GitHub 仓库导入链接并探测最新 Release。",
                "Pick a local .app bundle to auto-read its exact Bundle ID, or import a GitHub repo to fill metadata & probe releases.",
            )
            .to_string()
        });
        let probe_lbl = if is_probe_ok {
            make_colored_label(&probe_hint, 11.5, false, &NSColor::systemGreenColor(), mtm)
        } else {
            make_label(&probe_hint, 11.5, false, true, mtm)
        };
        probe_lbl.setFrame(CGRect::new(
            CGPoint::new(pad_x + 12.0, y),
            CGSize::new(card_w - 24.0, 16.0),
        ));
        doc.addSubview(&probe_lbl);
        y += 28.0;

        // -------------------------------------------------------------------
        // Group 2: App Information (7-row authentic macOS Inset Grouped Form)
        // -------------------------------------------------------------------
        let sec2 = make_colored_label(
            lang.pick("应用信息", "APP INFORMATION"),
            12.0,
            true,
            &NSColor::secondaryLabelColor(),
            mtm,
        );
        sec2.setFrame(CGRect::new(
            CGPoint::new(pad_x + 12.0, y),
            CGSize::new(300.0, 16.0),
        ));
        doc.addSubview(&sec2);
        y += 22.0;

        let info_h = row_h * 8.0;
        let info_card = HubCardView::new(
            CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, info_h)),
            SurfaceStyle::ElevatedCard,
            false,
            mtm,
        );

        // Row 0: App Name
        add_row_label(&info_card, 0.0, lang.pick("应用名称", "App Name"));
        let f_name = make_inline_form_field(
            &draft.name,
            lang.pick("例如 FerroTerm", "e.g. FerroTerm"),
            CGRect::new(CGPoint::new(field_x, 11.0), CGSize::new(field_w, 20.0)),
            mtm,
        );
        info_card.addSubview(&f_name);

        // Row 1: Author
        let r1 = row_h;
        add_row_divider(&info_card, r1);
        add_row_label(&info_card, r1, lang.pick("开发者 / 组织", "Author / Org"));
        let f_author = make_inline_form_field(
            &draft.author,
            session.display_name(),
            CGRect::new(CGPoint::new(field_x, r1 + 11.0), CGSize::new(field_w, 20.0)),
            mtm,
        );
        info_card.addSubview(&f_author);

        // Row 2: Category (window-clamped native inline picker)
        let r2 = row_h * 2.0;
        add_row_divider(&info_card, r2);
        add_row_label(&info_card, r2, lang.pick("商店分类", "Category"));
        let cat_title = match draft.category {
            AppCategory::System => lang.pick("系统工具", "System"),
            AppCategory::Media => lang.pick("媒体影像", "Media"),
            AppCategory::Developer => lang.pick("编程开发", "Developer"),
        };
        let f_cat = make_inline_picker_button(
            cat_title,
            false,
            CGRect::new(CGPoint::new(field_x, r2 + 8.0), CGSize::new(field_w, 26.0)),
            target,
            objc2::sel!(hubOpenCategoryPicker:),
            mtm,
        );
        info_card.addSubview(&f_cat);

        // Row 3: Bundle ID
        let r3 = row_h * 3.0;
        add_row_divider(&info_card, r3);
        add_row_label(&info_card, r3, "Bundle ID");
        let f_bid = make_inline_form_field(
            &draft.bundle_id,
            "dev.example.yourapp",
            CGRect::new(CGPoint::new(field_x, r3 + 11.0), CGSize::new(field_w, 20.0)),
            mtm,
        );
        info_card.addSubview(&f_bid);

        // Row 4: Repository URL
        let r4 = row_h * 4.0;
        add_row_divider(&info_card, r4);
        add_row_label(
            &info_card,
            r4,
            match draft.mode {
                SubmissionMode::GithubReleases => lang.pick("GitHub 仓库", "GitHub Repo"),
                _ => lang.pick("仓库或主页", "Repository URL"),
            },
        );
        let f_repo = make_inline_form_field(
            &draft.repo_url,
            "https://github.com/owner/repo",
            CGRect::new(CGPoint::new(field_x, r4 + 11.0), CGSize::new(field_w, 20.0)),
            mtm,
        );
        info_card.addSubview(&f_repo);

        // Row 5: Rust Stack
        let r5 = row_h * 5.0;
        add_row_divider(&info_card, r5);
        add_row_label(&info_card, r5, lang.pick("Rust 技术栈", "Rust Stack"));
        let f_stack = make_inline_form_field(
            &draft.rust_stack,
            "Rust · objc2 · AppKit",
            CGRect::new(CGPoint::new(field_x, r5 + 11.0), CGSize::new(field_w, 20.0)),
            mtm,
        );
        info_card.addSubview(&f_stack);

        // Row 6: Tagline
        let r6 = row_h * 6.0;
        add_row_divider(&info_card, r6);
        add_row_label(&info_card, r6, lang.pick("一句话简介", "Tagline"));
        let f_tag = make_inline_form_field(
            &draft.tagline,
            lang.pick("简明说明它解决什么 macOS 痛点", "What macOS problem does it solve?"),
            CGRect::new(CGPoint::new(field_x, r6 + 11.0), CGSize::new(field_w, 20.0)),
            mtm,
        );
        info_card.addSubview(&f_tag);

        // Row 7: Optional Icon URL
        let r7 = row_h * 7.0;
        add_row_divider(&info_card, r7);
        add_row_label(&info_card, r7, lang.pick("图标链接（可选）", "Icon URL (Optional)"));
        let f_icon = make_inline_form_field(
            &draft.icon_url,
            "https://raw.githubusercontent.com/.../icon.png",
            CGRect::new(CGPoint::new(field_x, r7 + 11.0), CGSize::new(field_w, 20.0)),
            mtm,
        );
        info_card.addSubview(&f_icon);

        doc.addSubview(&info_card);
        y += info_h + 24.0;

        // -------------------------------------------------------------------
        // Group 3: Release Tracking (Progressive Disclosure Inset Group)
        // -------------------------------------------------------------------
        let sec3 = make_colored_label(
            lang.pick("版本追踪", "RELEASE TRACKING"),
            12.0,
            true,
            &NSColor::secondaryLabelColor(),
            mtm,
        );
        sec3.setFrame(CGRect::new(
            CGPoint::new(pad_x + 12.0, y),
            CGSize::new(300.0, 16.0),
        ));
        doc.addSubview(&sec3);
        y += 22.0;

        let is_auto_gh = draft.mode == SubmissionMode::GithubReleases;
        let rel_rows = if is_auto_gh { 2.0 } else { 3.0 };
        let rel_h = row_h * rel_rows;
        let rel_card = HubCardView::new(
            CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, rel_h)),
            SurfaceStyle::ElevatedCard,
            false,
            mtm,
        );

        add_row_label(
            &rel_card,
            0.0,
            lang.pick("更新获取方式", "Tracking Mode"),
        );
        let mode_title = match draft.mode {
            SubmissionMode::GithubReleases => {
                lang.pick("GitHub 自动追踪（推荐）", "GitHub Auto-Sync (Recommended)")
            }
            SubmissionMode::Ed25519Manifest => {
                lang.pick("Ed25519 签名清单 (latest.json)", "Ed25519 Signed Manifest")
            }
            SubmissionMode::VerifiedArchive => {
                lang.pick("单版本固定安装包 (.dmg / .zip)", "Fixed Archive (.dmg / .zip)")
            }
        };
        let f_mode = make_inline_picker_button(
            mode_title,
            false,
            CGRect::new(CGPoint::new(field_x, 8.0), CGSize::new(field_w, 26.0)),
            target,
            objc2::sel!(hubOpenModePicker:),
            mtm,
        );
        rel_card.addSubview(&f_mode);

        let (f_dl, f_sha_opt) = if is_auto_gh {
            add_row_divider(&rel_card, row_h);
            add_row_label(&rel_card, row_h, lang.pick("资产匹配正则", "Asset Regex"));
            let f_dl = make_inline_form_field(
                &draft.asset_regex,
                DEFAULT_GITHUB_ASSET_REGEX,
                CGRect::new(
                    CGPoint::new(field_x, row_h + 11.0),
                    CGSize::new(field_w, 20.0),
                ),
                mtm,
            );
            rel_card.addSubview(&f_dl);
            (f_dl, None)
        } else {
            let (dl_lbl, dl_ph, sha_lbl, sha_ph) = match draft.mode {
                SubmissionMode::Ed25519Manifest => (
                    lang.pick("清单链接", "Manifest URL"),
                    "https://github.com/owner/repo/releases/latest/download/latest.json",
                    lang.pick("Ed25519 公钥", "Ed25519 Pubkey"),
                    "64-char lowercase hex",
                ),
                _ => (
                    lang.pick("安装包链接", "Archive URL"),
                    "https://github.com/owner/repo/releases/download/v0.1.0/App.dmg",
                    lang.pick("SHA-256 摘要", "SHA-256 Digest"),
                    "64-char lowercase hex",
                ),
            };
            add_row_divider(&rel_card, row_h);
            add_row_label(&rel_card, row_h, dl_lbl);
            let f_dl = make_inline_form_field(
                &draft.download_url,
                dl_ph,
                CGRect::new(
                    CGPoint::new(field_x, row_h + 11.0),
                    CGSize::new(field_w, 20.0),
                ),
                mtm,
            );
            rel_card.addSubview(&f_dl);

            add_row_divider(&rel_card, row_h * 2.0);
            add_row_label(&rel_card, row_h * 2.0, sha_lbl);
            let f_sha = make_inline_form_field(
                &draft.sha256,
                sha_ph,
                CGRect::new(
                    CGPoint::new(field_x, row_h * 2.0 + 11.0),
                    CGSize::new(field_w, 20.0),
                ),
                mtm,
            );
            rel_card.addSubview(&f_sha);
            (f_dl, Some(f_sha))
        };

        doc.addSubview(&rel_card);
        y += rel_h + 7.0;

        let mode_footer = if is_auto_gh {
            lang.pick(
                "无需手动填写版本号或 SHA-256：审核合并后注册表 CI 每 6 小时自动追踪最新 GitHub Release 并校验摘要。",
                "No manual version or SHA-256 needed: registry CI auto-tracks new Releases & computes SHA-256 every 6h.",
            )
        } else {
            lang.pick(
                "提交前客户端与注册表 CI 均执行 5 维防重校验，防止重复上架或 Bundle ID 冲突。",
                "Both MistHub and registry CI enforce 5-way duplicate prevention before listing.",
            )
        };
        let footer_lbl = make_label(mode_footer, 11.5, false, true, mtm);
        footer_lbl.setFrame(CGRect::new(
            CGPoint::new(pad_x + 12.0, y),
            CGSize::new(card_w - 24.0, 16.0),
        ));
        doc.addSubview(&footer_lbl);
        y += 30.0;

        // -------------------------------------------------------------------
        // Native macOS Bottom Action Row (secondary left, primary CTA right)
        // -------------------------------------------------------------------
        let copy_btn = HubCapsuleButton::new(
            lang.pick("复制清单 JSON", "Copy JSON"),
            CGRect::new(CGPoint::new(pad_x, y), CGSize::new(114.0, 30.0)),
            CapsuleTone::SoftNeutral,
            12.0,
            0,
            target,
            objc2::sel!(hubCopySubmissionTemplate:),
            mtm,
        );
        doc.addSubview(&copy_btn);

        let submit_w = 148.0;
        let pr_w = 132.0;
        let submit_x = pad_x + card_w - submit_w;
        let pr_x = submit_x - 10.0 - pr_w;

        let pr_btn = HubCapsuleButton::new(
            lang.pick("直接提 PR ↗", "Open PR ↗"),
            CGRect::new(CGPoint::new(pr_x, y), CGSize::new(pr_w, 30.0)),
            CapsuleTone::SoftNeutral,
            12.0,
            0,
            target,
            objc2::sel!(hubSubmitViaPr:),
            mtm,
        );
        doc.addSubview(&pr_btn);

        let issue_btn = HubCapsuleButton::new(
            lang.pick("提交上架申请 ↗", "Submit App ↗"),
            CGRect::new(CGPoint::new(submit_x, y), CGSize::new(submit_w, 30.0)),
            CapsuleTone::PrimaryAccent,
            12.0,
            0,
            target,
            objc2::sel!(hubSubmitViaIssue:),
            mtm,
        );
        doc.addSubview(&issue_btn);

        *self.ivars().submit_form_refs.borrow_mut() = Some(SubmitFormRefs {
            name: f_name,
            author: f_author,
            bundle_id: f_bid,
            icon_url: f_icon,
            repo_url: f_repo,
            download_url: f_dl,
            sha256: f_sha_opt,
            rust_stack: f_stack,
            tagline: f_tag,
        });

        y + 42.0
    }

    fn build_dev_guidelines_view(
        &self,
        doc: &HubFlippedView,
        pad_x: f64,
        card_w: f64,
        mtm: MainThreadMarker,
    ) -> f64 {
        let lang = self.ivars().lang.get();
        let target: &AnyObject = self;
        let mut y = 22.0;

        let items = [
            (
                "cpu",
                (0.145, 0.388, 0.922),
                lang.pick("1. 纯 Rust 原生准入标准", "1. Pure-Rust Native Standard"),
                lang.pick(
                    "仅收录主体由 Rust 原生编写的 macOS 13+ 独立 .app 工具（拒绝 Electron / Tauri WebView 套壳）。支持 .dmg 与 .zip 发布包，需具备有效代码签名（ad-hoc 或 Developer ID）。",
                    "Only native macOS 13+ .app tools primarily built in Rust (no Electron / WebView wrappers). Supports .dmg and .zip releases with valid code signatures.",
                ),
            ),
            (
                "shield.lefthalf.filled",
                (0.051, 0.580, 0.533),
                lang.pick(
                    "2. 双重 5 维防重与原作者鉴权",
                    "2. Dual 5-Way Dedupe & Maintainer Ownership",
                ),
                lang.pick(
                    "客户端提交前与注册表 CI 均严格检查 id、Bundle ID、规范化仓库地址、.app 包名与规范化名称，杜绝重复上架。后续修改或下架已收录清单时，CI 自动校验 GitHub 账号是否位于 maintainers 名单。",
                    "Both MistHub and registry CI enforce unique id, Bundle ID, normalized repo URL, .app name, and normalized app name. Edits and delistings verify GitHub maintainer ownership automatically.",
                ),
            ),
            (
                "arrow.triangle.2.circlepath",
                (0.918, 0.345, 0.047),
                lang.pick(
                    "3. 上架一次，后续版本全自动同步",
                    "3. List Once, Zero-Maintenance Future Updates",
                ),
                lang.pick(
                    "首次上架由维护者人工审核合并，确保安全与体验；选用「GitHub 自动追踪」后，你只需照常发 GitHub Release，注册表机器人每 6 小时自动发现新版本并计算 SHA-256，无需手动提 PR 改版本号。",
                    "Initial listing is manually reviewed for safety. With 'GitHub Auto-Sync', publish normal GitHub Releases and our bot discovers new versions and computes real SHA-256 every 6 hours.",
                ),
            ),
            (
                "terminal.fill",
                (0.557, 0.267, 0.678),
                lang.pick(
                    "4. 声明式能力优先 · 特殊脚本严格特别审核",
                    "4. Declarative Capabilities & Strictly Audited Scripts",
                ),
                lang.pick(
                    "MistHub 本体不内置任何应用专属的系统集成。若应用需要特殊辅助操作（如访达扩展注册、LaunchAgent 重启、默认打开方式设置等），统一提交至 app-scripts/<id>/*.sh 经特别安全审核并锁定 SHA-256，运行前强制展示风险提示与完整源码。",
                    "MistHub has zero built-in per-app integrations. Any custom macOS helper action (FinderSync registration, LaunchAgent restart, default file handlers, etc.) must live in app-scripts/<id>/*.sh, pass special security review with SHA-256 pinning, and require explicit user risk confirmation with source preview.",
                ),
            ),
        ];

        for (sym, (r, g, b), title_txt, body_txt) in items {
            let card_h = 112.0;
            let card = HubCardView::new(
                CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, card_h)),
                SurfaceStyle::ElevatedCard,
                false,
                mtm,
            );

            let badge = HubCardView::new(
                CGRect::new(CGPoint::new(22.0, 22.0), CGSize::new(40.0, 40.0)),
                SurfaceStyle::Pill {
                    r,
                    g,
                    b,
                    alpha: 0.14,
                },
                false,
                mtm,
            );
            if let Some(img) = sf_symbol(sym, 18.0, true) {
                let iv = NSImageView::initWithFrame(
                    NSImageView::alloc(mtm),
                    CGRect::new(CGPoint::new(9.0, 9.0), CGSize::new(22.0, 22.0)),
                );
                iv.setImage(Some(&img));
                let tint = NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, 1.0);
                iv.setContentTintColor(Some(&tint));
                badge.addSubview(&iv);
            }
            card.addSubview(&badge);

            let t = make_bold_title(title_txt, 14.5, mtm);
            t.setFrame(CGRect::new(
                CGPoint::new(76.0, 20.0),
                CGSize::new(card_w - 98.0, 20.0),
            ));
            card.addSubview(&t);

            let body = make_wrapped_label(
                body_txt,
                12.0,
                true,
                CGRect::new(CGPoint::new(76.0, 44.0), CGSize::new(card_w - 98.0, 56.0)),
                mtm,
            );
            card.addSubview(&body);

            doc.addSubview(&card);
            y += card_h + 14.0;
        }

        // Audited Script Authoring Spec & Copyable Template Card
        let spec_card_h = 266.0;
        let spec_card = HubCardView::new(
            CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, spec_card_h)),
            SurfaceStyle::ElevatedCard,
            false,
            mtm,
        );

        let st = make_bold_title(
            lang.pick("辅助脚本编写规范（可选 · 需特别安全审核）", "Audited Helper Script Specification"),
            14.5,
            mtm,
        );
        st.setFrame(CGRect::new(
            CGPoint::new(22.0, 18.0),
            CGSize::new(card_w - 200.0, 20.0),
        ));
        spec_card.addSubview(&st);

        let cp_tpl_btn = HubCapsuleButton::new(
            lang.pick("复制脚本与 JSON 模板", "Copy Script Template"),
            CGRect::new(
                CGPoint::new(card_w - 22.0 - 152.0, 15.0),
                CGSize::new(152.0, 26.0),
            ),
            CapsuleTone::SoftAccent,
            11.5,
            0,
            target,
            objc2::sel!(hubCopyScriptExample:),
            mtm,
        );
        spec_card.addSubview(&cp_tpl_btn);

        let rules_body = make_wrapped_label(
            lang.pick(
                "• 路径与格式：必须存于 app-scripts/<app-id>/<name>.sh，纯 UTF-8 POSIX /bin/sh 且 ≤ 32 KB，由 /bin/sh -e 执行。\n• 注入环境变量：$MISTHUB_APP_PATH（本地 .app 路径）、$MISTHUB_APP_ID（应用 ID）；退出码 0 时 stdout 直接展示给用户。\n• 审核红线：禁止 sudo 提权、联网拉取执行（curl | sh）、base64 混淆与破坏性删除；绝不静默运行，每次执行均强制 SHA-256 校验并弹窗展示完整源码。",
                "• Path & Format: Must live in app-scripts/<app-id>/<name>.sh as plain UTF-8 POSIX /bin/sh (<= 32 KB), executed via /bin/sh -e.\n• Injected Env Vars: $MISTHUB_APP_PATH (installed .app path) and $MISTHUB_APP_ID; stdout on exit 0 is shown to the user.\n• Security Red Lines: No sudo, remote curl|sh, obfuscation, or destructive deletes; never auto-run — SHA-256 verified + full source preview every time.",
            ),
            11.5,
            true,
            CGRect::new(CGPoint::new(22.0, 46.0), CGSize::new(card_w - 44.0, 68.0)),
            mtm,
        );
        spec_card.addSubview(&rules_body);

        let code_box = HubCardView::new(
            CGRect::new(
                CGPoint::new(22.0, 120.0),
                CGSize::new(card_w - 44.0, 128.0),
            ),
            SurfaceStyle::CodeWell,
            false,
            mtm,
        );
        let snippet = "# app-scripts/<id>/setup-helper.sh\n#!/bin/sh\nset -e\nAPP_PATH=\"${MISTHUB_APP_PATH:-/Applications/YourApp.app}\"\n[ -d \"$APP_PATH\" ] || { echo \"App not found\"; exit 1; }\necho \"Ready: $MISTHUB_APP_ID ($APP_PATH)\"\n# apps/<id>.json -> \"auditedScripts\": [{\"id\":\"setup-helper\",\"scriptPath\":\"app-scripts/<id>/setup-helper.sh\",...}]";
        let code_lbl = make_mono_wrapped_label(
            snippet,
            10.5,
            CGRect::new(CGPoint::new(12.0, 10.0), CGSize::new(card_w - 68.0, 108.0)),
            mtm,
        );
        code_box.addSubview(&code_lbl);
        spec_card.addSubview(&code_box);

        doc.addSubview(&spec_card);
        y += spec_card_h + 14.0;

        // Public Registry Repository Link Card
        let repo_card_h = 74.0;
        let repo_card = HubCardView::new(
            CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, repo_card_h)),
            SurfaceStyle::ElevatedCard,
            false,
            mtm,
        );

        let rt = make_bold_title(
            lang.pick("公开注册表：MistRipple/misthub-registry", "Public Registry: MistRipple/misthub-registry"),
            13.5,
            mtm,
        );
        rt.setFrame(CGRect::new(
            CGPoint::new(22.0, 17.0),
            CGSize::new(card_w - 190.0, 18.0),
        ));
        repo_card.addSubview(&rt);

        let rs = make_label(
            lang.pick(
                "所有审核记录、清单 Schema、5 维查重脚本与 6 小时同步 CI 完全开源透明",
                "All manifests, schema validation, dedupe checks, and release sync workflows are open-source",
            ),
            11.5,
            false,
            true,
            mtm,
        );
        rs.setFrame(CGRect::new(
            CGPoint::new(22.0, 39.0),
            CGSize::new(card_w - 190.0, 16.0),
        ));
        repo_card.addSubview(&rs);

        let open_repo_btn = HubCapsuleButton::new(
            lang.pick("打开注册表仓库 ↗", "Open Registry ↗"),
            CGRect::new(
                CGPoint::new(card_w - 22.0 - 134.0, 23.0),
                CGSize::new(134.0, 28.0),
            ),
            CapsuleTone::SoftAccent,
            12.0,
            0,
            target,
            objc2::sel!(hubOpenRegistryRepo:),
            mtm,
        );
        repo_card.addSubview(&open_repo_btn);

        doc.addSubview(&repo_card);
        y + repo_card_h + 16.0
    }

    fn build_settings_pane(&self, host: &HubFlippedView, mtm: MainThreadMarker) {
        let lang = self.ivars().lang.get();
        let target: &AnyObject = self;
        let (pane_w, win_h, pad_x, card_w) = self.content_metrics();
        let (ver, build, _) = current_bundle_info();

        let title = make_bold_title(lang.pick("设置与关于", "Settings"), 24.0, mtm);
        title.setFrame(CGRect::new(
            CGPoint::new(pad_x, 22.0),
            CGSize::new(300.0, 30.0),
        ));
        host.addSubview(&title);

        let hdr_sep = HubCardView::new(
            CGRect::new(CGPoint::new(0.0, 65.5), CGSize::new(pane_w, 0.5)),
            SurfaceStyle::Hairline,
            false,
            mtm,
        );
        host.addSubview(&hdr_sep);

        let scroll_y = 66.0;
        let scroll_h = win_h - scroll_y;
        let scroll = NSScrollView::initWithFrame(
            NSScrollView::alloc(mtm),
            CGRect::new(CGPoint::new(0.0, scroll_y), CGSize::new(pane_w, scroll_h)),
        );
        scroll.setDrawsBackground(false);

        let doc = HubFlippedView::new(
            CGRect::new(CGPoint::ZERO, CGSize::new(pane_w, scroll_h)),
            mtm,
        );
        let mut y = 20.0;

        // -------------------------------------------------------------------
        // Section 1: General & Registry Source
        // -------------------------------------------------------------------
        let sec1 = make_colored_label(
            lang.pick("常规偏好", "GENERAL"),
            11.5,
            true,
            &NSColor::secondaryLabelColor(),
            mtm,
        );
        sec1.setFrame(CGRect::new(
            CGPoint::new(pad_x + 4.0, y),
            CGSize::new(260.0, 16.0),
        ));
        doc.addSubview(&sec1);
        y += 22.0;

        let card1 = HubCardView::new(
            CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, 124.0)),
            SurfaceStyle::ElevatedCard,
            false,
            mtm,
        );
        // Row 1: Language
        let lang_lbl = make_label(lang.pick("界面语言", "Language"), 13.5, true, false, mtm);
        lang_lbl.setFrame(CGRect::new(CGPoint::new(20.0, 14.0), CGSize::new(220.0, 18.0)));
        card1.addSubview(&lang_lbl);

        let lang_desc = make_label(
            lang.pick("即时切换中英文界面，无需重启", "Switches immediately without restart"),
            11.5,
            false,
            true,
            mtm,
        );
        lang_desc.setFrame(CGRect::new(CGPoint::new(20.0, 34.0), CGSize::new(340.0, 15.0)));
        card1.addSubview(&lang_desc);

        let seg = make_apple_segmented_tabs(
            &["中文", "English"],
            if lang == Lang::En { 1 } else { 0 },
            CGRect::new(CGPoint::new(card_w - 168.0, 18.0), CGSize::new(148.0, 26.0)),
            target,
            objc2::sel!(hubChangeLang:),
            mtm,
        );
        card1.addSubview(&seg);

        let sep1 = HubCardView::new(
            CGRect::new(CGPoint::new(20.0, 62.0), CGSize::new(card_w - 40.0, 0.5)),
            SurfaceStyle::Hairline,
            false,
            mtm,
        );
        card1.addSubview(&sep1);

        // Row 2: Live Registry Source
        let reg_lbl = make_label(
            lang.pick("公开软件注册表", "Public App Registry"),
            13.5,
            true,
            false,
            mtm,
        );
        reg_lbl.setFrame(CGRect::new(CGPoint::new(20.0, 74.0), CGSize::new(260.0, 18.0)));
        card1.addSubview(&reg_lbl);

        let reg_cnt = self.ivars().catalog.borrow().len();
        let reg_sub = make_label(
            &if self.ivars().synced_registry.get() {
                match lang {
                    Lang::Zh => format!("MistRipple/misthub-registry · 已同步 {reg_cnt} 款纯 Rust 应用"),
                    Lang::En => format!("MistRipple/misthub-registry · {reg_cnt} pure-Rust apps synced"),
                }
            } else {
                lang.pick(
                    "MistRipple/misthub-registry · 等待同步最新目录",
                    "MistRipple/misthub-registry · Pending sync",
                )
                .to_string()
            },
            11.5,
            false,
            true,
            mtm,
        );
        reg_sub.setFrame(CGRect::new(
            CGPoint::new(20.0, 94.0),
            CGSize::new(card_w - 140.0, 15.0),
        ));
        card1.addSubview(&reg_sub);

        let is_ref = self.ivars().is_refreshing.get();
        let sync_btn = HubCapsuleButton::new(
            if is_ref {
                lang.pick("同步中…", "Syncing…")
            } else {
                lang.pick("立即同步", "Sync Now")
            },
            CGRect::new(CGPoint::new(card_w - 110.0, 79.0), CGSize::new(90.0, 26.0)),
            CapsuleTone::SoftAccent,
            11.5,
            0,
            target,
            objc2::sel!(hubRefreshAll:),
            mtm,
        );
        sync_btn.set_enabled(!is_ref);
        card1.addSubview(&sync_btn);

        doc.addSubview(&card1);
        y += 146.0;

        // -------------------------------------------------------------------
        // Section 2: Launch Health & Quarantine Diagnostics (macOS Gatekeeper helper)
        // -------------------------------------------------------------------
        let sec2 = make_colored_label(
            lang.pick("应用启动诊断与无法打开修复", "LAUNCH DIAGNOSTICS & REPAIR"),
            11.5,
            true,
            &NSColor::secondaryLabelColor(),
            mtm,
        );
        sec2.setFrame(CGRect::new(
            CGPoint::new(pad_x + 4.0, y),
            CGSize::new(340.0, 16.0),
        ));
        doc.addSubview(&sec2);
        y += 22.0;

        let reports = self.ivars().health_reports.borrow().clone();
        let is_scanning = self.ivars().is_scanning_health.get();
        let issues: Vec<(usize, AppHealthReport)> = reports
            .iter()
            .enumerate()
            .filter(|(_, r)| !r.is_healthy())
            .map(|(i, r)| (i, r.clone()))
            .collect();
        let quarantined_cnt = issues.iter().filter(|(_, r)| r.has_quarantine).count();

        let issues_h = (issues.len() as f64) * 52.0;
        let footer_h = 114.0;
        let card2_h = 66.0 + issues_h + footer_h;
        let card2 = HubCardView::new(
            CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, card2_h)),
            SurfaceStyle::ElevatedCard,
            false,
            mtm,
        );

        let status_dot = HubCardView::new(
            CGRect::new(CGPoint::new(20.0, 29.0), CGSize::new(8.0, 8.0)),
            SurfaceStyle::StatusDot(if is_scanning || reports.is_empty() {
                DotTone::Amber
            } else if issues.is_empty() {
                DotTone::Green
            } else {
                DotTone::Amber
            }),
            false,
            mtm,
        );
        card2.addSubview(&status_dot);

        let diag_title = if is_scanning {
            lang.pick("正在检测已安装应用的签名与隔离状态…", "Scanning installed apps…")
                .to_string()
        } else if reports.is_empty() {
            lang.pick("尚未执行启动健康检测", "Ready to inspect installed apps")
                .to_string()
        } else if issues.is_empty() {
            match lang {
                Lang::Zh => format!("已检测 {} 款应用（含 MistHub），全部可正常打开", reports.len()),
                Lang::En => format!("{} app(s) checked (including MistHub) — all healthy", reports.len()),
            }
        } else {
            match lang {
                Lang::Zh => format!(
                    "检测到 {} 款应用存在隔离标记或签名异常，可能导致无法打开",
                    issues.len()
                ),
                Lang::En => format!(
                    "Found {} app(s) with quarantine or signature issues",
                    issues.len()
                ),
            }
        };
        let d_title_lbl = make_label(&diag_title, 13.5, true, false, mtm);
        d_title_lbl.setFrame(CGRect::new(
            CGPoint::new(36.0, 15.0),
            CGSize::new(card_w - 230.0, 18.0),
        ));
        card2.addSubview(&d_title_lbl);

        let d_sub_lbl = make_label(
            lang.pick(
                "自动检查 com.apple.quarantine 下载隔离标记与 codesign 严格签名完整性",
                "Inspects com.apple.quarantine flags and strict codesign integrity",
            ),
            11.5,
            false,
            true,
            mtm,
        );
        d_sub_lbl.setFrame(CGRect::new(
            CGPoint::new(36.0, 35.0),
            CGSize::new(card_w - 230.0, 15.0),
        ));
        card2.addSubview(&d_sub_lbl);

        let scan_w = 88.0;
        let scan_x = card_w - 20.0 - scan_w;
        let scan_btn = HubCapsuleButton::new(
            if is_scanning {
                lang.pick("检测中…", "Scanning…")
            } else {
                lang.pick("重新检测", "Re-scan")
            },
            CGRect::new(CGPoint::new(scan_x, 20.0), CGSize::new(scan_w, 26.0)),
            CapsuleTone::SoftNeutral,
            11.5,
            0,
            target,
            objc2::sel!(hubScanAppHealth:),
            mtm,
        );
        scan_btn.set_enabled(!is_scanning);
        card2.addSubview(&scan_btn);

        if quarantined_cnt > 0 {
            let fix_all_w = 104.0;
            let fix_all_btn = HubCapsuleButton::new(
                lang.pick("一键解除隔离", "Fix All"),
                CGRect::new(
                    CGPoint::new(scan_x - 8.0 - fix_all_w, 20.0),
                    CGSize::new(fix_all_w, 26.0),
                ),
                CapsuleTone::PrimaryAccent,
                11.5,
                0,
                target,
                objc2::sel!(hubRepairAllQuarantine:),
                mtm,
            );
            card2.addSubview(&fix_all_btn);
        }

        // Per-app issue rows when any app has quarantine or bad signature
        let mut cy = 66.0;
        for (rep_idx, rep) in &issues {
            let r_sep = HubCardView::new(
                CGRect::new(CGPoint::new(20.0, cy), CGSize::new(card_w - 40.0, 0.5)),
                SurfaceStyle::Hairline,
                false,
                mtm,
            );
            card2.addSubview(&r_sep);

            let reason = match (rep.has_quarantine, rep.signature_ok, lang) {
                (true, true, Lang::Zh) => "带有 com.apple.quarantine 隔离标记",
                (true, true, Lang::En) => "Carries com.apple.quarantine flag",
                (true, false, Lang::Zh) => "含隔离标记且签名校验未通过",
                (true, false, Lang::En) => "Quarantined & signature invalid",
                (false, false, Lang::Zh) => "codesign 签名完整性异常（建议重新覆盖安装）",
                (false, false, Lang::En) => "codesign integrity failed (reinstall recommended)",
                _ => "",
            };
            let item_lbl = make_label(
                &format!("{}  ·  {reason}", rep.name),
                12.5,
                true,
                false,
                mtm,
            );
            item_lbl.setFrame(CGRect::new(
                CGPoint::new(20.0, cy + 16.0),
                CGSize::new(card_w - 230.0, 18.0),
            ));
            card2.addSubview(&item_lbl);

            let copy_w = 88.0;
            let fix_w = 88.0;
            let copy_x = card_w - 20.0 - copy_w;
            let fix_x = copy_x - 8.0 - fix_w;

            let fix_btn = HubCapsuleButton::new(
                if rep.has_quarantine {
                    lang.pick("一键修复", "Fix Now")
                } else {
                    lang.pick("重装修复", "Reinstall")
                },
                CGRect::new(CGPoint::new(fix_x, cy + 13.0), CGSize::new(fix_w, 26.0)),
                CapsuleTone::SoftAccent,
                11.5,
                *rep_idx as isize,
                target,
                objc2::sel!(hubRepairSingleHealth:),
                mtm,
            );
            card2.addSubview(&fix_btn);

            let cp_btn = HubCapsuleButton::new(
                lang.pick("复制命令", "Copy Cmd"),
                CGRect::new(CGPoint::new(copy_x, cy + 13.0), CGSize::new(copy_w, 26.0)),
                CapsuleTone::SoftNeutral,
                11.5,
                *rep_idx as isize,
                target,
                objc2::sel!(hubCopySingleFixCmd:),
                mtm,
            );
            card2.addSubview(&cp_btn);
            cy += 52.0;
        }

        // Gatekeeper / "Apple 无法验证恶意软件" transparent recovery strip
        let sep_foot = HubCardView::new(
            CGRect::new(CGPoint::new(20.0, cy), CGSize::new(card_w - 40.0, 0.5)),
            SurfaceStyle::Hairline,
            false,
            mtm,
        );
        card2.addSubview(&sep_foot);

        let help_lbl = make_label(
            lang.pick(
                "遇到 macOS 提示「Apple 无法验证恶意软件」无法打开时，可在终端运行修复命令或在系统设置放行：",
                "If macOS blocks an unsigned/ad-hoc app, run the command below in Terminal or click 'Open Anyway':",
            ),
            11.5,
            false,
            true,
            mtm,
        );
        help_lbl.setFrame(CGRect::new(
            CGPoint::new(20.0, cy + 12.0),
            CGSize::new(card_w - 40.0, 16.0),
        ));
        card2.addSubview(&help_lbl);

        let code_box = HubCardView::new(
            CGRect::new(CGPoint::new(20.0, cy + 34.0), CGSize::new(card_w - 40.0, 32.0)),
            SurfaceStyle::CodeWell,
            false,
            mtm,
        );
        let cmd_lbl = make_mono_wrapped_label(
            "xattr -dr com.apple.quarantine /Applications/MistHub.app",
            11.5,
            CGRect::new(CGPoint::new(12.0, 8.0), CGSize::new(card_w - 64.0, 18.0)),
            mtm,
        );
        code_box.addSubview(&cmd_lbl);
        card2.addSubview(&code_box);

        let cp_self_btn = HubCapsuleButton::new(
            lang.pick("复制 MistHub 修复命令", "Copy Fix Command"),
            CGRect::new(CGPoint::new(20.0, cy + 75.0), CGSize::new(164.0, 26.0)),
            CapsuleTone::SoftAccent,
            11.5,
            0,
            target,
            objc2::sel!(hubCopySelfFixCmd:),
            mtm,
        );
        card2.addSubview(&cp_self_btn);

        let priv_btn = HubCapsuleButton::new(
            lang.pick("打开系统「隐私与安全性」↗", "Open Privacy & Security ↗"),
            CGRect::new(CGPoint::new(194.0, cy + 75.0), CGSize::new(186.0, 26.0)),
            CapsuleTone::SoftNeutral,
            11.5,
            0,
            target,
            objc2::sel!(hubOpenPrivacySecurity:),
            mtm,
        );
        card2.addSubview(&priv_btn);

        doc.addSubview(&card2);
        y += card2_h + 22.0;

        // -------------------------------------------------------------------
        // Section 3: Storage & Cache
        // -------------------------------------------------------------------
        let sec3 = make_colored_label(
            lang.pick("存储与缓存", "STORAGE & CACHE"),
            11.5,
            true,
            &NSColor::secondaryLabelColor(),
            mtm,
        );
        sec3.setFrame(CGRect::new(
            CGPoint::new(pad_x + 4.0, y),
            CGSize::new(260.0, 16.0),
        ));
        doc.addSubview(&sec3);
        y += 22.0;

        let cache_bytes = store_cache_size_bytes();
        let card3_cache = HubCardView::new(
            CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, 64.0)),
            SurfaceStyle::ElevatedCard,
            false,
            mtm,
        );

        let c_title = make_label(
            lang.pick("商店图标与头像缓存", "Store Icons & Avatar Cache"),
            13.5,
            true,
            false,
            mtm,
        );
        c_title.setFrame(CGRect::new(CGPoint::new(20.0, 14.0), CGSize::new(260.0, 18.0)));
        card3_cache.addSubview(&c_title);

        let c_sub = make_label(
            &match lang {
                Lang::Zh => format!(
                    "当前占用 {} · 清理后不影响已安装软件与 GitHub 登录状态",
                    format_file_size(cache_bytes)
                ),
                Lang::En => format!(
                    "Using {} · Clearing does not affect installed apps or GitHub sign-in",
                    format_file_size(cache_bytes)
                ),
            },
            11.5,
            false,
            true,
            mtm,
        );
        c_sub.setFrame(CGRect::new(
            CGPoint::new(20.0, 34.0),
            CGSize::new(card_w - 140.0, 15.0),
        ));
        card3_cache.addSubview(&c_sub);

        let clear_btn = HubCapsuleButton::new(
            lang.pick("清理缓存", "Clear Cache"),
            CGRect::new(CGPoint::new(card_w - 110.0, 19.0), CGSize::new(90.0, 26.0)),
            CapsuleTone::SoftNeutral,
            11.5,
            0,
            target,
            objc2::sel!(hubClearStoreCache:),
            mtm,
        );
        clear_btn.set_enabled(cache_bytes > 0);
        card3_cache.addSubview(&clear_btn);

        doc.addSubview(&card3_cache);
        y += 86.0;

        // -------------------------------------------------------------------
        // Section 4: About MistHub (Clean, Scalable Platform Links)
        // -------------------------------------------------------------------
        let sec4 = make_colored_label(
            lang.pick("关于 MISTHUB", "ABOUT MISTHUB"),
            11.5,
            true,
            &NSColor::secondaryLabelColor(),
            mtm,
        );
        sec4.setFrame(CGRect::new(
            CGPoint::new(pad_x + 4.0, y),
            CGSize::new(260.0, 16.0),
        ));
        doc.addSubview(&sec4);
        y += 22.0;

        let links: [(&str, &str, &str, objc2::runtime::Sel); 3] = [
            (
                "globe",
                lang.pick("商店官网", "Official Website"),
                "qulangya.com",
                objc2::sel!(hubOpenWebsite:),
            ),
            (
                "shippingbox",
                lang.pick("开放软件注册表", "Public App Registry"),
                "MistRipple/misthub-registry",
                objc2::sel!(hubOpenRegistryRepo:),
            ),
            (
                "chevron.left.forwardslash.chevron.right",
                lang.pick("GitHub 组织主页", "GitHub Organization"),
                "github.com/MistRipple",
                objc2::sel!(hubOpenGithubOrg:),
            ),
        ];

        let about_h = 76.0 + (links.len() as f64) * 45.0;
        let card4 = HubCardView::new(
            CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, about_h)),
            SurfaceStyle::ElevatedCard,
            false,
            mtm,
        );

        let icon = NSImageView::initWithFrame(
            NSImageView::alloc(mtm),
            CGRect::new(CGPoint::new(20.0, 16.0), CGSize::new(44.0, 44.0)),
        );
        icon.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        let app = NSApplication::sharedApplication(mtm);
        if let Some(icon_img) = app.applicationIconImage() {
            icon.setImage(Some(&icon_img));
        }
        card4.addSubview(&icon);

        let ab_title = make_bold_title(&format!("MistHub v{ver}"), 15.0, mtm);
        ab_title.setFrame(CGRect::new(CGPoint::new(76.0, 16.0), CGSize::new(260.0, 20.0)));
        card4.addSubview(&ab_title);

        let ab_sub = make_label(
            &format!(
                "Build {build} · {}",
                lang.pick(
                    "零后台常驻 · 纯 Rust 原生 macOS 应用商店",
                    "Zero-residency · Pure-Rust macOS Native App Store"
                )
            ),
            11.5,
            false,
            true,
            mtm,
        );
        ab_sub.setFrame(CGRect::new(CGPoint::new(76.0, 39.0), CGSize::new(440.0, 16.0)));
        card4.addSubview(&ab_sub);

        let checking_self = self.ivars().is_checking_self_update.get();
        let applying_self = self.ivars().is_applying_self_update.get();
        let upd_btn = HubCapsuleButton::new(
            if applying_self {
                lang.pick("更新中…", "Updating…")
            } else if checking_self {
                lang.pick("检查中…", "Checking…")
            } else {
                lang.pick("检查更新", "Check Update")
            },
            CGRect::new(CGPoint::new(card_w - 112.0, 24.0), CGSize::new(92.0, 28.0)),
            CapsuleTone::PrimaryAccent,
            12.0,
            0,
            target,
            objc2::sel!(hubCheckSelfUpdate:),
            mtm,
        );
        upd_btn.set_enabled(!checking_self && !applying_self);
        card4.addSubview(&upd_btn);

        for (i, (sym, l_title, l_val, sel)) in links.iter().enumerate() {
            let ry = 76.0 + i as f64 * 45.0;
            let sep = HubCardView::new(
                CGRect::new(CGPoint::new(20.0, ry), CGSize::new(card_w - 40.0, 0.5)),
                SurfaceStyle::Hairline,
                false,
                mtm,
            );
            card4.addSubview(&sep);

            let iv = NSImageView::initWithFrame(
                NSImageView::alloc(mtm),
                CGRect::new(CGPoint::new(20.0, ry + 14.0), CGSize::new(17.0, 17.0)),
            );
            iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            if let Some(img) = sf_symbol(sym, 14.0, false) {
                iv.setImage(Some(&img));
                iv.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
            }
            card4.addSubview(&iv);

            let lt = make_label(l_title, 13.0, false, false, mtm);
            lt.setFrame(CGRect::new(CGPoint::new(46.0, ry + 14.0), CGSize::new(220.0, 17.0)));
            card4.addSubview(&lt);

            let lv = make_colored_label(l_val, 12.0, false, &NSColor::tertiaryLabelColor(), mtm);
            lv.setAlignment(NSTextAlignment::Right);
            lv.setFrame(CGRect::new(
                CGPoint::new(card_w - 250.0, ry + 14.0),
                CGSize::new(212.0, 17.0),
            ));
            card4.addSubview(&lv);

            let chev = NSImageView::initWithFrame(
                NSImageView::alloc(mtm),
                CGRect::new(CGPoint::new(card_w - 30.0, ry + 16.0), CGSize::new(12.0, 12.0)),
            );
            if let Some(img) = sf_symbol("chevron.right", 11.0, true) {
                chev.setImage(Some(&img));
                chev.setContentTintColor(Some(&NSColor::tertiaryLabelColor()));
            }
            card4.addSubview(&chev);

            let hit = make_transparent_hit_button(
                CGRect::new(CGPoint::new(0.0, ry), CGSize::new(card_w, 45.0)),
                0,
                mtm,
            );
            unsafe {
                hit.setTarget(Some(target));
                hit.setAction(Some(*sel));
            }
            card4.addSubview(&hit);
        }

        doc.addSubview(&card4);
        y += about_h + 24.0;

        Self::finalize_scroll_pane(&scroll, &doc, pane_w, scroll_h, y + 12.0);
        host.addSubview(&scroll);
    }

    fn build_self_update_banner(
        &self,
        m: &UpdateManifest,
        card_w: f64,
        mtm: MainThreadMarker,
    ) -> Retained<HubCardView> {
        let lang = self.ivars().lang.get();
        let target: &AnyObject = self;
        let banner = HubCardView::new(
            CGRect::new(CGPoint::ZERO, CGSize::new(card_w, 48.0)),
            SurfaceStyle::UpdateBanner,
            false,
            mtm,
        );
        let txt = make_label(
            &match lang {
                Lang::Zh => format!("MistHub v{} 新版本已发布，支持一键校验热更新", m.version),
                Lang::En => {
                    format!("MistHub v{} is available for one-click verified update", m.version)
                }
            },
            12.5,
            true,
            false,
            mtm,
        );
        txt.setFrame(CGRect::new(
            CGPoint::new(16.0, 15.0),
            CGSize::new(card_w - 170.0, 18.0),
        ));
        banner.addSubview(&txt);

        let btn = HubCapsuleButton::new(
            if self.ivars().is_applying_self_update.get() {
                lang.pick("更新中…", "Updating…")
            } else {
                lang.pick("立即更新并重启", "Update & Relaunch")
            },
            CGRect::new(CGPoint::new(card_w - 144.0, 10.0), CGSize::new(130.0, 28.0)),
            CapsuleTone::PrimaryAccent,
            12.0,
            0,
            target,
            objc2::sel!(hubApplySelfUpdate:),
            mtm,
        );
        btn.set_enabled(!self.ivars().is_applying_self_update.get());
        banner.addSubview(&btn);
        banner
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
