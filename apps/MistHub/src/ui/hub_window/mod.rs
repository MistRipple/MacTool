mod app_commands;
mod brew_pane;
mod health_commands;
mod mgmt_ui;
mod submission_commands;
mod uninstall_pane;

mod catalog_view;
mod detail_pane;
mod dev_hub_pane;
mod install_queue;
mod screenshots;
mod settings_pane;
mod store_panes;
mod tasks;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use self::install_queue::{InstallJob, InstallQueue, SelfUpdatePhase};
use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchTime};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSAlertStyle, NSAnimatablePropertyContainer, NSAnimationContext, NSApplication,
    NSAutoresizingMaskOptions, NSBackingStoreType, NSButton, NSColor, NSControlStateValueOn,
    NSControlTextEditingDelegate, NSFocusRingType, NSFont, NSFontWeightBold, NSImageScaling,
    NSImageView, NSLineBreakMode, NSMenu, NSMenuItem, NSModalResponse, NSModalResponseOK,
    NSOpenPanel, NSProgressIndicator, NSProgressIndicatorStyle, NSScrollView, NSScrollerStyle,
    NSSearchField, NSSearchFieldDelegate, NSTextAlignment, NSTextField, NSTextFieldDelegate,
    NSView, NSWindow, NSWindowDelegate, NSWindowStyleMask, NSWindowTitleVisibility,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSNotification, NSObject, NSObjectProtocol, NSString, NSURL};

use misthub::core::catalog::{
    AppCategory, AppStatus, AppTrustTier, DEFAULT_GITHUB_ASSET_REGEX, GITHUB_ORG_URL,
    InstallSource, LocalAppInfo, ManagedAppSpec, REGISTRY_REPO_URL, RemoteReleaseInfo,
    SubmissionDraft, SubmissionMode, WEBSITE_HOME_URL, curate_featured_sections,
    evaluate_app_status, normalize_repo_identity, sort_catalog_indices, unix_now_secs,
};
use misthub::core::updater::{MISTHUB_RELEASES_PAGE_URL, UpdateManifest};
use misthub::core::{
    Lang, format_downloads, format_downloads_compact, format_file_size, format_speed,
};

use crate::platform::actions::{execute_audited_script, fetch_and_verify_audited_script};
use crate::platform::github_auth::{
    DevicePollOutcome, DirectSubmissionResult, DirectSubmitError, GitHubDeviceCode, GitHubRepoItem,
    GitHubSession, clear_github_session, fetch_authenticated_session, fetch_avatar_to_cache,
    fetch_latest_release_probe, fetch_user_public_repos, load_github_session, poll_device_token,
    probe_repo_icon_url, request_device_code, save_github_session, submit_registry_issue_direct,
    submit_registry_pr_direct,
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
use crate::ui::widgets::{
    CapsuleTone, DotTone, InlineFeedbackSlot, InlineFeedbackState, MistCapsuleButton, MistCardView,
    MistFlippedView, MistSplitActionButton, SurfaceStyle, ThreeWayChoice, ToastTone, confirm_alert,
    create_window_glass_backdrop, make_apple_segmented_tabs, make_bold_title, make_colored_label,
    make_floating_toast, make_inline_form_field, make_inline_picker_button, make_inline_row_button,
    make_label, make_mono_wrapped_label, make_pill, make_symbol_button,
    make_transparent_hit_button, make_wrapped_label, popup_menu_inside_window, sf_symbol,
    show_alert, three_way_alert,
};
use crate::ui::{
    cached_github_avatar_image, clear_app_icon_cache, invalidate_github_avatar_cache,
    resolve_app_icon,
};

const DEFAULT_WIN_W: f64 = 980.0;
const DEFAULT_WIN_H: f64 = 680.0;
const MIN_WIN_W: f64 = 860.0;
const MIN_WIN_H: f64 = 580.0;
const WINDOW_CORNER_R: f64 = 18.0;
const SIDEBAR_W: f64 = 76.0; // Slim Liquid Glass icon rail (symmetrically frames macOS traffic lights)
const SIDEBAR_NAV_TOP: f64 = 46.0;
const SEARCH_FIELD_W: f64 = 204.0;
const MAX_CARD_W: f64 = 1320.0;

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
    Homebrew,
    Uninstall,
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
    button: Retained<MistCapsuleButton>,
    detail_label: Option<Retained<NSTextField>>,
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
    rail_glass: Retained<NSView>,
    rail_tint: Retained<MistCardView>,
    rail_divider: Retained<MistCardView>,
    content_canvas: Retained<MistCardView>,
    search_field: Retained<NSSearchField>,
    sidebar_nav_host: Retained<MistFlippedView>,
    content_host: Retained<MistFlippedView>,
    toast_host: Retained<MistFlippedView>,
    active_tab: Cell<NavTab>,
    lang: Cell<Lang>,
    search_query: RefCell<String>,
    is_refreshing: Cell<bool>,
    is_checking_self_update: Cell<bool>,
    synced_registry: Cell<bool>,
    verified_manifests: Cell<usize>,
    catalog: RefCell<Vec<ManagedAppSpec>>,
    local_apps: RefCell<HashMap<String, LocalAppInfo>>,
    remote_apps: RefCell<HashMap<String, RemoteReleaseInfo>>,
    busy_quick_actions: RefCell<HashSet<String>>,
    active_tasks: RefCell<HashMap<String, ActiveTaskState>>,
    install_queue: RefCell<InstallQueue>,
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
    is_submitting_app: Cell<bool>,
    last_submission_result: RefCell<Option<DirectSubmissionResult>>,
    health_reports: RefCell<Vec<AppHealthReport>>,
    is_scanning_health: Cell<bool>,
    selected_detail_app_id: RefCell<Option<String>>,
    lightbox_screenshot: RefCell<Option<(String, usize)>>,
    detail_carousel_scroll: RefCell<Option<Retained<NSScrollView>>>,
    detail_carousel_step: Cell<f64>,
    screenshots: RefCell<screenshots::Screenshots>,
    catalog_view: RefCell<Option<catalog_view::CatalogView>>,
    store_layout: RefCell<Option<store_panes::StoreLiveLayout>>,
    active_scroll_view: RefCell<Option<Retained<NSScrollView>>>,
    active_scroll_content_h: Cell<f64>,
    active_scroll_key: RefCell<String>,
    pending_scroll_y: Cell<Option<f64>>,
    resize_gen: Cell<u64>,
    last_built_pane_w: Cell<f64>,
    last_resize_rebuild: Cell<std::time::Instant>,
    pending_width_rebuild: Cell<bool>,
    inline_feedback: RefCell<HashMap<String, InlineFeedbackState>>,
    feedback_slots: RefCell<HashMap<String, Vec<Retained<InlineFeedbackSlot>>>>,
    feedback_subtitles: RefCell<HashMap<String, Vec<FeedbackSubtitleEntry>>>,
    feedback_gen: Cell<u64>,
    toast: RefCell<Option<ToastState>>,
    toast_gen: Cell<u64>,
    brew: RefCell<brew_pane::BrewPaneState>,
    uninstall: RefCell<uninstall_pane::UninstallPaneState>,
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
            self.handle_live_window_resize(false);
        }

        #[unsafe(method(windowDidEndLiveResize:))]
        fn window_did_end_live_resize(&self, _notification: &NSNotification) {
            self.handle_live_window_resize(true);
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
        #[unsafe(method(hubGalleryScrolled:))]
        fn gallery_scrolled(&self, _note: &NSNotification) {
            self.update_gallery(MainThreadMarker::from(self));
        }

        #[unsafe(method(hubCatalogScrolled:))]
        fn catalog_scrolled(&self, _note: &NSNotification) {
            self.update_cards(MainThreadMarker::from(self));
        }

        #[unsafe(method(hubBrewListScrolled:))]
        fn brew_list_scrolled(&self, _note: &NSNotification) {
            self.update_brew_list_rows(MainThreadMarker::from(self));
        }

        #[unsafe(method(hubUninstallListScrolled:))]
        fn uninstall_list_scrolled(&self, _note: &NSNotification) {
            self.update_uninstall_list_rows(MainThreadMarker::from(self));
        }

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
                8 => NavTab::Homebrew,
                9 => NavTab::Uninstall,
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
            self.handle_primary_app(sender);
        }

        #[unsafe(method(hubOpenAppMenu:))]
        fn act_open_app_more_menu(&self, sender: &NSButton) {
            self.handle_open_app_more_menu(sender);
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
            self.handle_menu_diagnose_app(sender);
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
            if self.ivars().install_queue.borrow_mut().remove_app(&spec.id) {
                self.rebuild_ui();
            }
        }

        // --- App Detail Navigation & Quick Links ---
        #[unsafe(method(hubOpenAppDetail:))]
        fn act_open_app_detail(&self, sender: &NSButton) {
            let Some(spec) = self.app_by_tag(sender.tag()) else {
                return;
            };
            *self.ivars().lightbox_screenshot.borrow_mut() = None;
            *self.ivars().selected_detail_app_id.borrow_mut() = Some(spec.id.clone());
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

        #[unsafe(method(hubOpenAppAuthor:))]
        fn act_open_app_author(&self, sender: &NSButton) {
            if let Some(spec) = self.app_by_tag(sender.tag()) {
                let _ = open_external_url(&spec.author_url());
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
            *self.ivars().last_submission_result.borrow_mut() = None;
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
            self.handle_pick_local_app_bundle();
        }

        #[unsafe(method(hubOpenRepoPicker:))]
        fn act_open_repo_picker(&self, sender: &NSButton) {
            self.handle_open_repo_picker(sender);
        }

        #[unsafe(method(hubPickGitHubRepo:))]
        fn act_pick_github_repo(&self, sender: &NSMenuItem) {
            self.handle_pick_github_repo(sender);
        }

        #[unsafe(method(hubOpenCategoryPicker:))]
        fn act_open_category_picker(&self, sender: &NSButton) {
            self.handle_open_category_picker(sender);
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
            self.handle_open_mode_picker(sender);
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
            self.handle_copy_submission_template();
        }

        #[unsafe(method(hubSubmitViaIssue:))]
        fn act_submit_via_issue(&self, _sender: Option<&AnyObject>) {
            self.submit_app_direct_async(false);
        }

        #[unsafe(method(hubSubmitViaPr:))]
        fn act_submit_via_pr(&self, _sender: Option<&AnyObject>) {
            self.submit_app_direct_async(true);
        }

        #[unsafe(method(hubOpenLastSubmission:))]
        fn act_open_last_submission(&self, _sender: Option<&AnyObject>) {
            if let Some(res) = self.ivars().last_submission_result.borrow().as_ref() {
                let _ = open_external_url(&res.html_url);
            }
        }

        #[unsafe(method(hubCopyScriptExample:))]
        fn act_copy_script_example(&self, _sender: Option<&AnyObject>) {
            self.handle_copy_script_example();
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
            self.handle_repair_all_quarantine();
        }

        #[unsafe(method(hubRepairSingleHealth:))]
        fn act_repair_single_health(&self, sender: &NSButton) {
            self.handle_repair_single_health(sender);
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
            self.handle_repair_picked_app();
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
            let manifest = self.ivars().install_queue.borrow().manifest().cloned();
            if let Some(m) = manifest {
                self.request_misthub_self_update(m);
            }
        }

        // --- Homebrew Manager Actions ---
        #[unsafe(method(hubBrewTab:))]
        fn act_brew_tab(&self, sender: &NSButton) {
            self.handle_brew_tab(sender.tag());
        }

        #[unsafe(method(hubBrewFilterMenu:))]
        fn act_brew_filter_menu(&self, _sender: Option<&AnyObject>) {
            self.handle_brew_filter_menu();
        }

        #[unsafe(method(hubBrewFilterPick:))]
        fn act_brew_filter_pick(&self, sender: &NSMenuItem) {
            self.handle_brew_filter(sender.tag());
        }

        #[unsafe(method(hubBrewSortPick:))]
        fn act_brew_sort_pick(&self, sender: &NSMenuItem) {
            self.handle_brew_sort_pick(sender.tag());
        }

        #[unsafe(method(hubBrewDetailMoreMenu:))]
        fn act_brew_detail_more_menu(&self, _sender: Option<&AnyObject>) {
            self.handle_brew_detail_more_menu();
        }

        #[unsafe(method(hubBrewDetailPinToggle:))]
        fn act_brew_detail_pin_toggle(&self, _sender: Option<&AnyObject>) {
            self.handle_brew_detail_pin_toggle();
        }

        #[unsafe(method(hubBrewLocalSearch:))]
        fn act_brew_local_search(&self, sender: &NSSearchField) {
            self.handle_brew_local_search(sender);
        }

        #[unsafe(method(hubBrewDiscoverSearch:))]
        fn act_brew_discover_search(&self, sender: &NSSearchField) {
            self.handle_brew_discover_search(sender);
        }

        #[unsafe(method(hubBrewDiscoverGo:))]
        fn act_brew_discover_go(&self, _sender: Option<&AnyObject>) {
            self.handle_brew_discover_go();
        }

        #[unsafe(method(hubBrewQuickQuery:))]
        fn act_brew_quick_query(&self, sender: &NSButton) {
            self.handle_brew_quick_query(sender.tag());
        }

        #[unsafe(method(hubBrewSelectRow:))]
        fn act_brew_select_row(&self, sender: &NSButton) {
            self.handle_brew_select_row(sender.tag());
        }

        #[unsafe(method(hubBrewReload:))]
        fn act_brew_reload(&self, _sender: Option<&AnyObject>) {
            self.launch_brew_load();
        }

        #[unsafe(method(hubBrewUpdateIndex:))]
        fn act_brew_update_index(&self, _sender: Option<&AnyObject>) {
            self.launch_brew_op(misthub::core::brew::BrewOp::Update);
        }

        #[unsafe(method(hubBrewCleanupMenu:))]
        fn act_brew_cleanup_menu(&self, _sender: Option<&AnyObject>) {
            self.handle_brew_cleanup_menu();
        }

        #[unsafe(method(hubBrewCleanup:))]
        fn act_brew_cleanup(&self, _sender: Option<&AnyObject>) {
            self.handle_brew_cleanup();
        }

        #[unsafe(method(hubBrewAutoremove:))]
        fn act_brew_autoremove(&self, _sender: Option<&AnyObject>) {
            self.handle_brew_autoremove();
        }

        #[unsafe(method(hubBrewUpgradeAll:))]
        fn act_brew_upgrade_all(&self, _sender: Option<&AnyObject>) {
            self.handle_brew_upgrade_all();
        }

        #[unsafe(method(hubBrewCancel:))]
        fn act_brew_cancel(&self, _sender: Option<&AnyObject>) {
            self.brew_cancel_current();
        }

        #[unsafe(method(hubBrewDetailAction:))]
        fn act_brew_detail_action(&self, sender: &NSButton) {
            self.handle_brew_detail_action(sender.tag());
        }

        #[unsafe(method(hubBrewRevealPath:))]
        fn act_brew_reveal_path(&self, _sender: Option<&AnyObject>) {
            self.handle_brew_reveal_path();
        }

        #[unsafe(method(hubBrewOpenHomepage:))]
        fn act_brew_open_homepage(&self, _sender: Option<&AnyObject>) {
            self.handle_brew_open_homepage();
        }

        #[unsafe(method(hubBrewCopyCmd:))]
        fn act_brew_copy_cmd(&self, _sender: Option<&AnyObject>) {
            self.handle_brew_copy_cmd();
        }

        #[unsafe(method(hubBrewCopyInstall:))]
        fn act_brew_copy_install(&self, _sender: Option<&AnyObject>) {
            self.handle_brew_copy_install_cmd();
        }

        #[unsafe(method(hubBrewToggleRes:))]
        fn act_brew_toggle_res(&self, sender: &NSButton) {
            self.handle_brew_toggle_residual(sender);
        }

        #[unsafe(method(hubBrewToggleAllRes:))]
        fn act_brew_toggle_all_res(&self, _sender: Option<&AnyObject>) {
            self.handle_brew_toggle_all_residuals();
        }

        #[unsafe(method(hubBrewRevealRes:))]
        fn act_brew_reveal_res(&self, sender: &NSButton) {
            self.handle_brew_reveal_residual(sender.tag());
        }

        #[unsafe(method(hubBrewRemoveModeMenu:))]
        fn act_brew_remove_mode_menu(&self, _sender: Option<&AnyObject>) {
            self.handle_brew_remove_mode_menu();
        }

        #[unsafe(method(hubBrewRemoveModePick:))]
        fn act_brew_remove_mode_pick(&self, sender: &NSMenuItem) {
            self.handle_brew_remove_mode_pick(sender.tag());
        }

        #[unsafe(method(hubBrewUninstallExecute:))]
        fn act_brew_uninstall_execute(&self, _sender: Option<&AnyObject>) {
            self.handle_brew_uninstall_execute();
        }

        // --- App Uninstaller & Bound-Residual Cleaner Actions ---
        #[unsafe(method(hubUninstallRescan:))]
        fn act_uninstall_rescan(&self, _sender: Option<&AnyObject>) {
            self.launch_uninstall_scan();
        }

        #[unsafe(method(hubUninstallCancel:))]
        fn act_uninstall_cancel(&self, _sender: Option<&AnyObject>) {
            self.uninstall_cancel_scan();
        }

        #[unsafe(method(hubUninstallSortMenu:))]
        fn act_uninstall_sort_menu(&self, _sender: Option<&AnyObject>) {
            self.handle_uninstall_sort_menu();
        }

        #[unsafe(method(hubUninstallSortPick:))]
        fn act_uninstall_sort_pick(&self, sender: &NSMenuItem) {
            self.handle_uninstall_sort_pick(sender.tag());
        }

        #[unsafe(method(hubUninstallFilter:))]
        fn act_uninstall_filter(&self, sender: &NSButton) {
            self.handle_uninstall_filter(sender.tag());
        }

        #[unsafe(method(hubUninstallSearch:))]
        fn act_uninstall_search(&self, sender: &NSSearchField) {
            self.handle_uninstall_search(sender);
        }

        #[unsafe(method(hubUninstallSelectApp:))]
        fn act_uninstall_select_app(&self, sender: &NSButton) {
            self.handle_uninstall_select_app(sender.tag());
        }

        #[unsafe(method(hubUninstallToggleApp:))]
        fn act_uninstall_toggle_app(&self, sender: &NSButton) {
            self.handle_uninstall_toggle_app(sender);
        }

        #[unsafe(method(hubUninstallToggleRes:))]
        fn act_uninstall_toggle_res(&self, sender: &NSButton) {
            self.handle_uninstall_toggle_residual(sender);
        }

        #[unsafe(method(hubUninstallToggleAllRes:))]
        fn act_uninstall_toggle_all_res(&self, _sender: Option<&AnyObject>) {
            self.handle_uninstall_toggle_all_residuals();
        }

        #[unsafe(method(hubUninstallRevealApp:))]
        fn act_uninstall_reveal_app(&self, _sender: Option<&AnyObject>) {
            self.handle_uninstall_reveal_app();
        }

        #[unsafe(method(hubUninstallRevealRes:))]
        fn act_uninstall_reveal_res(&self, sender: &NSButton) {
            self.handle_uninstall_reveal_residual(sender.tag());
        }

        #[unsafe(method(hubUninstallModeMenu:))]
        fn act_uninstall_mode_menu(&self, _sender: Option<&AnyObject>) {
            self.handle_uninstall_mode_menu();
        }

        #[unsafe(method(hubUninstallPickMode:))]
        fn act_uninstall_pick_mode(&self, sender: &NSMenuItem) {
            self.handle_uninstall_pick_mode(sender.tag());
        }

        #[unsafe(method(hubUninstallExecute:))]
        fn act_uninstall_execute(&self, _sender: Option<&AnyObject>) {
            self.handle_uninstall_execute();
        }
    }
);

mod layout;
mod sidebar;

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
        window.setOpaque(false);
        window.setBackgroundColor(Some(&NSColor::clearColor()));
        window.center();

        let win_rect = CGRect::new(CGPoint::ZERO, CGSize::new(DEFAULT_WIN_W, DEFAULT_WIN_H));
        let root = MistFlippedView::new(win_rect, mtm);
        root.setWantsLayer(true);
        if let Some(layer) = root.layer() {
            layer.setCornerRadius(WINDOW_CORNER_R);
            layer.setMasksToBounds(true);
        }

        // Direction B · 2-Plane Architecture (Scoped 76pt Liquid Glass):
        // Only the left 76pt rail runs live NSGlassEffectView optics (avoiding full-window
        // glass compositing overhead under the opaque right workspace during live resize).
        let rail_glass = create_window_glass_backdrop(
            CGRect::new(CGPoint::ZERO, CGSize::new(SIDEBAR_W, DEFAULT_WIN_H)),
            0.0,
            mtm,
        );
        root.addSubview(&rail_glass);

        let rail_tint = MistCardView::new(
            CGRect::new(CGPoint::ZERO, CGSize::new(SIDEBAR_W, DEFAULT_WIN_H)),
            SurfaceStyle::SlimGlassRailTint,
            false,
            mtm,
        );
        root.addSubview(&rail_tint);

        let rail_divider = MistCardView::new(
            CGRect::new(
                CGPoint::new(SIDEBAR_W, 0.0),
                CGSize::new(0.5, DEFAULT_WIN_H),
            ),
            SurfaceStyle::Hairline,
            false,
            mtm,
        );
        root.addSubview(&rail_divider);

        let init_content_w = DEFAULT_WIN_W - SIDEBAR_W;
        let content_canvas = MistCardView::new(
            CGRect::new(
                CGPoint::new(SIDEBAR_W + 0.5, 0.0),
                CGSize::new(init_content_w - 0.5, DEFAULT_WIN_H),
            ),
            SurfaceStyle::ContentCanvas,
            false,
            mtm,
        );
        root.addSubview(&content_canvas);

        let content_host = MistFlippedView::new(
            CGRect::new(CGPoint::ZERO, CGSize::new(init_content_w, DEFAULT_WIN_H)),
            mtm,
        );
        content_canvas.addSubview(&content_host);

        // Top-right command search bar living outside content_host so typing/IME never loses focus
        let search_field = NSSearchField::initWithFrame(
            NSSearchField::alloc(mtm),
            CGRect::new(
                CGPoint::new(init_content_w - 24.0 - SEARCH_FIELD_W, 21.0),
                CGSize::new(SEARCH_FIELD_W, 28.0),
            ),
        );
        search_field.setSendsSearchStringImmediately(true);
        search_field.setSendsWholeSearchString(false);
        search_field.setFocusRingType(NSFocusRingType::Exterior);
        content_canvas.addSubview(&search_field);

        // Slim 76pt Liquid Glass vertical icon navigation + bottom utility anchors
        let sidebar_nav_host = MistFlippedView::new(
            CGRect::new(
                CGPoint::new(0.0, SIDEBAR_NAV_TOP),
                CGSize::new(SIDEBAR_W, (DEFAULT_WIN_H - SIDEBAR_NAV_TOP).max(100.0)),
            ),
            mtm,
        );
        root.addSubview(&sidebar_nav_host);

        let toast_host = MistFlippedView::new(
            CGRect::new(
                CGPoint::new(SIDEBAR_W, DEFAULT_WIN_H - 56.0),
                CGSize::new(init_content_w, 48.0),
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
            rail_glass,
            rail_tint,
            rail_divider,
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
            synced_registry: Cell::new(false),
            verified_manifests: Cell::new(0),
            catalog: RefCell::new(load_cached_registry().unwrap_or_default()),
            local_apps: RefCell::new(HashMap::new()),
            remote_apps: RefCell::new(HashMap::new()),
            busy_quick_actions: RefCell::new(HashSet::new()),
            active_tasks: RefCell::new(HashMap::new()),
            install_queue: RefCell::new(InstallQueue::default()),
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
            is_submitting_app: Cell::new(false),
            last_submission_result: RefCell::new(None),
            health_reports: RefCell::new(Vec::new()),
            is_scanning_health: Cell::new(false),
            selected_detail_app_id: RefCell::new(None),
            lightbox_screenshot: RefCell::new(None),
            detail_carousel_scroll: RefCell::new(None),
            detail_carousel_step: Cell::new(400.0),
            screenshots: RefCell::default(),
            catalog_view: RefCell::default(),
            store_layout: RefCell::new(None),
            active_scroll_view: RefCell::new(None),
            active_scroll_content_h: Cell::new(0.0),
            active_scroll_key: RefCell::new(String::new()),
            pending_scroll_y: Cell::new(None),
            resize_gen: Cell::new(0),
            last_built_pane_w: Cell::new(DEFAULT_WIN_W - SIDEBAR_W),
            last_resize_rebuild: Cell::new(
                std::time::Instant::now()
                    .checked_sub(Duration::from_secs(1))
                    .unwrap_or_else(std::time::Instant::now),
            ),
            pending_width_rebuild: Cell::new(false),
            inline_feedback: RefCell::new(HashMap::new()),
            feedback_slots: RefCell::new(HashMap::new()),
            feedback_subtitles: RefCell::new(HashMap::new()),
            feedback_gen: Cell::new(0),
            toast: RefCell::new(None),
            toast_gen: Cell::new(0),
            brew: RefCell::new(brew_pane::BrewPaneState::default()),
            uninstall: RefCell::new(uninstall_pane::UninstallPaneState::default()),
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

    pub fn show(&self) {
        self.ivars().window.makeKeyAndOrderFront(None);
        // Prevent the sidebar search field from stealing a glaring blue focus ring on startup
        let _ = self.ivars().window.makeFirstResponder(None);
    }

    pub fn focus_search(&self) {
        let on_store_tab = matches!(
            self.ivars().active_tab.get(),
            NavTab::Featured
                | NavTab::System
                | NavTab::Media
                | NavTab::Developer
                | NavTab::Installed
        );
        if !on_store_tab || self.ivars().selected_detail_app_id.borrow().is_some() {
            *self.ivars().selected_detail_app_id.borrow_mut() = None;
            if !on_store_tab {
                self.ivars().active_tab.set(NavTab::Featured);
            }
            self.rebuild_ui();
        }
        let _ = self
            .ivars()
            .window
            .makeFirstResponder(Some(&self.ivars().search_field));
    }

    pub fn switch_tab(&self, tab: NavTab) {
        let prev = self.ivars().active_tab.get();
        if prev == NavTab::Submit {
            let _ = self.capture_submit_draft();
        } else if prev == NavTab::Homebrew {
            self.brew_save_list_scroll();
        } else if prev == NavTab::Uninstall {
            self.uninstall_save_scroll();
        }
        *self.ivars().lightbox_screenshot.borrow_mut() = None;
        *self.ivars().selected_detail_app_id.borrow_mut() = None;
        self.ivars().active_tab.set(tab);
        self.rebuild_ui();
        if tab == NavTab::Settings && self.ivars().health_reports.borrow().is_empty() {
            self.run_health_scan_async(false);
        } else if tab == NavTab::Homebrew {
            self.maybe_lazy_load_brew();
        } else if tab == NavTab::Uninstall {
            self.maybe_lazy_scan_uninstall();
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
        if tab == NavTab::Homebrew {
            return format!("brew:{:?}", self.ivars().brew.borrow().tab);
        }
        format!("tab:{tab:?}")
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

fn make_queued_capsule(
    frame: CGRect,
    is_fresh_install: bool,
    font_size: f64,
    tag: isize,
    target: &AnyObject,
    lang: Lang,
    mtm: MainThreadMarker,
) -> Retained<MistCapsuleButton> {
    let tone = if is_fresh_install {
        CapsuleTone::ProgressAccent
    } else {
        CapsuleTone::ProgressAmber
    };
    let btn = MistCapsuleButton::new_progress(
        lang.pick("排队中", "Queued"),
        Some(lang.pick("取消", "Cancel")),
        0.0,
        frame,
        tone,
        font_size,
        tag,
        target,
        objc2::sel!(hubCancelTask:),
        mtm,
    );
    btn.setToolTip(Some(&NSString::from_str(lang.pick(
        "已加入安装/更新队列，等待前序任务完成（点击取消）",
        "Queued for install/update (Click to cancel)",
    ))));
    btn
}

fn progress_capsule_state(stage: &InstallStage, lang: Lang) -> (f64, String, bool, String) {
    let tip = stage_label(stage, lang);
    match stage {
        InstallStage::FetchingManifest => (
            0.0,
            lang.pick("准备…", "Prep…").to_string(),
            true,
            match lang {
                Lang::Zh => format!("{tip}（点击取消）"),
                Lang::En => format!("{tip} (Click to cancel)"),
            },
        ),
        InstallStage::Downloading {
            received, total, ..
        } => {
            let (frac, text) = if *total > 0 {
                let f = (*received as f64 / *total as f64).clamp(0.0, 1.0);
                (f, format!("{}%", (f * 100.0).round() as u32))
            } else {
                (0.25, lang.pick("下载…", "DL…").to_string())
            };
            (
                frac,
                text,
                true,
                match lang {
                    Lang::Zh => format!("{tip}（点击取消）"),
                    Lang::En => format!("{tip} (Click to cancel)"),
                },
            )
        }
        InstallStage::Verifying => (1.0, lang.pick("校验…", "Verify…").to_string(), false, tip),
        InstallStage::Extracting => (1.0, lang.pick("解压…", "Unpack…").to_string(), false, tip),
        InstallStage::Installing | InstallStage::PostSetup => {
            (1.0, lang.pick("安装…", "Install…").to_string(), false, tip)
        }
        InstallStage::Completed { .. } => (1.0, "100%".to_string(), false, tip),
        InstallStage::Cancelled | InstallStage::Failed(_) => (0.0, String::new(), false, tip),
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

#[cfg(test)]
mod progress_tests {
    use super::*;

    #[test]
    fn progress_capsule_state_is_monotonic_and_respects_cancel_stages() {
        let (f_prep, lbl_prep, can_prep, _) =
            progress_capsule_state(&InstallStage::FetchingManifest, Lang::Zh);
        assert_eq!(f_prep, 0.0);
        assert_eq!(lbl_prep, "准备…");
        assert!(can_prep);

        let (f_dl0, lbl_dl0, can_dl0, tip_dl0) = progress_capsule_state(
            &InstallStage::Downloading {
                received: 0,
                total: 1000,
                speed: 0.0,
            },
            Lang::Zh,
        );
        assert_eq!(f_dl0, 0.0);
        assert_eq!(lbl_dl0, "0%");
        assert!(can_dl0);
        assert!(tip_dl0.contains("点击取消"));

        let (f_dl42, lbl_dl42, can_dl42, _) = progress_capsule_state(
            &InstallStage::Downloading {
                received: 420,
                total: 1000,
                speed: 512.0 * 1024.0,
            },
            Lang::En,
        );
        assert!((f_dl42 - 0.42).abs() < 1e-6);
        assert_eq!(lbl_dl42, "42%");
        assert!(can_dl42);

        let (f_ver, lbl_ver, can_ver, _) =
            progress_capsule_state(&InstallStage::Verifying, Lang::Zh);
        let (f_ext, lbl_ext, can_ext, _) =
            progress_capsule_state(&InstallStage::Extracting, Lang::Zh);
        let (f_ins, lbl_ins, can_ins, _) =
            progress_capsule_state(&InstallStage::Installing, Lang::Zh);
        assert_eq!((f_ver, lbl_ver.as_str(), can_ver), (1.0, "校验…", false));
        assert_eq!((f_ext, lbl_ext.as_str(), can_ext), (1.0, "解压…", false));
        assert_eq!((f_ins, lbl_ins.as_str(), can_ins), (1.0, "安装…", false));
    }
}
