//! Native MistHub Homebrew Manager pane powered by `misthub::core::brew`.
//! Lazy-loaded on first visit, zero vertical layout jitter, zero `sudo`,
//! with full Installed / Outdated / Discover / Services master-detail management.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use dispatch2::{DispatchQueue, DispatchTime};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAlertStyle, NSButton, NSColor, NSControlSize, NSControlStateValueOff, NSControlStateValueOn,
    NSImageScaling, NSImageView, NSLineBreakMode, NSMenu, NSMenuItem, NSScrollView,
    NSScrollerStyle, NSSearchField, NSTextAlignment, NSTextField,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::NSString;

use misthub::core::brew::{
    self, BrewCatalogItem, BrewInstallState, BrewKind, BrewOp, BrewPackage, BrewPkgPhase,
    BrewProgress, BrewService, BrewServiceAction, BrewServiceStatus, BrewSnapshot,
};
use misthub::core::updater::MISTHUB_BUNDLE_ID;
use mistkit::app_inventory::{self, InstalledAppEntry, RemoveMode};

use super::mgmt_ui::{
    ResidualSectionSelectors, SplitLayoutRefs, VirtualList, make_small_spinner, measure_btn_w,
    render_residual_section, split_card_widths, user_home,
};
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BrewBadgeTone {
    Neutral,
    Accent,
    OutdatedAmber,
    UpdatingAmber,
    QueuedAmber,
    DoneGreen,
    InstallingBlue,
    RemovingRed,
}

pub(super) enum BrewVirtualRow {
    SectionHeader {
        title: String,
        accent: bool,
    },
    Row {
        tag: isize,
        title: String,
        sub: String,
        badge: String,
        badge_tone: BrewBadgeTone,
        kind: BrewKind,
        icon_path: Option<PathBuf>,
        selected: bool,
    },
}

const QUICK_QUERIES: [&str; 6] = [
    "claude", "raycast", "ffmpeg", "ripgrep", "ghostty", "ollama",
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum BrewSubTab {
    #[default]
    Installed,
    Discover,
    Services,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum BrewPkgFilter {
    #[default]
    All,
    Outdated,
    Formula,
    Cask,
    Leaves,
    Orphan,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum BrewDiscoverFilter {
    #[default]
    All,
    Formula,
    Cask,
    NotInstalled,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum BrewServiceFilter {
    #[default]
    All,
    Running,
    Stopped,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum BrewSort {
    #[default]
    Size,
    Name,
}

#[derive(Clone, Debug)]
pub(super) enum BrewActionItem {
    Upgrade {
        name: String,
        kind: BrewKind,
    },
    Install {
        name: String,
        kind: BrewKind,
        local_app_path: Option<PathBuf>,
    },
    Pin {
        name: String,
    },
    Unpin {
        name: String,
    },
    Service {
        name: String,
        action: BrewServiceAction,
    },
}

#[derive(Clone)]
pub(super) enum CaskResidualCache {
    Loading,
    Ready(Option<InstalledAppEntry>),
}

#[derive(Clone, Debug)]
pub(super) struct BrewUninstallTarget {
    pub name: String,
    pub display_name: String,
    pub kind: BrewKind,
    pub used_by: Vec<String>,
    pub bytes: u64,
    pub app_path: Option<PathBuf>,
}

#[derive(Default)]
pub(super) struct BrewPaneState {
    pub snapshot: Option<BrewSnapshot>,
    pub not_installed: bool,
    pub load_cancelled: bool,
    pub busy: bool,
    pub active_op: Option<BrewOp>,
    pub progress: Option<Arc<BrewProgress>>,
    pub last_progress_rev: u64,
    pub live_status_lbl: Option<Retained<NSTextField>>,
    pub live_header_progress_btn: Option<Retained<MistCapsuleButton>>,
    pub poll_gen: u64,
    pub tab: BrewSubTab,
    pub pkg_filter: BrewPkgFilter,
    pub discover_filter: BrewDiscoverFilter,
    pub service_filter: BrewServiceFilter,
    pub sort: BrewSort,
    pub filter_query: String,
    pub discover_query: String,
    pub discover_results: Vec<BrewCatalogItem>,
    pub discover_searched: bool,
    pub selected_key: Option<String>,
    pub list_keys: Vec<String>,
    pub detail_actions: Vec<BrewActionItem>,
    pub detail_more_pin_action: Option<(String, BrewActionItem)>,
    pub detail_more_show_homepage: bool,
    pub detail_homepage: String,
    pub detail_reveal_path: Option<PathBuf>,
    pub detail_copy_cmd: String,
    pub uninstall_target: Option<BrewUninstallTarget>,
    pub cask_residuals: HashMap<PathBuf, CaskResidualCache>,
    pub selected_residuals: HashMap<PathBuf, HashSet<PathBuf>>,
    pub residual_paths_in_view: Vec<PathBuf>,
    pub remove_mode: RemoveMode,
    pub mode_menu_anchor: Option<Retained<MistSplitActionButton>>,
    pub cleanup_btn: Option<Retained<NSButton>>,
    pub filter_btn: Option<Retained<MistCapsuleButton>>,
    pub detail_more_btn: Option<Retained<NSButton>>,
    pub discover_search_field: Option<Retained<NSSearchField>>,
    pub body_host: Option<Retained<MistFlippedView>>,
    pub list_scroll_y: f64,
    pub list_scroll_view: Option<Retained<NSScrollView>>,
    pub virtual_list: Option<VirtualList<BrewVirtualRow>>,
    pub split_layout: Option<SplitLayoutRefs>,
}

fn pkg_key(kind: BrewKind, name: &str) -> String {
    match kind {
        BrewKind::Formula => format!("f:{name}"),
        BrewKind::Cask => format!("c:{name}"),
    }
}

fn svc_key(name: &str) -> String {
    format!("s:{name}")
}

fn pkg_matches(pkg: &BrewPackage, q_low: &str) -> bool {
    q_low.is_empty()
        || pkg.name.to_ascii_lowercase().contains(q_low)
        || pkg.display_name.to_ascii_lowercase().contains(q_low)
        || pkg.desc.to_ascii_lowercase().contains(q_low)
        || pkg.tap.to_ascii_lowercase().contains(q_low)
}

fn svc_matches(svc: &BrewService, q_low: &str) -> bool {
    q_low.is_empty()
        || svc.name.to_ascii_lowercase().contains(q_low)
        || svc.service_name.to_ascii_lowercase().contains(q_low)
}

enum BrewDetailTarget<'a> {
    Package(&'a BrewPackage),
    Catalog {
        item: &'a BrewCatalogItem,
        installed_pkg: Option<&'a BrewPackage>,
    },
    Service(&'a BrewService),
}

impl HubWindowController {
    pub(super) fn brew_outdated_badge(&self) -> usize {
        self.ivars()
            .brew
            .borrow()
            .snapshot
            .as_ref()
            .map_or(0, BrewSnapshot::outdated_count)
    }

    pub(super) fn maybe_lazy_load_brew(&self) {
        let should_load = {
            let st = self.ivars().brew.borrow();
            st.snapshot.is_none() && !st.busy && !st.load_cancelled
        };
        if !should_load {
            return;
        }
        let home = user_home();
        if brew::detect(&home).is_none() {
            self.ivars().brew.borrow_mut().not_installed = true;
            if self.ivars().active_tab.get() == NavTab::Homebrew {
                self.rebuild_ui();
            }
            return;
        }
        self.launch_brew_load();
    }

    fn start_brew_progress_ticker(&self) {
        let next_gen = {
            let mut st = self.ivars().brew.borrow_mut();
            st.poll_gen = st.poll_gen.wrapping_add(1);
            st.poll_gen
        };
        self.schedule_brew_progress_tick(next_gen);
    }

    fn schedule_brew_progress_tick(&self, tick_gen: u64) {
        let Ok(when) = DispatchTime::try_from(Duration::from_millis(120)) else {
            return;
        };
        let _ = DispatchQueue::main().after(when, move || {
            ACTIVE_CONTROLLER.with(|cell| {
                let Some(ref ctrl) = *cell.borrow() else {
                    return;
                };
                let lang = ctrl.ivars().lang.get();
                let (still_busy, need_body_refresh) = {
                    let mut st = ctrl.ivars().brew.borrow_mut();
                    if st.poll_gen != tick_gen || !st.busy {
                        (false, false)
                    } else {
                        let mut refresh_body = false;
                        let detail = st.progress.as_ref().map(|p| p.detail(lang));
                        if let (Some(lbl), Some(d)) = (&st.live_status_lbl, &detail)
                            && !d.is_empty()
                        {
                            lbl.setStringValue(&NSString::from_str(d));
                        }
                        if let Some(ref prog) = st.progress {
                            let cur_rev = prog.rev();
                            let is_upgrade_all = matches!(st.active_op, Some(BrewOp::UpgradeAll));
                            if is_upgrade_all && let Some(ref btn) = st.live_header_progress_btn {
                                let (frac, title, tip) =
                                    brew_upgrade_all_header_progress(Some(prog), lang);
                                btn.set_progress(
                                    frac,
                                    &title,
                                    Some(lang.pick("取消", "Cancel")),
                                    true,
                                );
                                btn.setToolTip(Some(&NSString::from_str(&tip)));
                            }
                            if cur_rev != st.last_progress_rev {
                                st.last_progress_rev = cur_rev;
                                refresh_body = true;
                            }
                        }
                        (true, refresh_body)
                    }
                };
                if need_body_refresh
                    && ctrl.ivars().active_tab.get() == NavTab::Homebrew
                    && let Some(mtm) = MainThreadMarker::new()
                {
                    ctrl.brew_save_list_scroll();
                    let _ = ctrl.rebuild_brew_body_only(mtm);
                }
                if still_busy {
                    ctrl.schedule_brew_progress_tick(tick_gen);
                }
            });
        });
    }

    pub(super) fn launch_brew_load(&self) {
        {
            let mut st = self.ivars().brew.borrow_mut();
            if st.busy {
                return;
            }
            st.busy = true;
            st.load_cancelled = false;
            st.not_installed = false;
            let prog = Arc::new(BrewProgress::new());
            prog.set_detail("正在读取 Homebrew…", "Loading Homebrew…");
            st.progress = Some(Arc::clone(&prog));
            ACTIVE_TASK_COUNT.fetch_add(1, Ordering::SeqCst);
            let home = user_home();
            std::thread::spawn(move || {
                let res = objc2::rc::autoreleasepool(|_| brew::load_snapshot(&home, &prog));
                DispatchQueue::main().exec_async(move || {
                    ACTIVE_TASK_COUNT.fetch_sub(1, Ordering::SeqCst);
                    ACTIVE_CONTROLLER.with(|cell| {
                        let Some(ref ctrl) = *cell.borrow() else {
                            return;
                        };
                        let lang = ctrl.ivars().lang.get();
                        {
                            let mut st = ctrl.ivars().brew.borrow_mut();
                            st.busy = false;
                            st.progress = None;
                            st.poll_gen = st.poll_gen.wrapping_add(1);
                            match res {
                                Ok(snap) => {
                                    st.not_installed = false;
                                    brew::sync_catalog_install_states(
                                        &mut st.discover_results,
                                        &snap.packages,
                                    );
                                    st.snapshot = Some(snap);
                                }
                                Err(err) if err == "Homebrew not installed" => {
                                    st.not_installed = true;
                                    st.snapshot = None;
                                }
                                Err(err) if err == "cancelled" => {
                                    if st.snapshot.is_none() {
                                        st.load_cancelled = true;
                                    }
                                    drop(st);
                                    ctrl.show_toast(
                                        lang.pick(
                                            "已取消读取 Homebrew",
                                            "Cancelled Homebrew refresh",
                                        ),
                                        ToastTone::Info,
                                    );
                                    ctrl.rebuild_ui();
                                    ctrl.terminate_if_window_closed_and_idle();
                                    return;
                                }
                                Err(err) => {
                                    drop(st);
                                    ctrl.show_toast(
                                        &format!(
                                            "{}：{err}",
                                            lang.pick("读取 Homebrew 失败", "Homebrew load failed")
                                        ),
                                        ToastTone::Warning,
                                    );
                                    ctrl.rebuild_ui();
                                    ctrl.terminate_if_window_closed_and_idle();
                                    return;
                                }
                            }
                        }
                        ctrl.rebuild_ui();
                        ctrl.terminate_if_window_closed_and_idle();
                    });
                });
            });
        }
        self.rebuild_ui();
        self.start_brew_progress_ticker();
    }

    pub(super) fn launch_brew_discover(&self, query: &str) {
        let trimmed = query.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        let home = user_home();
        {
            let mut st = self.ivars().brew.borrow_mut();
            if st.busy {
                return;
            }
            let (env, installed) = match st.snapshot.as_ref() {
                Some(snap) => (snap.env.clone(), snap.packages.clone()),
                None => match brew::detect(&home) {
                    Some(env) => (env, Vec::new()),
                    None => {
                        st.not_installed = true;
                        drop(st);
                        self.rebuild_ui();
                        return;
                    }
                },
            };
            st.busy = true;
            st.tab = BrewSubTab::Discover;
            st.discover_query = trimmed.clone();
            let prog = Arc::new(BrewProgress::new());
            prog.set_detail("检索 Homebrew 目录…", "Searching Homebrew catalog…");
            st.progress = Some(Arc::clone(&prog));
            ACTIVE_TASK_COUNT.fetch_add(1, Ordering::SeqCst);
            std::thread::spawn(move || {
                let res = objc2::rc::autoreleasepool(|_| {
                    brew::search_catalog(&home, &env, &installed, &trimmed, &prog)
                });
                DispatchQueue::main().exec_async(move || {
                    ACTIVE_TASK_COUNT.fetch_sub(1, Ordering::SeqCst);
                    ACTIVE_CONTROLLER.with(|cell| {
                        let Some(ref ctrl) = *cell.borrow() else {
                            return;
                        };
                        let lang = ctrl.ivars().lang.get();
                        {
                            let mut st = ctrl.ivars().brew.borrow_mut();
                            st.busy = false;
                            st.progress = None;
                            st.poll_gen = st.poll_gen.wrapping_add(1);
                            match res {
                                Ok(items) => {
                                    st.discover_results = items;
                                    st.discover_searched = true;
                                    st.selected_key = None;
                                    st.list_scroll_y = 0.0;
                                }
                                Err(err) if err == "cancelled" => {
                                    drop(st);
                                    ctrl.show_toast(
                                        lang.pick("已取消搜索", "Search cancelled"),
                                        ToastTone::Info,
                                    );
                                    ctrl.rebuild_ui();
                                    ctrl.terminate_if_window_closed_and_idle();
                                    return;
                                }
                                Err(err) => {
                                    drop(st);
                                    ctrl.show_toast(
                                        &format!(
                                            "{}：{err}",
                                            lang.pick("搜索失败", "Search failed")
                                        ),
                                        ToastTone::Warning,
                                    );
                                    ctrl.rebuild_ui();
                                    ctrl.terminate_if_window_closed_and_idle();
                                    return;
                                }
                            }
                        }
                        ctrl.rebuild_ui();
                        ctrl.terminate_if_window_closed_and_idle();
                    });
                });
            });
        }
        self.rebuild_ui();
        self.start_brew_progress_ticker();
    }

    pub(super) fn launch_brew_op(&self, op: BrewOp) {
        let home = user_home();
        {
            let mut st = self.ivars().brew.borrow_mut();
            if st.busy {
                return;
            }
            let Some(env) = st
                .snapshot
                .as_ref()
                .map(|s| s.env.clone())
                .or_else(|| brew::detect(&home))
            else {
                st.not_installed = true;
                drop(st);
                self.rebuild_ui();
                return;
            };
            st.busy = true;
            st.active_op = Some(op.clone());
            let prog = Arc::new(BrewProgress::new());
            match &op {
                BrewOp::UpgradeAll => {
                    if let Some(ref snap) = st.snapshot {
                        prog.set_targets(
                            snap.packages
                                .iter()
                                .filter(|p| p.outdated)
                                .map(|p| p.name.as_str()),
                        );
                    }
                }
                BrewOp::Upgrade { name, .. }
                | BrewOp::Install { name, .. }
                | BrewOp::Uninstall { name, .. } => {
                    prog.set_targets([name.as_str()]);
                }
                _ => {}
            }
            prog.set_detail("正在执行 Homebrew 操作…", "Running Homebrew operation…");
            st.last_progress_rev = prog.rev();
            st.progress = Some(Arc::clone(&prog));
            ACTIVE_TASK_COUNT.fetch_add(1, Ordering::SeqCst);
            let op_for_done = op.clone();
            std::thread::spawn(move || {
                let outcome = objc2::rc::autoreleasepool(|_| brew::execute_op(&env, &op, &prog));
                DispatchQueue::main().exec_async(move || {
                    ACTIVE_TASK_COUNT.fetch_sub(1, Ordering::SeqCst);
                    ACTIVE_CONTROLLER.with(|cell| {
                        let Some(ref ctrl) = *cell.borrow() else {
                            return;
                        };
                        let lang = ctrl.ivars().lang.get();
                        {
                            let mut st = ctrl.ivars().brew.borrow_mut();
                            st.busy = false;
                            st.active_op = None;
                            st.progress = None;
                            st.last_progress_rev = 0;
                            st.live_header_progress_btn = None;
                            st.poll_gen = st.poll_gen.wrapping_add(1);
                            st.cask_residuals.clear();
                            st.selected_residuals.clear();
                            st.remove_mode = RemoveMode::Trash;
                            if outcome.ok
                                && let Some(ref mut snap) = st.snapshot
                            {
                                match &op_for_done {
                                    BrewOp::UpgradeAll => {
                                        for pkg in &mut snap.packages {
                                            pkg.outdated = false;
                                        }
                                    }
                                    BrewOp::Upgrade { name, kind } => {
                                        for pkg in &mut snap.packages {
                                            if pkg.kind == *kind
                                                && pkg.name.eq_ignore_ascii_case(name)
                                            {
                                                pkg.outdated = false;
                                            }
                                        }
                                    }
                                    _ => {}
                                }
                                let pkgs_clone = snap.packages.clone();
                                brew::sync_catalog_install_states(
                                    &mut st.discover_results,
                                    &pkgs_clone,
                                );
                            }
                        }
                        if outcome.ok {
                            ctrl.show_toast(
                                lang.pick(&outcome.summary_zh, &outcome.summary_en),
                                ToastTone::Success,
                            );
                            ctrl.ivars().uninstall.borrow_mut().report = None;
                            ctrl.rescan_local_state();
                            ctrl.launch_brew_load();
                        } else if outcome.cancelled {
                            ctrl.show_toast(
                                lang.pick("已取消 Homebrew 操作", "Cancelled Homebrew operation"),
                                ToastTone::Info,
                            );
                            ctrl.rebuild_ui();
                        } else if outcome.needs_sudo {
                            ctrl.rebuild_ui();
                            if let Some(mtm) = MainThreadMarker::new() {
                                let copy_ok = confirm_alert(
                                    lang.pick(
                                        "此操作需要管理员密码，请在终端执行",
                                        "Administrator password required in Terminal",
                                    ),
                                    &format!(
                                        "{}\n\n{}\n{}",
                                        lang.pick(
                                            "MistHub 不收集或请求 sudo 密码。请复制以下命令到「终端」中手动执行：",
                                            "MistHub never prompts for sudo passwords. Copy and run this command in Terminal:",
                                        ),
                                        outcome.terminal_cmd,
                                        if outcome.detail.is_empty() {
                                            String::new()
                                        } else {
                                            format!("\n{}", outcome.detail)
                                        }
                                    ),
                                    lang.pick("复制命令", "Copy Command"),
                                    lang.pick("关闭", "Close"),
                                    NSAlertStyle::Warning,
                                    mtm,
                                );
                                if copy_ok {
                                    let _ = copy_text_to_pasteboard(&outcome.terminal_cmd);
                                    ctrl.show_toast(
                                        lang.pick("已复制终端命令", "Copied command to clipboard"),
                                        ToastTone::Success,
                                    );
                                }
                            }
                        } else {
                            ctrl.rebuild_ui();
                            if let Some(mtm) = MainThreadMarker::new() {
                                let body = if outcome.detail.is_empty() {
                                    outcome.terminal_cmd.clone()
                                } else {
                                    format!("{}\n\n{}", outcome.terminal_cmd, outcome.detail)
                                };
                                show_alert(
                                    lang.pick(&outcome.summary_zh, &outcome.summary_en),
                                    &body,
                                    NSAlertStyle::Warning,
                                    lang.pick("好", "OK"),
                                    mtm,
                                );
                            }
                        }
                        ctrl.terminate_if_window_closed_and_idle();
                    });
                });
            });
        }
        self.rebuild_ui();
        self.start_brew_progress_ticker();
    }

    pub(super) fn brew_cancel_current(&self) {
        if let Some(ref prog) = self.ivars().brew.borrow().progress {
            prog.cancel();
        }
    }

    pub(super) fn brew_save_list_scroll(&self) {
        let mut st = self.ivars().brew.borrow_mut();
        if let Some(ref sv) = st.list_scroll_view {
            st.list_scroll_y = sv.contentView().bounds().origin.y.max(0.0);
        }
    }

    pub(super) fn handle_brew_tab(&self, idx: isize) {
        let next = match idx {
            1 => BrewSubTab::Discover,
            2 => BrewSubTab::Services,
            _ => BrewSubTab::Installed,
        };
        {
            let mut st = self.ivars().brew.borrow_mut();
            if st.tab == next {
                return;
            }
            st.tab = next;
            st.selected_key = None;
            st.list_scroll_y = 0.0;
        }
        self.rebuild_ui();
    }

    pub(super) fn handle_brew_filter(&self, idx: isize) {
        {
            let mut st = self.ivars().brew.borrow_mut();
            match st.tab {
                BrewSubTab::Installed => {
                    st.pkg_filter = match idx {
                        1 => BrewPkgFilter::Outdated,
                        2 => BrewPkgFilter::Formula,
                        3 => BrewPkgFilter::Cask,
                        4 => BrewPkgFilter::Leaves,
                        5 => BrewPkgFilter::Orphan,
                        _ => BrewPkgFilter::All,
                    };
                }
                BrewSubTab::Discover => {
                    st.discover_filter = match idx {
                        1 => BrewDiscoverFilter::Formula,
                        2 => BrewDiscoverFilter::Cask,
                        3 => BrewDiscoverFilter::NotInstalled,
                        _ => BrewDiscoverFilter::All,
                    };
                }
                BrewSubTab::Services => {
                    st.service_filter = match idx {
                        1 => BrewServiceFilter::Running,
                        2 => BrewServiceFilter::Stopped,
                        _ => BrewServiceFilter::All,
                    };
                }
            }
            st.list_scroll_y = 0.0;
        }
        self.rebuild_ui();
    }

    pub(super) fn handle_brew_sort_pick(&self, idx: isize) {
        {
            let mut st = self.ivars().brew.borrow_mut();
            st.sort = if idx == 1 {
                BrewSort::Name
            } else {
                BrewSort::Size
            };
            st.list_scroll_y = 0.0;
        }
        self.rebuild_ui();
    }

    pub(super) fn handle_brew_filter_menu(&self) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let Some(anchor) = self.ivars().brew.borrow().filter_btn.clone() else {
            return;
        };
        let lang = self.ivars().lang.get();
        let (tab, pkg_filter, disc_filter, svc_filter, sort_mode, out_cnt, orphan_cnt) = {
            let st = self.ivars().brew.borrow();
            let (oc, orc) = st
                .snapshot
                .as_ref()
                .map_or((0, 0), |s| (s.outdated_count(), s.autoremove_names.len()));
            (
                st.tab,
                st.pkg_filter,
                st.discover_filter,
                st.service_filter,
                st.sort,
                oc,
                orc,
            )
        };

        let menu = NSMenu::new(mtm);
        let target: &AnyObject = self;
        let add_opt = |title: &str, tag: isize, checked: bool, sel: objc2::runtime::Sel| unsafe {
            let item = NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(title),
                Some(sel),
                &NSString::from_str(""),
            );
            item.setTag(tag);
            item.setTarget(Some(target));
            item.setState(if checked {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
            menu.addItem(&item);
        };

        match tab {
            BrewSubTab::Installed => {
                let outdated_lbl = if out_cnt > 0 {
                    match lang {
                        Lang::Zh => format!("仅可更新 ({out_cnt})"),
                        Lang::En => format!("Outdated Only ({out_cnt})"),
                    }
                } else {
                    lang.pick("仅可更新", "Outdated Only").to_string()
                };
                let orphan_lbl = if orphan_cnt > 0 {
                    match lang {
                        Lang::Zh => format!("孤立依赖 ({orphan_cnt})"),
                        Lang::En => format!("Orphans ({orphan_cnt})"),
                    }
                } else {
                    lang.pick("孤立依赖", "Orphans").to_string()
                };
                add_opt(
                    lang.pick("全部已安装", "All Installed"),
                    0,
                    pkg_filter == BrewPkgFilter::All,
                    objc2::sel!(hubBrewFilterPick:),
                );
                add_opt(
                    &outdated_lbl,
                    1,
                    pkg_filter == BrewPkgFilter::Outdated,
                    objc2::sel!(hubBrewFilterPick:),
                );
                add_opt(
                    "Formula",
                    2,
                    pkg_filter == BrewPkgFilter::Formula,
                    objc2::sel!(hubBrewFilterPick:),
                );
                add_opt(
                    "Cask",
                    3,
                    pkg_filter == BrewPkgFilter::Cask,
                    objc2::sel!(hubBrewFilterPick:),
                );
                add_opt(
                    lang.pick("手动安装 (Leaves)", "Installed on Request"),
                    4,
                    pkg_filter == BrewPkgFilter::Leaves,
                    objc2::sel!(hubBrewFilterPick:),
                );
                add_opt(
                    &orphan_lbl,
                    5,
                    pkg_filter == BrewPkgFilter::Orphan,
                    objc2::sel!(hubBrewFilterPick:),
                );
                menu.addItem(&NSMenuItem::separatorItem(mtm));
                add_opt(
                    lang.pick("按占用空间排序", "Sort by Disk Size"),
                    0,
                    sort_mode == BrewSort::Size,
                    objc2::sel!(hubBrewSortPick:),
                );
                add_opt(
                    lang.pick("按名称 A-Z 排序", "Sort by Name"),
                    1,
                    sort_mode == BrewSort::Name,
                    objc2::sel!(hubBrewSortPick:),
                );
            }
            BrewSubTab::Discover => {
                add_opt(
                    lang.pick("全部结果", "All Results"),
                    0,
                    disc_filter == BrewDiscoverFilter::All,
                    objc2::sel!(hubBrewFilterPick:),
                );
                add_opt(
                    "Formula",
                    1,
                    disc_filter == BrewDiscoverFilter::Formula,
                    objc2::sel!(hubBrewFilterPick:),
                );
                add_opt(
                    "Cask",
                    2,
                    disc_filter == BrewDiscoverFilter::Cask,
                    objc2::sel!(hubBrewFilterPick:),
                );
                add_opt(
                    lang.pick("仅未安装", "Not Installed"),
                    3,
                    disc_filter == BrewDiscoverFilter::NotInstalled,
                    objc2::sel!(hubBrewFilterPick:),
                );
            }
            BrewSubTab::Services => {
                add_opt(
                    lang.pick("全部服务", "All Services"),
                    0,
                    svc_filter == BrewServiceFilter::All,
                    objc2::sel!(hubBrewFilterPick:),
                );
                add_opt(
                    lang.pick("仅运行中", "Running Only"),
                    1,
                    svc_filter == BrewServiceFilter::Running,
                    objc2::sel!(hubBrewFilterPick:),
                );
                add_opt(
                    lang.pick("仅已停止", "Stopped Only"),
                    2,
                    svc_filter == BrewServiceFilter::Stopped,
                    objc2::sel!(hubBrewFilterPick:),
                );
            }
        }
        popup_menu_inside_window(&menu, &anchor, &self.ivars().window);
    }

    pub(super) fn handle_brew_detail_more_menu(&self) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let (anchor_opt, pin_opt, show_home, has_cmd) = {
            let st = self.ivars().brew.borrow();
            (
                st.detail_more_btn.clone(),
                st.detail_more_pin_action.as_ref().map(|(l, _)| l.clone()),
                st.detail_more_show_homepage && !st.detail_homepage.is_empty(),
                !st.detail_copy_cmd.is_empty(),
            )
        };
        let Some(anchor) = anchor_opt else {
            return;
        };
        let lang = self.ivars().lang.get();
        let menu = NSMenu::new(mtm);
        let target: &AnyObject = self;

        let add_item = |title: &str, sym: &str, sel: objc2::runtime::Sel| unsafe {
            let item = NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(title),
                Some(sel),
                &NSString::from_str(""),
            );
            item.setTarget(Some(target));
            if let Some(img) = sf_symbol(sym, 13.0, false) {
                item.setImage(Some(&img));
            }
            menu.addItem(&item);
        };

        if let Some(pin_label) = pin_opt {
            add_item(&pin_label, "pin", objc2::sel!(hubBrewDetailPinToggle:));
        }
        if show_home {
            add_item(
                lang.pick("打开官网 ↗", "Open Homepage ↗"),
                "safari",
                objc2::sel!(hubBrewOpenHomepage:),
            );
        }
        if has_cmd {
            add_item(
                lang.pick("复制终端命令", "Copy Terminal Command"),
                "doc.on.doc",
                objc2::sel!(hubBrewCopyCmd:),
            );
        }
        if menu.numberOfItems() > 0 {
            popup_menu_inside_window(&menu, &anchor, &self.ivars().window);
        }
    }

    pub(super) fn handle_brew_detail_pin_toggle(&self) {
        let act = self
            .ivars()
            .brew
            .borrow()
            .detail_more_pin_action
            .as_ref()
            .map(|(_, a)| a.clone());
        match act {
            Some(BrewActionItem::Pin { name }) => self.launch_brew_op(BrewOp::Pin { name }),
            Some(BrewActionItem::Unpin { name }) => self.launch_brew_op(BrewOp::Unpin { name }),
            _ => {}
        }
    }

    pub(super) fn handle_brew_local_search(&self, sender: &NSSearchField) {
        let q = sender.stringValue().to_string();
        {
            let mut st = self.ivars().brew.borrow_mut();
            if st.filter_query == q {
                return;
            }
            st.filter_query = q;
            st.list_scroll_y = 0.0;
        }
        if let Some(mtm) = MainThreadMarker::new()
            && self.rebuild_brew_body_only(mtm)
        {
            return;
        }
        self.rebuild_ui();
    }

    pub(super) fn handle_brew_discover_search(&self, sender: &NSSearchField) {
        let q = sender.stringValue().to_string();
        let busy = {
            let mut st = self.ivars().brew.borrow_mut();
            st.discover_query = q.clone();
            st.busy
        };
        if !q.trim().is_empty() && !busy {
            self.launch_brew_discover(&q);
        }
    }

    pub(super) fn handle_brew_discover_go(&self) {
        let q = self
            .ivars()
            .brew
            .borrow()
            .discover_search_field
            .as_ref()
            .map(|f| f.stringValue().to_string())
            .unwrap_or_else(|| self.ivars().brew.borrow().discover_query.clone());
        if !q.trim().is_empty() {
            self.launch_brew_discover(&q);
        }
    }

    pub(super) fn handle_brew_quick_query(&self, idx: isize) {
        if let Ok(u) = usize::try_from(idx)
            && let Some(&q) = QUICK_QUERIES.get(u)
        {
            self.launch_brew_discover(q);
        }
    }

    pub(super) fn handle_brew_select_row(&self, idx: isize) {
        self.brew_save_list_scroll();
        let changed = {
            let mut st = self.ivars().brew.borrow_mut();
            let Some(key) = usize::try_from(idx)
                .ok()
                .and_then(|u| st.list_keys.get(u).cloned())
            else {
                return;
            };
            if st.selected_key.as_deref() == Some(key.as_str()) {
                false
            } else {
                st.selected_key = Some(key);
                true
            }
        };
        if changed {
            self.rebuild_ui();
        }
    }

    pub(super) fn handle_brew_cleanup_menu(&self) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let Some(anchor) = self.ivars().brew.borrow().cleanup_btn.clone() else {
            return;
        };
        let lang = self.ivars().lang.get();
        let (clean_bytes, orphan_cnt) = {
            let st = self.ivars().brew.borrow();
            st.snapshot.as_ref().map_or((0, 0), |s| {
                (s.cleanup_reclaimable_bytes, s.autoremove_names.len())
            })
        };

        let menu = NSMenu::new(mtm);
        let target: &AnyObject = self;

        let clean_title = if clean_bytes > 0 {
            format!(
                "{}（{}）",
                lang.pick("清理旧版与下载缓存", "Cleanup Old Versions & Cache"),
                format_file_size(clean_bytes)
            )
        } else {
            lang.pick("清理旧版与下载缓存", "Cleanup Old Versions & Cache")
                .to_string()
        };
        let auto_title = if orphan_cnt > 0 {
            format!(
                "{}（{orphan_cnt}）",
                lang.pick("移除孤立依赖 (autoremove)", "Remove Unused Dependencies")
            )
        } else {
            lang.pick("移除孤立依赖 (autoremove)", "Remove Unused Dependencies")
                .to_string()
        };

        let reload_title = lang
            .pick("仅重新读取本地状态", "Reload Local Status")
            .to_string();

        for (title, sym, sel) in [
            (&clean_title, "sparkles", objc2::sel!(hubBrewCleanup:)),
            (&auto_title, "trash", objc2::sel!(hubBrewAutoremove:)),
        ] {
            unsafe {
                let item = NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &NSString::from_str(title),
                    Some(sel),
                    &NSString::from_str(""),
                );
                item.setTarget(Some(target));
                if let Some(img) = sf_symbol(sym, 13.0, false) {
                    item.setImage(Some(&img));
                }
                menu.addItem(&item);
            }
        }
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        unsafe {
            let item = NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(&reload_title),
                Some(objc2::sel!(hubBrewReload:)),
                &NSString::from_str(""),
            );
            item.setTarget(Some(target));
            if let Some(img) = sf_symbol("arrow.clockwise", 13.0, false) {
                item.setImage(Some(&img));
            }
            menu.addItem(&item);
        }
        popup_menu_inside_window(&menu, &anchor, &self.ivars().window);
    }

    pub(super) fn handle_brew_upgrade_all(&self) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let lang = self.ivars().lang.get();
        let count = self.brew_outdated_badge();
        if count == 0 {
            return;
        }
        let ok = confirm_alert(
            &match lang {
                Lang::Zh => format!("升级全部 {count} 个可更新的 Homebrew 包？"),
                Lang::En => format!("Upgrade all {count} outdated Homebrew packages?"),
            },
            lang.pick(
                "将执行 `brew upgrade`。升级过程中不会请求 sudo 密码，可随时取消。",
                "Runs `brew upgrade` without sudo. You can cancel at any time.",
            ),
            lang.pick("全部升级", "Upgrade All"),
            lang.pick("取消", "Cancel"),
            NSAlertStyle::Informational,
            mtm,
        );
        if ok {
            self.launch_brew_op(BrewOp::UpgradeAll);
        }
    }

    pub(super) fn handle_brew_cleanup(&self) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let lang = self.ivars().lang.get();
        let (cnt, bytes) = self
            .ivars()
            .brew
            .borrow()
            .snapshot
            .as_ref()
            .map_or((0, 0), |s| {
                (s.cleanup_item_count, s.cleanup_reclaimable_bytes)
            });
        let body = if bytes > 0 {
            match lang {
                Lang::Zh => format!(
                    "将执行 `brew cleanup`，移除旧版本与下载缓存（预计约 {cnt} 项，释放 {}）。",
                    format_file_size(bytes)
                ),
                Lang::En => format!(
                    "Runs `brew cleanup` to remove old versions and cached downloads (~{cnt} items, approx. {}).",
                    format_file_size(bytes)
                ),
            }
        } else {
            lang.pick(
                "将执行 `brew cleanup`，清理旧版本、失效软链与下载缓存。",
                "Runs `brew cleanup` to remove old versions, stale symlinks, and cached downloads.",
            )
            .to_string()
        };
        if confirm_alert(
            lang.pick(
                "清理 Homebrew 缓存与旧版？",
                "Clean Homebrew old versions & cache?",
            ),
            &body,
            lang.pick("开始清理", "Clean Up"),
            lang.pick("取消", "Cancel"),
            NSAlertStyle::Informational,
            mtm,
        ) {
            self.launch_brew_op(BrewOp::Cleanup);
        }
    }

    pub(super) fn handle_brew_autoremove(&self) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let lang = self.ivars().lang.get();
        let names = self
            .ivars()
            .brew
            .borrow()
            .snapshot
            .as_ref()
            .map(|s| s.autoremove_names.clone())
            .unwrap_or_default();
        if names.is_empty() {
            self.show_toast(
                lang.pick(
                    "当前没有可移除的孤立依赖",
                    "No unused dependencies to remove",
                ),
                ToastTone::Info,
            );
            return;
        }
        let preview = if names.len() <= 8 {
            names.join("、")
        } else {
            format!("{} 等 {} 项", names[..8].join("、"), names.len())
        };
        if confirm_alert(
            lang.pick("移除孤立依赖？", "Remove unused dependencies?"),
            &match lang {
                Lang::Zh => {
                    format!("将执行 `brew autoremove`，移除以下不再被依赖的 Formula：\n{preview}")
                }
                Lang::En => format!("Runs `brew autoremove` to remove unused formulae:\n{preview}"),
            },
            lang.pick("立即移除", "Remove"),
            lang.pick("取消", "Cancel"),
            NSAlertStyle::Warning,
            mtm,
        ) {
            self.launch_brew_op(BrewOp::Autoremove);
        }
    }

    pub(super) fn handle_brew_detail_action(&self, idx: isize) {
        let Some(action) = usize::try_from(idx)
            .ok()
            .and_then(|u| self.ivars().brew.borrow().detail_actions.get(u).cloned())
        else {
            return;
        };
        let lang = self.ivars().lang.get();
        match action {
            BrewActionItem::Upgrade { name, kind } => {
                self.launch_brew_op(BrewOp::Upgrade { name, kind });
            }
            BrewActionItem::Install {
                name,
                kind,
                local_app_path,
            } => {
                if let Some(app_path) = local_app_path
                    && let Some(mtm) = MainThreadMarker::new()
                {
                    let flag = if kind == BrewKind::Cask {
                        "cask"
                    } else {
                        "formula"
                    };
                    let ok = confirm_alert(
                        &match lang {
                            Lang::Zh => format!("改由 Homebrew 安装「{name}」？"),
                            Lang::En => format!("Install “{name}” via Homebrew?"),
                        },
                        &match lang {
                            Lang::Zh => format!(
                                "本机已存在 {}（非 Homebrew 管理）。继续执行 `brew install --{flag} {name}` 可能会被 Homebrew 拒绝或覆盖已有应用。",
                                app_path.display()
                            ),
                            Lang::En => format!(
                                "{} already exists outside Homebrew. Running `brew install --{flag} {name}` may fail or replace it.",
                                app_path.display()
                            ),
                        },
                        lang.pick("继续安装", "Continue"),
                        lang.pick("取消", "Cancel"),
                        NSAlertStyle::Warning,
                        mtm,
                    );
                    if !ok {
                        return;
                    }
                }
                self.launch_brew_op(BrewOp::Install { name, kind });
            }
            BrewActionItem::Pin { name } => self.launch_brew_op(BrewOp::Pin { name }),
            BrewActionItem::Unpin { name } => self.launch_brew_op(BrewOp::Unpin { name }),
            BrewActionItem::Service { name, action } => {
                self.launch_brew_op(BrewOp::Service { name, action });
            }
        }
    }

    pub(super) fn handle_brew_open_homepage(&self) {
        let url = self.ivars().brew.borrow().detail_homepage.clone();
        if url.starts_with("https://") || url.starts_with("http://") {
            let _ = open_external_url(&url);
        }
    }

    pub(super) fn handle_brew_reveal_path(&self) {
        let path = self.ivars().brew.borrow().detail_reveal_path.clone();
        if let Some(p) = path {
            let _ = reveal_in_finder(&p);
        }
    }

    pub(super) fn handle_brew_copy_cmd(&self) {
        let cmd = self.ivars().brew.borrow().detail_copy_cmd.clone();
        if !cmd.is_empty() {
            let _ = copy_text_to_pasteboard(&cmd);
            let lang = self.ivars().lang.get();
            self.show_toast(
                lang.pick("已复制 Homebrew 命令", "Copied Homebrew command"),
                ToastTone::Success,
            );
        }
    }

    pub(super) fn handle_brew_copy_install_cmd(&self) {
        let _ = copy_text_to_pasteboard(brew::OFFICIAL_INSTALL_CMD);
        let lang = self.ivars().lang.get();
        self.show_toast(
            lang.pick(
                "已复制 Homebrew 官方安装命令",
                "Copied official Homebrew install command",
            ),
            ToastTone::Success,
        );
    }

    fn ensure_brew_cask_residuals(&self, app_path: &Path) {
        if self
            .ivars()
            .brew
            .borrow()
            .cask_residuals
            .contains_key(app_path)
        {
            return;
        }
        // Fast zero-I/O cache hit if App Uninstaller already scanned this bundle
        if let Some(entry) = self
            .ivars()
            .uninstall
            .borrow()
            .report
            .as_ref()
            .and_then(|r| r.apps.iter().find(|a| a.path == app_path))
            .cloned()
        {
            let mut st = self.ivars().brew.borrow_mut();
            let all: HashSet<PathBuf> = entry.residuals.iter().map(|r| r.path.clone()).collect();
            st.selected_residuals.insert(app_path.to_path_buf(), all);
            st.cask_residuals.insert(
                app_path.to_path_buf(),
                CaskResidualCache::Ready(Some(entry)),
            );
            return;
        }

        let path_owned = app_path.to_path_buf();
        let home = user_home();
        let curated: HashMap<String, Vec<String>> = self
            .ivars()
            .catalog
            .borrow()
            .iter()
            .filter(|s| !s.residual_paths.is_empty())
            .map(|s| (s.bundle_id.to_ascii_lowercase(), s.residual_paths.clone()))
            .collect();
        self.ivars()
            .brew
            .borrow_mut()
            .cask_residuals
            .insert(path_owned.clone(), CaskResidualCache::Loading);

        std::thread::spawn(move || {
            let cancel = AtomicBool::new(false);
            let entry = objc2::rc::autoreleasepool(|_| {
                app_inventory::inspect_single_app(
                    &path_owned,
                    &home,
                    MISTHUB_BUNDLE_ID,
                    &curated,
                    &cancel,
                )
            });
            DispatchQueue::main().exec_async(move || {
                ACTIVE_CONTROLLER.with(|cell| {
                    let Some(ref ctrl) = *cell.borrow() else {
                        return;
                    };
                    {
                        let mut st = ctrl.ivars().brew.borrow_mut();
                        if let Some(ref e) = entry {
                            let all: HashSet<PathBuf> =
                                e.residuals.iter().map(|r| r.path.clone()).collect();
                            st.selected_residuals
                                .entry(path_owned.clone())
                                .or_insert(all);
                        }
                        st.cask_residuals
                            .insert(path_owned.clone(), CaskResidualCache::Ready(entry));
                    }
                    if ctrl.ivars().active_tab.get() == NavTab::Homebrew
                        && let Some(mtm) = MainThreadMarker::new()
                        && !ctrl.rebuild_brew_body_only(mtm)
                    {
                        ctrl.rebuild_ui();
                    }
                });
            });
        });
    }

    pub(super) fn handle_brew_toggle_residual(&self, sender: &NSButton) {
        let idx = sender.tag();
        let on = sender.state() == NSControlStateValueOn;
        {
            let mut st = self.ivars().brew.borrow_mut();
            let Some(app_path) = st
                .uninstall_target
                .as_ref()
                .and_then(|t| t.app_path.clone())
            else {
                return;
            };
            if let Ok(u) = usize::try_from(idx)
                && let Some(p) = st.residual_paths_in_view.get(u).cloned()
            {
                let set = st.selected_residuals.entry(app_path).or_default();
                if on {
                    set.insert(p);
                } else {
                    set.remove(&p);
                }
            }
        }
        if let Some(mtm) = MainThreadMarker::new()
            && self.rebuild_brew_body_only(mtm)
        {
            return;
        }
        self.rebuild_ui();
    }

    pub(super) fn handle_brew_toggle_all_residuals(&self) {
        {
            let mut st = self.ivars().brew.borrow_mut();
            let Some(app_path) = st
                .uninstall_target
                .as_ref()
                .and_then(|t| t.app_path.clone())
            else {
                return;
            };
            let all = st.residual_paths_in_view.clone();
            let set = st.selected_residuals.entry(app_path).or_default();
            let all_on = !all.is_empty() && all.iter().all(|p| set.contains(p));
            if all_on {
                set.clear();
            } else {
                *set = all.into_iter().collect();
            }
        }
        if let Some(mtm) = MainThreadMarker::new()
            && self.rebuild_brew_body_only(mtm)
        {
            return;
        }
        self.rebuild_ui();
    }

    pub(super) fn handle_brew_reveal_residual(&self, idx: isize) {
        if let Ok(u) = usize::try_from(idx)
            && let Some(p) = self
                .ivars()
                .brew
                .borrow()
                .residual_paths_in_view
                .get(u)
                .cloned()
        {
            let _ = reveal_in_finder(&p);
        }
    }

    pub(super) fn handle_brew_remove_mode_menu(&self) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let Some(anchor) = self.ivars().brew.borrow().mode_menu_anchor.clone() else {
            return;
        };
        let lang = self.ivars().lang.get();
        let cur = self.ivars().brew.borrow().remove_mode;
        let menu = NSMenu::initWithTitle(
            NSMenu::alloc(mtm),
            &NSString::from_str(lang.pick("残留清理方式", "Residual Clean Mode")),
        );
        let target: &AnyObject = self;

        for (tag, title, checked) in [
            (
                0isize,
                lang.pick(
                    "移至废纸篓（残留可恢复）",
                    "Move Leftovers to Trash (Recoverable)",
                ),
                cur == RemoveMode::Trash,
            ),
            (
                1isize,
                lang.pick(
                    "彻底清理（永久删除，不可恢复）",
                    "Delete Permanently (Irreversible)",
                ),
                cur == RemoveMode::Permanent,
            ),
        ] {
            unsafe {
                let item = NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &NSString::from_str(title),
                    Some(objc2::sel!(hubBrewRemoveModePick:)),
                    &NSString::from_str(""),
                );
                item.setTag(tag);
                item.setTarget(Some(target));
                item.setState(if checked {
                    NSControlStateValueOn
                } else {
                    NSControlStateValueOff
                });
                menu.addItem(&item);
            }
        }
        let _ = menu.popUpMenuPositioningItem_atLocation_inView(
            None,
            CGPoint::new(0.0, anchor.bounds().size.height + 4.0),
            Some(&anchor),
        );
    }

    pub(super) fn handle_brew_remove_mode_pick(&self, tag: isize) {
        let mode = if tag == 1 {
            RemoveMode::Permanent
        } else {
            RemoveMode::Trash
        };
        self.ivars().brew.borrow_mut().remove_mode = mode;
        if let Some(mtm) = MainThreadMarker::new()
            && self.rebuild_brew_body_only(mtm)
        {
            return;
        }
        self.rebuild_ui();
    }

    pub(super) fn handle_brew_uninstall_execute(&self) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let lang = self.ivars().lang.get();
        let (target_info, cask_entry_opt, selected_res, mode) = {
            let st = self.ivars().brew.borrow();
            if st.busy {
                return;
            }
            let Some(t) = st.uninstall_target.clone() else {
                return;
            };
            let entry = t
                .app_path
                .as_ref()
                .and_then(|p| match st.cask_residuals.get(p) {
                    Some(CaskResidualCache::Ready(Some(e))) => Some(e.clone()),
                    _ => None,
                });
            let selected = match (&t.app_path, &entry) {
                (Some(p), Some(e)) => {
                    let chosen = st.selected_residuals.get(p);
                    e.residuals
                        .iter()
                        .filter(|r| chosen.is_some_and(|s| s.contains(&r.path)))
                        .map(|r| r.path.clone())
                        .collect()
                }
                _ => Vec::new(),
            };
            (t, entry, selected, st.remove_mode)
        };

        let res_bytes: u64 = cask_entry_opt.as_ref().map_or(0, |e| {
            e.residuals
                .iter()
                .filter(|r| selected_res.contains(&r.path))
                .map(|r| r.bytes)
                .sum()
        });
        let flag = if target_info.kind == BrewKind::Cask {
            "cask"
        } else {
            "formula"
        };

        // Formula or Cask with no checked residuals -> standard brew uninstall
        if selected_res.is_empty() || cask_entry_opt.is_none() {
            let body = if !target_info.used_by.is_empty() {
                let list = target_info.used_by.join("、");
                match lang {
                    Lang::Zh => format!(
                        "注意：以下包仍依赖「{}」：{list}\nHomebrew 默认会阻止卸载仍在被依赖的 Formula。将执行 `brew uninstall --{flag} {}`。",
                        target_info.name, target_info.name
                    ),
                    Lang::En => format!(
                        "Warning: “{}” is still required by: {list}\nHomebrew blocks uninstalling required formulae by default.",
                        target_info.name
                    ),
                }
            } else {
                match lang {
                    Lang::Zh => format!("将执行 `brew uninstall --{flag} {}`。", target_info.name),
                    Lang::En => format!("Runs `brew uninstall --{flag} {}`.", target_info.name),
                }
            };
            if confirm_alert(
                &match lang {
                    Lang::Zh => format!("卸载 Homebrew 包「{}」？", target_info.display_name),
                    Lang::En => format!("Uninstall “{}”?", target_info.display_name),
                },
                &body,
                lang.pick("确认卸载", "Uninstall"),
                lang.pick("取消", "Cancel"),
                NSAlertStyle::Warning,
                mtm,
            ) {
                self.launch_brew_op(BrewOp::Uninstall {
                    name: target_info.name,
                    kind: target_info.kind,
                });
            }
            return;
        }

        // Homebrew Cask + Checked Bound Residuals -> Unified confirmation & sequential clean execution
        let entry = cask_entry_opt.expect("checked above");
        let res_count = selected_res.len();
        let total_freed = target_info.bytes.saturating_add(res_bytes);
        let running = app_inventory::is_bundle_running(&entry.bundle_id);
        let (title, body, ok_btn, style) = match mode {
            RemoveMode::Trash => (
                match lang {
                    Lang::Zh => format!(
                        "卸载「{}」并将 {res_count} 项关联残留移至废纸篓？",
                        target_info.display_name
                    ),
                    Lang::En => format!(
                        "Uninstall {} and move {res_count} leftover(s) to Trash?",
                        target_info.display_name
                    ),
                },
                match lang {
                    Lang::Zh => format!(
                        "1. 执行 `brew uninstall --cask {}` 移除 Homebrew Cask 本体；\n2. 将已勾选的 {res_count} 项 ~/Library 关联数据（{}）安全移入废纸篓（预计共释放 {}）。{}",
                        target_info.name,
                        format_file_size(res_bytes),
                        format_file_size(total_freed),
                        if running {
                            "\n\n检测到该应用正在运行，确认后将先尝试安全退出。"
                        } else {
                            ""
                        }
                    ),
                    Lang::En => format!(
                        "1. Runs `brew uninstall --cask {}`;\n2. Moves {res_count} selected ~/Library leftover item(s) ({}) to Trash (approx. {} freed).{}",
                        target_info.name,
                        format_file_size(res_bytes),
                        format_file_size(total_freed),
                        if running {
                            "\n\nThe app is currently running and will be asked to quit first."
                        } else {
                            ""
                        }
                    ),
                },
                lang.pick("卸载并移至废纸篓", "Uninstall & Trash Leftovers"),
                NSAlertStyle::Warning,
            ),
            RemoveMode::Permanent => (
                match lang {
                    Lang::Zh => format!(
                        "卸载「{}」并彻底清理 {res_count} 项关联残留？",
                        target_info.display_name
                    ),
                    Lang::En => format!(
                        "Uninstall {} and permanently delete {res_count} leftover(s)?",
                        target_info.display_name
                    ),
                },
                match lang {
                    Lang::Zh => format!(
                        "警告：将执行 `brew uninstall --cask {}`，并直接永久删除已勾选的 {res_count} 项 ~/Library 关联数据（{}，不经过废纸篓且无法恢复）！{}",
                        target_info.name,
                        format_file_size(res_bytes),
                        if running {
                            "\n\n检测到该应用正在运行，确认后将先尝试安全退出。"
                        } else {
                            ""
                        }
                    ),
                    Lang::En => format!(
                        "Warning: Runs `brew uninstall --cask {}` and permanently deletes {res_count} selected ~/Library item(s) ({}) without Trash (irreversible)!{}",
                        target_info.name,
                        format_file_size(res_bytes),
                        if running {
                            "\n\nThe app is currently running and will be asked to quit first."
                        } else {
                            ""
                        }
                    ),
                },
                lang.pick("确认卸载并彻底清理", "Uninstall & Delete Permanently"),
                NSAlertStyle::Critical,
            ),
        };

        if !confirm_alert(
            &title,
            &body,
            ok_btn,
            lang.pick("取消", "Cancel"),
            style,
            mtm,
        ) {
            return;
        }

        let home = user_home();
        let env = {
            let mut st = self.ivars().brew.borrow_mut();
            let Some(env) = st
                .snapshot
                .as_ref()
                .map(|s| s.env.clone())
                .or_else(|| brew::detect(&home))
            else {
                return;
            };
            st.busy = true;
            st.active_op = Some(BrewOp::Uninstall {
                name: target_info.name.clone(),
                kind: BrewKind::Cask,
            });
            let prog = Arc::new(BrewProgress::new());
            prog.set_targets([target_info.name.as_str()]);
            prog.set_detail(
                format!("正在卸载 {} 并清理关联残留…", target_info.display_name),
                format!(
                    "Uninstalling {} & cleaning leftovers…",
                    target_info.display_name
                ),
            );
            st.last_progress_rev = prog.rev();
            st.progress = Some(Arc::clone(&prog));
            ACTIVE_TASK_COUNT.fetch_add(1, Ordering::SeqCst);
            (env, prog)
        };
        self.rebuild_ui();
        self.start_brew_progress_ticker();

        let (brew_env, prog) = env;
        let display_name = target_info.display_name.clone();
        let op = BrewOp::Uninstall {
            name: target_info.name,
            kind: BrewKind::Cask,
        };
        std::thread::spawn(move || {
            let (outcome, res_summary) = objc2::rc::autoreleasepool(|_| {
                if app_inventory::is_bundle_running(&entry.bundle_id) {
                    app_inventory::terminate_bundle(&entry.bundle_id);
                    let _ = mistkit::bundle::wait_for_exit(|| {
                        app_inventory::is_bundle_running(&entry.bundle_id)
                    });
                }
                let out = brew::execute_op(&brew_env, &op, &prog);
                let summary = if out.ok {
                    prog.set_detail("正在清理已勾选的关联残留…", "Removing selected leftovers…");
                    Some(app_inventory::remove_app_and_residuals(
                        &entry,
                        false,
                        &selected_res,
                        mode,
                        true,
                    ))
                } else {
                    None
                };
                (out, summary)
            });
            DispatchQueue::main().exec_async(move || {
                ACTIVE_TASK_COUNT.fetch_sub(1, Ordering::SeqCst);
                ACTIVE_CONTROLLER.with(|cell| {
                    let Some(ref ctrl) = *cell.borrow() else {
                        return;
                    };
                    let lang = ctrl.ivars().lang.get();
                    {
                        let mut st = ctrl.ivars().brew.borrow_mut();
                        st.busy = false;
                        st.active_op = None;
                        st.progress = None;
                        st.last_progress_rev = 0;
                        st.live_header_progress_btn = None;
                        st.poll_gen = st.poll_gen.wrapping_add(1);
                        st.cask_residuals.clear();
                        st.selected_residuals.clear();
                        st.remove_mode = RemoveMode::Trash;
                    }
                    if outcome.ok {
                        ctrl.ivars().uninstall.borrow_mut().report = None;
                        let toast = if let Some(ref s) = res_summary {
                            if s.failures.is_empty() {
                                match lang {
                                    Lang::Zh => format!(
                                        "已卸载 {display_name} 并清理 {} 项残留（释放 {}）",
                                        s.removed_count,
                                        format_file_size(s.freed_bytes)
                                    ),
                                    Lang::En => format!(
                                        "Uninstalled {display_name} & cleaned {} leftover(s) ({})",
                                        s.removed_count,
                                        format_file_size(s.freed_bytes)
                                    ),
                                }
                            } else {
                                match lang {
                                    Lang::Zh => format!(
                                        "已卸载 {display_name}，{} 项残留已清理、{} 项保留",
                                        s.removed_count,
                                        s.failures.len()
                                    ),
                                    Lang::En => format!(
                                        "Uninstalled {display_name}; {} cleaned, {} kept",
                                        s.removed_count,
                                        s.failures.len()
                                    ),
                                }
                            }
                        } else {
                            lang.pick(&outcome.summary_zh, &outcome.summary_en)
                                .to_string()
                        };
                        ctrl.show_toast(&toast, ToastTone::Success);
                        ctrl.rescan_local_state();
                        ctrl.launch_brew_load();
                    } else if outcome.cancelled {
                        ctrl.show_toast(
                            lang.pick("已取消 Homebrew 操作", "Cancelled Homebrew operation"),
                            ToastTone::Info,
                        );
                        ctrl.rebuild_ui();
                    } else if outcome.needs_sudo {
                        ctrl.rebuild_ui();
                        if let Some(mtm) = MainThreadMarker::new() {
                            let copy_ok = confirm_alert(
                                lang.pick(
                                    "此操作需要管理员密码，请在终端执行",
                                    "Administrator password required in Terminal",
                                ),
                                &format!(
                                    "{}\n\n{}",
                                    lang.pick(
                                        "MistHub 不收集或请求 sudo 密码。请复制以下命令到「终端」中手动执行：",
                                        "MistHub never prompts for sudo passwords. Copy and run this command in Terminal:",
                                    ),
                                    outcome.terminal_cmd
                                ),
                                lang.pick("复制命令", "Copy Command"),
                                lang.pick("关闭", "Close"),
                                NSAlertStyle::Warning,
                                mtm,
                            );
                            if copy_ok {
                                let _ = copy_text_to_pasteboard(&outcome.terminal_cmd);
                            }
                        }
                    } else {
                        ctrl.show_toast(
                            lang.pick(&outcome.summary_zh, &outcome.summary_en),
                            ToastTone::Warning,
                        );
                        ctrl.rebuild_ui();
                    }
                    ctrl.terminate_if_window_closed_and_idle();
                });
            });
        });
    }

    // -----------------------------------------------------------------------
    // Native MistHub Rendering
    // -----------------------------------------------------------------------

    pub(super) fn detach_brew_list(&self) {
        let observer: &AnyObject = self;
        if let Ok(mut st) = self.ivars().brew.try_borrow_mut() {
            if let Some(mut vl) = st.virtual_list.take() {
                vl.detach(observer);
            }
            st.split_layout = None;
        }
    }

    pub(super) fn update_brew_list_rows(&self, mtm: MainThreadMarker) {
        let target: &AnyObject = self;
        let Ok(mut st) = self.ivars().brew.try_borrow_mut() else {
            return;
        };
        if let Some(ref mut vl) = st.virtual_list {
            vl.sync_visible(|item, y, h, w| build_brew_virtual_row(item, y, h, w, target, mtm));
        }
    }

    pub(super) fn relayout_brew_pane(&self, mtm: MainThreadMarker) -> bool {
        let (pane_w, win_h, pad_x, card_w) = self.split_pane_metrics();
        let body_y = 104.0;
        let body_h = (win_h - body_y - 18.0).max(260.0);
        let target: &AnyObject = self;
        let Ok(mut st) = self.ivars().brew.try_borrow_mut() else {
            return false;
        };
        let Some(ref split) = st.split_layout else {
            return false;
        };
        if let Some(ref bh) = st.body_host {
            bh.setFrame(CGRect::new(
                CGPoint::new(0.0, body_y),
                CGSize::new(pane_w, body_h),
            ));
        }
        let (left_w, list_scroll_h) = split.relayout(pad_x, card_w, body_h);
        if let Some(ref mut vl) = st.virtual_list {
            vl.relayout(left_w, list_scroll_h, |item, y, h, w| {
                build_brew_virtual_row(item, y, h, w, target, mtm)
            });
        }
        true
    }

    pub(super) fn build_brew_pane(&self, host: &MistFlippedView, mtm: MainThreadMarker) {
        let lang = self.ivars().lang.get();
        let target: &AnyObject = self;
        let (pane_w, win_h, pad_x, card_w) = self.split_pane_metrics();
        self.detach_brew_list();

        {
            let mut st = self.ivars().brew.borrow_mut();
            st.live_status_lbl = None;
            st.live_header_progress_btn = None;
            st.cleanup_btn = None;
            st.filter_btn = None;
            st.detail_more_btn = None;
            st.detail_more_pin_action = None;
            st.detail_more_show_homepage = false;
            st.discover_search_field = None;
            st.list_scroll_view = None;
            st.list_keys.clear();
            st.detail_actions.clear();
            st.detail_homepage.clear();
            st.detail_reveal_path = None;
            st.detail_copy_cmd.clear();
            st.uninstall_target = None;
            st.mode_menu_anchor = None;
            st.residual_paths_in_view.clear();
        }

        let (busy, not_installed, snapshot_opt, tab, active_op, progress_opt) = {
            let st = self.ivars().brew.borrow();
            (
                st.busy,
                st.not_installed,
                st.snapshot.clone(),
                st.tab,
                st.active_op.clone(),
                st.progress.clone(),
            )
        };

        // 1. Page Header: Title + At-a-Glance Live Status + Minimal Primary Actions
        let title_lbl = make_bold_title("Homebrew", 24.0, mtm);
        title_lbl.sizeToFit();
        let tw = title_lbl.frame().size.width.ceil();
        title_lbl.setFrame(CGRect::new(
            CGPoint::new(pad_x, 22.0),
            CGSize::new(tw + 4.0, 30.0),
        ));
        host.addSubview(&title_lbl);

        let mut status_x = pad_x + tw + 10.0;
        if let Some(ref snap) = snapshot_opt {
            let ver_short = snap
                .brew_version
                .strip_prefix("Homebrew ")
                .unwrap_or(&snap.brew_version);
            let vl =
                make_colored_label(ver_short, 12.0, false, &NSColor::tertiaryLabelColor(), mtm);
            vl.sizeToFit();
            let vw = vl.frame().size.width.ceil();
            vl.setFrame(CGRect::new(
                CGPoint::new(status_x, 30.5),
                CGSize::new(vw + 4.0, 16.0),
            ));
            host.addSubview(&vl);
            status_x += vw + 12.0;
        }

        // Top-right Actions (clean: Upgrade All [when outdated] + Check Updates / Cancel + `···`)
        let mut rx = pane_w - pad_x;
        if !not_installed {
            if busy {
                if matches!(active_op, Some(BrewOp::UpgradeAll)) {
                    let (frac, up_title, tip) =
                        brew_upgrade_all_header_progress(progress_opt.as_ref(), lang);
                    let up_w = measure_btn_w(&up_title, 12.0, mtm).max(96.0);
                    rx -= up_w;
                    let prog_btn = MistCapsuleButton::new_progress(
                        &up_title,
                        Some(lang.pick("取消", "Cancel")),
                        frac,
                        CGRect::new(CGPoint::new(rx, 24.0), CGSize::new(up_w, 28.0)),
                        CapsuleTone::ProgressAmber,
                        12.0,
                        0,
                        target,
                        objc2::sel!(hubBrewCancel:),
                        mtm,
                    );
                    prog_btn.setToolTip(Some(&NSString::from_str(&tip)));
                    prog_btn.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
                    host.addSubview(&prog_btn);
                    self.ivars().brew.borrow_mut().live_header_progress_btn = Some(prog_btn);
                } else {
                    let cancel_title = lang.pick("取消", "Cancel");
                    let cw = measure_btn_w(cancel_title, 12.0, mtm);
                    rx -= cw;
                    let cancel_btn = MistCapsuleButton::new(
                        cancel_title,
                        CGRect::new(CGPoint::new(rx, 24.0), CGSize::new(cw, 28.0)),
                        CapsuleTone::SoftNeutral,
                        12.0,
                        0,
                        target,
                        objc2::sel!(hubBrewCancel:),
                        mtm,
                    );
                    cancel_btn.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
                    host.addSubview(&cancel_btn);
                }
            } else {
                let more_w = 28.0;
                rx -= more_w;
                let more_btn = make_symbol_button(
                    "ellipsis.circle",
                    lang.pick(
                        "清理旧版缓存、移除孤立依赖或仅刷新本地",
                        "Cleanup cache, autoremove orphans, or reload local status",
                    ),
                    CGRect::new(CGPoint::new(rx, 24.0), CGSize::new(more_w, 28.0)),
                    0,
                    None,
                    target,
                    objc2::sel!(hubBrewCleanupMenu:),
                    mtm,
                );
                more_btn.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
                self.ivars().brew.borrow_mut().cleanup_btn = Some(more_btn.clone());
                host.addSubview(&more_btn);
                rx -= 6.0;

                let chk_title = lang.pick("检查更新", "Check Updates");
                let chk_w = measure_btn_w(chk_title, 12.0, mtm);
                rx -= chk_w;
                let chk_btn = MistCapsuleButton::new(
                    chk_title,
                    CGRect::new(CGPoint::new(rx, 24.0), CGSize::new(chk_w, 28.0)),
                    CapsuleTone::SoftNeutral,
                    12.0,
                    0,
                    target,
                    objc2::sel!(hubBrewUpdateIndex:),
                    mtm,
                );
                chk_btn.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
                host.addSubview(&chk_btn);
                rx -= 8.0;

                let outdated_n = snapshot_opt
                    .as_ref()
                    .map_or(0, BrewSnapshot::outdated_count);
                if outdated_n > 0 {
                    let up_title = match lang {
                        Lang::Zh => format!("全部升级 ({outdated_n})"),
                        Lang::En => format!("Upgrade All ({outdated_n})"),
                    };
                    let up_w = measure_btn_w(&up_title, 12.0, mtm);
                    rx -= up_w;
                    let up_btn = MistCapsuleButton::new(
                        &up_title,
                        CGRect::new(CGPoint::new(rx, 24.0), CGSize::new(up_w, 28.0)),
                        CapsuleTone::UpdateAmber,
                        12.0,
                        0,
                        target,
                        objc2::sel!(hubBrewUpgradeAll:),
                        mtm,
                    );
                    up_btn.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
                    host.addSubview(&up_btn);
                }
            }
        } else {
            let refresh_btn = make_symbol_button(
                "arrow.clockwise",
                lang.pick("重新检测 Homebrew", "Detect Homebrew"),
                CGRect::new(CGPoint::new(rx - 28.0, 24.0), CGSize::new(28.0, 28.0)),
                0,
                None,
                target,
                objc2::sel!(hubBrewReload:),
                mtm,
            );
            refresh_btn.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
            host.addSubview(&refresh_btn);
            rx -= 36.0;
        }

        // Inline Live Status in Row 1 (idle health summary OR active spinner + message)
        let status_w = (rx - status_x - 10.0).max(0.0);
        if !not_installed && status_w > 70.0 {
            if busy {
                let spin = make_small_spinner(
                    CGRect::new(CGPoint::new(status_x, 30.0), CGSize::new(16.0, 16.0)),
                    mtm,
                );
                host.addSubview(&spin);
                let init_txt = self
                    .ivars()
                    .brew
                    .borrow()
                    .progress
                    .as_ref()
                    .map(|p| p.detail(lang))
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| lang.pick("处理中…", "Working…").to_string());
                let st_lbl = make_colored_label(
                    &init_txt,
                    12.0,
                    false,
                    &NSColor::secondaryLabelColor(),
                    mtm,
                );
                st_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
                st_lbl.setFrame(CGRect::new(
                    CGPoint::new(status_x + 22.0, 30.5),
                    CGSize::new((status_w - 22.0).max(40.0), 16.0),
                ));
                st_lbl.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
                host.addSubview(&st_lbl);
                self.ivars().brew.borrow_mut().live_status_lbl = Some(st_lbl);
            } else if let Some(ref snap) = snapshot_opt {
                let out_n = snap.outdated_count();
                let dot = MistCardView::new(
                    CGRect::new(CGPoint::new(status_x, 35.0), CGSize::new(7.0, 7.0)),
                    SurfaceStyle::StatusDot(if out_n > 0 {
                        DotTone::Amber
                    } else {
                        DotTone::Green
                    }),
                    false,
                    mtm,
                );
                host.addSubview(&dot);

                let pkg_total = snap.packages.len();
                let running_svc = snap
                    .services
                    .iter()
                    .filter(|s| s.status == BrewServiceStatus::Running)
                    .count();
                let mut summary = if out_n > 0 {
                    match lang {
                        Lang::Zh => format!(
                            "{out_n} 个可更新 · {pkg_total} 个包 · {}",
                            format_file_size(snap.total_bytes)
                        ),
                        Lang::En => format!(
                            "{out_n} outdated · {pkg_total} pkgs · {}",
                            format_file_size(snap.total_bytes)
                        ),
                    }
                } else {
                    match lang {
                        Lang::Zh => format!(
                            "全部最新 · {pkg_total} 个包 · {}",
                            format_file_size(snap.total_bytes)
                        ),
                        Lang::En => format!(
                            "Up to date · {pkg_total} pkgs · {}",
                            format_file_size(snap.total_bytes)
                        ),
                    }
                };
                if snap.cleanup_reclaimable_bytes >= 10 * 1024 * 1024 {
                    summary.push_str(&match lang {
                        Lang::Zh => format!(
                            " · 可清理 {}",
                            format_file_size(snap.cleanup_reclaimable_bytes)
                        ),
                        Lang::En => format!(
                            " · {} reclaimable",
                            format_file_size(snap.cleanup_reclaimable_bytes)
                        ),
                    });
                } else if running_svc > 0 {
                    summary.push_str(&match lang {
                        Lang::Zh => format!(" · {running_svc} 个服务运行中"),
                        Lang::En => format!(" · {running_svc} service(s) running"),
                    });
                }
                let sl = make_colored_label(
                    &summary,
                    12.0,
                    out_n > 0,
                    &NSColor::secondaryLabelColor(),
                    mtm,
                );
                sl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
                sl.setFrame(CGRect::new(
                    CGPoint::new(status_x + 13.0, 30.5),
                    CGSize::new((status_w - 13.0).max(40.0), 16.0),
                ));
                sl.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
                host.addSubview(&sl);
            }
        }

        // Not-installed Empty State
        if not_installed {
            let empty = MistCardView::new(
                CGRect::new(CGPoint::new(pad_x, 76.0), CGSize::new(card_w, 210.0)),
                SurfaceStyle::ElevatedCard,
                false,
                mtm,
            );
            let t = make_bold_title(
                lang.pick("本机尚未安装 Homebrew", "Homebrew Is Not Installed"),
                16.0,
                mtm,
            );
            t.setAlignment(NSTextAlignment::Center);
            t.setFrame(CGRect::new(
                CGPoint::new(24.0, 28.0),
                CGSize::new(card_w - 48.0, 22.0),
            ));
            empty.addSubview(&t);

            let sub = make_wrapped_label(
                lang.pick(
                    "Homebrew 是 macOS 常用的开源包管理器。复制下方官方命令到「终端」完成安装后，点击右上角刷新即可管理。",
                    "Copy the official Homebrew install command below, run it in Terminal, then click Refresh.",
                ),
                12.5,
                true,
                CGRect::new(CGPoint::new(48.0, 58.0), CGSize::new(card_w - 96.0, 36.0)),
                mtm,
            );
            sub.setAlignment(NSTextAlignment::Center);
            empty.addSubview(&sub);

            let cmd_box = MistCardView::new(
                CGRect::new(CGPoint::new(36.0, 102.0), CGSize::new(card_w - 72.0, 42.0)),
                SurfaceStyle::CardFooterInset,
                false,
                mtm,
            );
            let cmd_lbl = make_mono_wrapped_label(
                brew::OFFICIAL_INSTALL_CMD,
                11.0,
                CGRect::new(CGPoint::new(12.0, 7.0), CGSize::new(card_w - 96.0, 28.0)),
                mtm,
            );
            cmd_box.addSubview(&cmd_lbl);
            empty.addSubview(&cmd_box);

            let cp_w = 152.0;
            let cp_btn = MistCapsuleButton::new(
                lang.pick("复制官方安装命令", "Copy Install Command"),
                CGRect::new(
                    CGPoint::new((card_w - cp_w) * 0.5, 160.0),
                    CGSize::new(cp_w, 30.0),
                ),
                CapsuleTone::PrimaryAccent,
                12.5,
                0,
                target,
                objc2::sel!(hubBrewCopyInstall:),
                mtm,
            );
            empty.addSubview(&cp_btn);
            host.addSubview(&empty);
            return;
        }

        // 2. Single Unified Control Bar: Sequoia Segmented Tabs + Search + Compact Filter Dropdown (y = 64..92)
        let row_y = 64.0;
        let svc_cnt = snapshot_opt.as_ref().map_or(0, |s| s.services.len());
        let svc_tab_lbl = if svc_cnt > 0 {
            match lang {
                Lang::Zh => format!("服务 ({svc_cnt})"),
                Lang::En => format!("Services ({svc_cnt})"),
            }
        } else {
            lang.pick("服务", "Services").to_string()
        };
        let seg_labels = [
            lang.pick("已安装", "Installed"),
            lang.pick("发现安装", "Discover"),
            svc_tab_lbl.as_str(),
        ];
        let seg_idx = match tab {
            BrewSubTab::Installed => 0,
            BrewSubTab::Discover => 1,
            BrewSubTab::Services => 2,
        };
        let seg_w = 234.0;
        let seg = make_apple_segmented_tabs(
            &seg_labels,
            seg_idx,
            CGRect::new(CGPoint::new(pad_x, row_y), CGSize::new(seg_w, 28.0)),
            target,
            objc2::sel!(hubBrewTab:),
            mtm,
        );
        host.addSubview(&seg);

        let (pkg_filter, disc_filter, svc_filter, sort_mode, local_q, disc_q) = {
            let st = self.ivars().brew.borrow();
            (
                st.pkg_filter,
                st.discover_filter,
                st.service_filter,
                st.sort,
                st.filter_query.clone(),
                st.discover_query.clone(),
            )
        };

        // Compact filter/sort dropdown pill (shows active state only when filtered/non-default)
        let (filter_label, filter_active) = match tab {
            BrewSubTab::Installed => match (pkg_filter, sort_mode) {
                (BrewPkgFilter::All, BrewSort::Size) => (lang.pick("筛选 ▾", "Filter ▾"), false),
                (BrewPkgFilter::All, BrewSort::Name) => (lang.pick("按名称 ▾", "By Name ▾"), true),
                (BrewPkgFilter::Outdated, _) => (lang.pick("可更新 ▾", "Outdated ▾"), true),
                (BrewPkgFilter::Formula, _) => ("Formula ▾", true),
                (BrewPkgFilter::Cask, _) => ("Cask ▾", true),
                (BrewPkgFilter::Leaves, _) => (lang.pick("手动安装 ▾", "Leaves ▾"), true),
                (BrewPkgFilter::Orphan, _) => (lang.pick("孤立依赖 ▾", "Orphans ▾"), true),
            },
            BrewSubTab::Discover => match disc_filter {
                BrewDiscoverFilter::All => (lang.pick("筛选 ▾", "Filter ▾"), false),
                BrewDiscoverFilter::Formula => ("Formula ▾", true),
                BrewDiscoverFilter::Cask => ("Cask ▾", true),
                BrewDiscoverFilter::NotInstalled => (lang.pick("未安装 ▾", "Uninstalled ▾"), true),
            },
            BrewSubTab::Services => match svc_filter {
                BrewServiceFilter::All => (lang.pick("筛选 ▾", "Filter ▾"), false),
                BrewServiceFilter::Running => (lang.pick("运行中 ▾", "Running ▾"), true),
                BrewServiceFilter::Stopped => (lang.pick("已停止 ▾", "Stopped ▾"), true),
            },
        };

        let mut srx = pane_w - pad_x;
        let fw = (measure_btn_w(filter_label, 11.5, mtm) - 6.0).max(62.0);
        srx -= fw;
        let f_btn = MistCapsuleButton::new(
            filter_label,
            CGRect::new(CGPoint::new(srx, row_y + 1.0), CGSize::new(fw, 26.0)),
            if filter_active {
                CapsuleTone::SoftAccent
            } else {
                CapsuleTone::SoftNeutral
            },
            11.5,
            0,
            target,
            objc2::sel!(hubBrewFilterMenu:),
            mtm,
        );
        f_btn.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
        self.ivars().brew.borrow_mut().filter_btn = Some(f_btn.clone());
        host.addSubview(&f_btn);
        srx -= 8.0;

        let min_left = pad_x + seg_w + 14.0;
        if tab == BrewSubTab::Discover {
            let go_title = lang.pick("搜索", "Search");
            let go_w = measure_btn_w(go_title, 12.0, mtm) - 4.0;
            srx -= go_w;
            let go_btn = MistCapsuleButton::new(
                go_title,
                CGRect::new(CGPoint::new(srx, row_y + 1.0), CGSize::new(go_w, 26.0)),
                CapsuleTone::PrimaryAccent,
                12.0,
                0,
                target,
                objc2::sel!(hubBrewDiscoverGo:),
                mtm,
            );
            go_btn.set_enabled(!busy);
            go_btn.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
            host.addSubview(&go_btn);
            srx -= 8.0;

            let sf_w = (srx - min_left).clamp(150.0, 240.0);
            srx -= sf_w;
            let sf = NSSearchField::initWithFrame(
                NSSearchField::alloc(mtm),
                CGRect::new(CGPoint::new(srx, row_y), CGSize::new(sf_w, 28.0)),
            );
            sf.setStringValue(&NSString::from_str(&disc_q));
            sf.setPlaceholderString(Some(&NSString::from_str(lang.pick(
                "搜索 Homebrew 公式或应用（回车）",
                "Search formulae or casks (Enter)",
            ))));
            sf.setSendsSearchStringImmediately(false);
            sf.setSendsWholeSearchString(true);
            unsafe {
                sf.setTarget(Some(target));
                sf.setAction(Some(objc2::sel!(hubBrewDiscoverSearch:)));
            }
            sf.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
            host.addSubview(&sf);
            self.ivars().brew.borrow_mut().discover_search_field = Some(sf);
        } else {
            let sf_w = (srx - min_left).clamp(150.0, 240.0);
            srx -= sf_w;
            let sf = NSSearchField::initWithFrame(
                NSSearchField::alloc(mtm),
                CGRect::new(CGPoint::new(srx, row_y), CGSize::new(sf_w, 28.0)),
            );
            sf.setStringValue(&NSString::from_str(&local_q));
            sf.setPlaceholderString(Some(&NSString::from_str(
                lang.pick("筛选名称或简介…", "Filter packages…"),
            )));
            sf.setSendsSearchStringImmediately(true);
            sf.setSendsWholeSearchString(false);
            unsafe {
                sf.setTarget(Some(target));
                sf.setAction(Some(objc2::sel!(hubBrewLocalSearch:)));
            }
            sf.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
            host.addSubview(&sf);
        }

        // 3. Master-Detail Body inside dedicated body_host (reclaims +36px vertical height!)
        let body_y = 104.0;
        let body_h = (win_h - body_y - 18.0).max(260.0);
        let body_host = MistFlippedView::new(
            CGRect::new(CGPoint::new(0.0, body_y), CGSize::new(pane_w, body_h)),
            mtm,
        );
        body_host.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        host.addSubview(&body_host);
        self.ivars().brew.borrow_mut().body_host = Some(body_host.clone());
        self.render_brew_body(&body_host, pad_x, card_w, body_h, mtm);
    }

    fn rebuild_brew_body_only(&self, mtm: MainThreadMarker) -> bool {
        let Some(body_host) = self.ivars().brew.borrow().body_host.clone() else {
            return false;
        };
        let (_, win_h, pad_x, card_w) = self.split_pane_metrics();
        let body_h = (win_h - 104.0 - 18.0).max(260.0);
        self.detach_brew_list();
        clear_subviews(&body_host);
        self.render_brew_body(&body_host, pad_x, card_w, body_h, mtm);
        true
    }

    fn render_brew_body(
        &self,
        body_host: &MistFlippedView,
        pad_x: f64,
        card_w: f64,
        body_h: f64,
        mtm: MainThreadMarker,
    ) {
        let lang = self.ivars().lang.get();
        let target: &AnyObject = self;
        let (
            snapshot_opt,
            load_cancelled,
            busy,
            active_op,
            progress_opt,
            tab,
            pkg_filter,
            disc_filter,
            svc_filter,
            sort_mode,
            local_q,
        ) = {
            let st = self.ivars().brew.borrow();
            (
                st.snapshot.clone(),
                st.load_cancelled,
                st.busy,
                st.active_op.clone(),
                st.progress.clone(),
                st.tab,
                st.pkg_filter,
                st.discover_filter,
                st.service_filter,
                st.sort,
                st.filter_query.clone(),
            )
        };

        // Initial load waiting or cancelled state (for non-Discover tabs without snapshot)
        if snapshot_opt.is_none() && tab != BrewSubTab::Discover {
            let card = MistCardView::new(
                CGRect::new(CGPoint::new(pad_x, 0.0), CGSize::new(card_w, 170.0)),
                SurfaceStyle::ElevatedCard,
                false,
                mtm,
            );
            let title = if busy {
                lang.pick(
                    "正在读取本机 Homebrew 环境…",
                    "Loading local Homebrew environment…",
                )
            } else if load_cancelled {
                lang.pick("已取消读取 Homebrew", "Homebrew Load Cancelled")
            } else {
                lang.pick("准备读取 Homebrew 状态", "Ready to Load Homebrew")
            };
            let t = make_bold_title(title, 15.5, mtm);
            t.setAlignment(NSTextAlignment::Center);
            t.setFrame(CGRect::new(
                CGPoint::new(24.0, 48.0),
                CGSize::new(card_w - 48.0, 22.0),
            ));
            card.addSubview(&t);
            if !busy {
                let bw = 118.0;
                let btn = MistCapsuleButton::new(
                    lang.pick("重新读取", "Reload"),
                    CGRect::new(
                        CGPoint::new((card_w - bw) * 0.5, 92.0),
                        CGSize::new(bw, 30.0),
                    ),
                    CapsuleTone::PrimaryAccent,
                    12.5,
                    0,
                    target,
                    objc2::sel!(hubBrewReload:),
                    mtm,
                );
                card.addSubview(&btn);
            }
            body_host.addSubview(&card);
            return;
        }

        let (left_w, right_w, gap) = split_card_widths(card_w);
        let right_x = pad_x + left_w + gap;

        let left_card = MistCardView::new(
            CGRect::new(CGPoint::new(pad_x, 0.0), CGSize::new(left_w, body_h)),
            SurfaceStyle::ElevatedCard,
            false,
            mtm,
        );
        let right_card = MistCardView::new(
            CGRect::new(CGPoint::new(right_x, 0.0), CGSize::new(right_w, body_h)),
            SurfaceStyle::ElevatedCard,
            false,
            mtm,
        );
        body_host.addSubview(&left_card);
        body_host.addSubview(&right_card);

        // Build filtered list entries & determine selected key
        let q_low = local_q.trim().to_ascii_lowercase();
        let discover_results = self.ivars().brew.borrow().discover_results.clone();
        let discover_searched = self.ivars().brew.borrow().discover_searched;
        let mut selected_key = self.ivars().brew.borrow().selected_key.clone();

        let list_scroll = NSScrollView::initWithFrame(
            NSScrollView::alloc(mtm),
            CGRect::new(CGPoint::new(0.0, 6.0), CGSize::new(left_w, body_h - 12.0)),
        );
        list_scroll.setDrawsBackground(false);
        list_scroll.setHasVerticalScroller(true);
        list_scroll.setAutohidesScrollers(true);
        list_scroll.setScrollerStyle(NSScrollerStyle::Overlay);
        list_scroll.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        let list_doc = MistFlippedView::new(
            CGRect::new(CGPoint::ZERO, CGSize::new(left_w, body_h - 12.0)),
            mtm,
        );

        let mut list_keys: Vec<String> = Vec::new();
        let mut virtual_items: Vec<(f64, f64, BrewVirtualRow)> = Vec::new();
        let mut row_y = 6.0;
        let row_h = 54.0;

        match tab {
            BrewSubTab::Installed => {
                let mut items: Vec<&BrewPackage> = snapshot_opt
                    .as_ref()
                    .map(|s| s.packages.iter().collect())
                    .unwrap_or_default();
                items.retain(|p| {
                    let kind_ok = match pkg_filter {
                        BrewPkgFilter::All => true,
                        BrewPkgFilter::Outdated => p.outdated,
                        BrewPkgFilter::Formula => p.kind == BrewKind::Formula,
                        BrewPkgFilter::Cask => p.kind == BrewKind::Cask,
                        BrewPkgFilter::Leaves => {
                            p.kind == BrewKind::Formula && p.installed_on_request
                        }
                        BrewPkgFilter::Orphan => p.is_orphan,
                    };
                    kind_ok && pkg_matches(p, &q_low)
                });
                // Always pin outdated packages to the top so available updates are visible immediately!
                match sort_mode {
                    BrewSort::Size => items.sort_by(|a, b| {
                        b.outdated
                            .cmp(&a.outdated)
                            .then_with(|| b.bytes.cmp(&a.bytes))
                            .then_with(|| {
                                a.name
                                    .to_ascii_lowercase()
                                    .cmp(&b.name.to_ascii_lowercase())
                            })
                    }),
                    BrewSort::Name => items.sort_by(|a, b| {
                        b.outdated.cmp(&a.outdated).then_with(|| {
                            a.name
                                .to_ascii_lowercase()
                                .cmp(&b.name.to_ascii_lowercase())
                        })
                    }),
                }
                if selected_key
                    .as_ref()
                    .is_none_or(|k| !items.iter().any(|p| pkg_key(p.kind, &p.name) == *k))
                {
                    selected_key = items.first().map(|p| pkg_key(p.kind, &p.name));
                }
                let outdated_in_view = items.iter().filter(|p| p.outdated).count();
                let show_sections = outdated_in_view > 0 && pkg_filter != BrewPkgFilter::Outdated;
                let mut rendered_rest_hdr = false;

                for (i, pkg) in items.iter().enumerate() {
                    if show_sections && i == 0 {
                        let is_upgrading_all = matches!(active_op, Some(BrewOp::UpgradeAll));
                        let hdr_txt = match (lang, is_upgrading_all) {
                            (Lang::Zh, true) => format!("正在升级 ({outdated_in_view})"),
                            (Lang::En, true) => format!("UPDATING ({outdated_in_view})"),
                            (Lang::Zh, false) => format!("可更新 ({outdated_in_view})"),
                            (Lang::En, false) => format!("UPDATES ({outdated_in_view})"),
                        };
                        virtual_items.push((
                            row_y,
                            22.0,
                            BrewVirtualRow::SectionHeader {
                                title: hdr_txt,
                                accent: true,
                            },
                        ));
                        row_y += 22.0;
                    } else if show_sections && !pkg.outdated && !rendered_rest_hdr {
                        rendered_rest_hdr = true;
                        let rest_n = items.len().saturating_sub(outdated_in_view);
                        let hdr_txt = match lang {
                            Lang::Zh => format!("其他已安装 ({rest_n})"),
                            Lang::En => format!("INSTALLED ({rest_n})"),
                        };
                        virtual_items.push((
                            row_y + 4.0,
                            22.0,
                            BrewVirtualRow::SectionHeader {
                                title: hdr_txt,
                                accent: false,
                            },
                        ));
                        row_y += 26.0;
                    }

                    let key = pkg_key(pkg.kind, &pkg.name);
                    let is_sel = selected_key.as_deref() == Some(key.as_str());
                    list_keys.push(key);
                    let (badge, badge_tone) = if let Some(live) = brew_pkg_live_badge(
                        active_op.as_ref(),
                        progress_opt.as_ref(),
                        pkg.kind,
                        &pkg.name,
                        pkg.outdated,
                        lang,
                    ) {
                        live
                    } else if pkg.outdated {
                        (lang.pick("可更新", "Update"), BrewBadgeTone::OutdatedAmber)
                    } else if pkg.bytes > 0 {
                        (
                            if pkg.kind == BrewKind::Cask {
                                "Cask"
                            } else {
                                "Formula"
                            },
                            BrewBadgeTone::Neutral,
                        )
                    } else {
                        (pkg.kind.label(), BrewBadgeTone::Neutral)
                    };
                    let sub = if pkg.outdated {
                        format!(
                            "{} → {} · {}",
                            pkg.installed_version,
                            pkg.latest_version,
                            format_file_size(pkg.bytes)
                        )
                    } else if pkg.bytes > 0 {
                        format!(
                            "{} · {}",
                            pkg.installed_version,
                            format_file_size(pkg.bytes)
                        )
                    } else {
                        pkg.installed_version.clone()
                    };
                    virtual_items.push((
                        row_y,
                        row_h,
                        BrewVirtualRow::Row {
                            tag: i as isize,
                            title: pkg.display_name.clone(),
                            sub,
                            badge: badge.to_string(),
                            badge_tone,
                            kind: pkg.kind,
                            icon_path: pkg.app_path.clone(),
                            selected: is_sel,
                        },
                    ));
                    row_y += row_h + 4.0;
                }
                if items.is_empty() {
                    let msg = if pkg_filter == BrewPkgFilter::Outdated {
                        lang.pick(
                            "所有 Homebrew 包均为最新版本",
                            "All Homebrew packages are up to date",
                        )
                    } else {
                        lang.pick("没有匹配的已安装包", "No matching installed packages")
                    };
                    let lbl =
                        make_colored_label(msg, 12.5, false, &NSColor::secondaryLabelColor(), mtm);
                    lbl.setAlignment(NSTextAlignment::Center);
                    lbl.setFrame(CGRect::new(
                        CGPoint::new(16.0, 60.0),
                        CGSize::new(left_w - 32.0, 20.0),
                    ));
                    lbl.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
                    list_doc.addSubview(&lbl);
                }
            }
            BrewSubTab::Discover => {
                let items: Vec<&BrewCatalogItem> = discover_results
                    .iter()
                    .filter(|c| match disc_filter {
                        BrewDiscoverFilter::All => true,
                        BrewDiscoverFilter::Formula => c.kind == BrewKind::Formula,
                        BrewDiscoverFilter::Cask => c.kind == BrewKind::Cask,
                        BrewDiscoverFilter::NotInstalled => !c.install_state.is_any_installed(),
                    })
                    .collect();
                if selected_key
                    .as_ref()
                    .is_none_or(|k| !items.iter().any(|c| pkg_key(c.kind, &c.name) == *k))
                {
                    selected_key = items.first().map(|c| pkg_key(c.kind, &c.name));
                }
                for (i, item) in items.iter().enumerate() {
                    let key = pkg_key(item.kind, &item.name);
                    let is_sel = selected_key.as_deref() == Some(key.as_str());
                    list_keys.push(key);
                    let item_outdated = matches!(
                        item.install_state,
                        BrewInstallState::BrewInstalled { outdated: true, .. }
                    );
                    let (badge, badge_tone) = if let Some(live) = brew_pkg_live_badge(
                        active_op.as_ref(),
                        progress_opt.as_ref(),
                        item.kind,
                        &item.name,
                        item_outdated,
                        lang,
                    ) {
                        live
                    } else {
                        match &item.install_state {
                            BrewInstallState::BrewInstalled { outdated: true, .. } => {
                                (lang.pick("可更新", "Update"), BrewBadgeTone::OutdatedAmber)
                            }
                            BrewInstallState::BrewInstalled { .. } => {
                                (lang.pick("已安装", "Installed"), BrewBadgeTone::Neutral)
                            }
                            BrewInstallState::LocalApp(_) => {
                                (lang.pick("本机已装", "Local App"), BrewBadgeTone::Accent)
                            }
                            BrewInstallState::NotInstalled => {
                                (item.kind.label(), BrewBadgeTone::Neutral)
                            }
                        }
                    };
                    let sub = if item.version.is_empty() {
                        item.name.clone()
                    } else {
                        format!("{} · {}", item.name, item.version)
                    };
                    let icon_path = match &item.install_state {
                        BrewInstallState::LocalApp(p) => Some(p.clone()),
                        _ => item.app_path.clone(),
                    };
                    virtual_items.push((
                        row_y,
                        row_h,
                        BrewVirtualRow::Row {
                            tag: i as isize,
                            title: item.display_name.clone(),
                            sub,
                            badge: badge.to_string(),
                            badge_tone,
                            kind: item.kind,
                            icon_path,
                            selected: is_sel,
                        },
                    ));
                    row_y += row_h + 4.0;
                }
                if items.is_empty() {
                    let msg = if discover_searched {
                        lang.pick(
                            "未搜到匹配的 Formula 或 Cask",
                            "No matching Formula or Cask",
                        )
                    } else {
                        lang.pick(
                            "输入关键词搜索，或点下方热门直达：",
                            "Search above or try a popular package:",
                        )
                    };
                    let lbl = make_wrapped_label(
                        msg,
                        12.0,
                        true,
                        CGRect::new(CGPoint::new(18.0, 28.0), CGSize::new(left_w - 36.0, 34.0)),
                        mtm,
                    );
                    lbl.setAlignment(NSTextAlignment::Center);
                    lbl.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
                    list_doc.addSubview(&lbl);

                    let mut qx = 18.0;
                    let mut qy = 74.0;
                    for (qi, &q) in QUICK_QUERIES.iter().enumerate() {
                        let qw = measure_btn_w(q, 11.5, mtm) - 4.0;
                        if qx + qw > left_w - 18.0 {
                            qx = 18.0;
                            qy += 30.0;
                        }
                        let qb = MistCapsuleButton::new(
                            q,
                            CGRect::new(CGPoint::new(qx, qy), CGSize::new(qw, 24.0)),
                            CapsuleTone::SoftNeutral,
                            11.5,
                            qi as isize,
                            target,
                            objc2::sel!(hubBrewQuickQuery:),
                            mtm,
                        );
                        qb.set_enabled(!busy);
                        list_doc.addSubview(&qb);
                        qx += qw + 6.0;
                    }
                }
            }
            BrewSubTab::Services => {
                let items: Vec<&BrewService> = snapshot_opt
                    .as_ref()
                    .map(|s| {
                        s.services
                            .iter()
                            .filter(|sv| {
                                let ok = match svc_filter {
                                    BrewServiceFilter::All => true,
                                    BrewServiceFilter::Running => {
                                        sv.status == BrewServiceStatus::Running
                                    }
                                    BrewServiceFilter::Stopped => {
                                        sv.status != BrewServiceStatus::Running
                                    }
                                };
                                ok && svc_matches(sv, &q_low)
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                if selected_key
                    .as_ref()
                    .is_none_or(|k| !items.iter().any(|sv| svc_key(&sv.name) == *k))
                {
                    selected_key = items.first().map(|sv| svc_key(&sv.name));
                }
                for (i, svc) in items.iter().enumerate() {
                    let key = svc_key(&svc.name);
                    let is_sel = selected_key.as_deref() == Some(key.as_str());
                    list_keys.push(key);
                    let (badge, badge_tone) = match svc.status {
                        BrewServiceStatus::Running => {
                            (lang.pick("运行中", "Running"), BrewBadgeTone::Accent)
                        }
                        BrewServiceStatus::Error => {
                            (lang.pick("异常", "Error"), BrewBadgeTone::OutdatedAmber)
                        }
                        _ => (lang.pick("已停止", "Stopped"), BrewBadgeTone::Neutral),
                    };
                    let sub = svc
                        .pid
                        .map(|pid| format!("PID {pid} · {}", svc.service_name))
                        .unwrap_or_else(|| svc.service_name.clone());
                    virtual_items.push((
                        row_y,
                        row_h,
                        BrewVirtualRow::Row {
                            tag: i as isize,
                            title: svc.name.clone(),
                            sub,
                            badge: badge.to_string(),
                            badge_tone,
                            kind: BrewKind::Formula,
                            icon_path: None,
                            selected: is_sel,
                        },
                    ));
                    row_y += row_h + 4.0;
                }
                if items.is_empty() {
                    let lbl = make_colored_label(
                        lang.pick(
                            "未发现可管理的 Homebrew 后台服务",
                            "No Homebrew services found",
                        ),
                        12.5,
                        false,
                        &NSColor::secondaryLabelColor(),
                        mtm,
                    );
                    lbl.setAlignment(NSTextAlignment::Center);
                    lbl.setFrame(CGRect::new(
                        CGPoint::new(16.0, 60.0),
                        CGSize::new(left_w - 32.0, 20.0),
                    ));
                    lbl.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
                    list_doc.addSubview(&lbl);
                }
            }
        }

        let content_h = row_y + 8.0;
        let doc_h = content_h.max(body_h - 12.0);
        list_doc.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(left_w, doc_h)));
        list_scroll.setDocumentView(Some(&list_doc));
        let saved_scroll = self.ivars().brew.borrow().list_scroll_y;
        if saved_scroll > 0.5 && doc_h > body_h - 12.0 {
            let max_y = (doc_h - (body_h - 12.0)).max(0.0);
            list_scroll
                .contentView()
                .scrollToPoint(CGPoint::new(0.0, saved_scroll.min(max_y)));
            list_scroll.reflectScrolledClipView(&list_scroll.contentView());
        }
        left_card.addSubview(&list_scroll);

        let mut vlist = if !virtual_items.is_empty() {
            let mut vl = VirtualList::attach(
                list_scroll.clone(),
                list_doc.clone(),
                virtual_items,
                content_h,
                left_w,
                target,
                objc2::sel!(hubBrewListScrolled:),
            );
            vl.sync_visible(|item, y, h, w| build_brew_virtual_row(item, y, h, w, target, mtm));
            Some(vl)
        } else {
            None
        };

        {
            let mut st = self.ivars().brew.borrow_mut();
            st.selected_key = selected_key.clone();
            st.list_keys = list_keys;
            st.list_scroll_view = Some(list_scroll);
            st.virtual_list = vlist.take();
        }

        // Right Detail Pane
        let detail_target: Option<BrewDetailTarget<'_>> =
            selected_key.as_deref().and_then(|sel| match tab {
                BrewSubTab::Installed => snapshot_opt
                    .as_ref()?
                    .packages
                    .iter()
                    .find(|p| pkg_key(p.kind, &p.name) == sel)
                    .map(BrewDetailTarget::Package),
                BrewSubTab::Discover => discover_results
                    .iter()
                    .find(|c| pkg_key(c.kind, &c.name) == sel)
                    .map(|item| {
                        let installed_pkg = snapshot_opt.as_ref().and_then(|s| {
                            s.packages.iter().find(|p| {
                                p.kind == item.kind
                                    && (p.name.eq_ignore_ascii_case(&item.name)
                                        || p.full_name.eq_ignore_ascii_case(&item.full_name))
                            })
                        });
                        BrewDetailTarget::Catalog {
                            item,
                            installed_pkg,
                        }
                    }),
                BrewSubTab::Services => snapshot_opt
                    .as_ref()?
                    .services
                    .iter()
                    .find(|sv| svc_key(&sv.name) == sel)
                    .map(BrewDetailTarget::Service),
            });

        let detail_refs =
            self.render_brew_detail(&right_card, right_w, body_h, detail_target, busy, mtm);
        self.ivars().brew.borrow_mut().split_layout = Some(SplitLayoutRefs {
            left_card,
            right_card,
            detail_scroll: detail_refs.as_ref().map(|r| r.0.clone()),
            detail_doc: detail_refs.as_ref().map(|r| r.1.clone()),
            detail_doc_min_h: detail_refs.as_ref().map_or(0.0, |r| r.2),
        });
    }

    fn render_brew_detail(
        &self,
        card: &MistCardView,
        w: f64,
        h: f64,
        target_opt: Option<BrewDetailTarget<'_>>,
        busy: bool,
        mtm: MainThreadMarker,
    ) -> Option<(Retained<NSScrollView>, Retained<MistFlippedView>, f64)> {
        let lang = self.ivars().lang.get();
        let target: &AnyObject = self;
        let home = user_home();

        {
            let mut st = self.ivars().brew.borrow_mut();
            st.uninstall_target = None;
            st.mode_menu_anchor = None;
            st.residual_paths_in_view.clear();
        }

        let Some(detail) = target_opt else {
            let empty = make_colored_label(
                lang.pick(
                    "在左侧选择一项查看详情与操作",
                    "Select an item on the left to inspect",
                ),
                13.0,
                false,
                &NSColor::tertiaryLabelColor(),
                mtm,
            );
            empty.setAlignment(NSTextAlignment::Center);
            empty.setFrame(CGRect::new(
                CGPoint::new(20.0, (h - 20.0) * 0.5),
                CGSize::new(w - 40.0, 20.0),
            ));
            empty.setAutoresizingMask(
                NSAutoresizingMaskOptions::ViewWidthSizable
                    | NSAutoresizingMaskOptions::ViewMinYMargin
                    | NSAutoresizingMaskOptions::ViewMaxYMargin,
            );
            card.addSubview(&empty);
            return None;
        };

        let footer_h = 56.0;
        let scroll_h = (h - footer_h).max(160.0);
        let scroll = NSScrollView::initWithFrame(
            NSScrollView::alloc(mtm),
            CGRect::new(CGPoint::ZERO, CGSize::new(w, scroll_h)),
        );
        scroll.setDrawsBackground(false);
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setScrollerStyle(NSScrollerStyle::Overlay);
        scroll.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );

        let doc = MistFlippedView::new(CGRect::new(CGPoint::ZERO, CGSize::new(w, scroll_h)), mtm);
        let pad = 20.0;
        let inner_w = w - pad * 2.0;
        let mut y = 18.0;

        let mut bar_actions: Vec<(String, CapsuleTone, BrewActionItem)> = Vec::new();
        let mut uninstall_target: Option<BrewUninstallTarget> = None;
        let mut bar_summary: String;
        let mut bar_summary_warn = false;
        let mut pin_overflow: Option<(String, BrewActionItem)> = None;
        let mut meta_rows: Vec<(String, String)> = Vec::new();
        let mut homepage = String::new();
        let mut reveal_path: Option<PathBuf> = None;
        let copy_cmd: String;
        let mut caveats = String::new();
        let mut desc = String::new();
        let (active_op, progress_opt) = {
            let st = self.ivars().brew.borrow();
            (st.active_op.clone(), st.progress.clone())
        };

        type DetailHeader<'a> = (
            String,
            String,
            Vec<(&'a str, BrewBadgeTone)>,
            Option<PathBuf>,
            &'a str,
        );
        let (title, subtitle, pills, icon_path, icon_sym): DetailHeader<'_> = match detail {
            BrewDetailTarget::Package(pkg) => {
                desc = pkg.desc.clone();
                homepage = pkg.homepage.clone();
                reveal_path = pkg.app_path.clone();
                caveats = pkg.caveats.clone();
                let flag = if pkg.kind == BrewKind::Cask {
                    "--cask"
                } else {
                    "--formula"
                };
                copy_cmd = if pkg.outdated {
                    format!("brew upgrade {flag} {}", pkg.name)
                } else {
                    format!("brew info {flag} {}", pkg.name)
                };
                if pkg.outdated {
                    bar_actions.push((
                        lang.pick("立即升级", "Upgrade").to_string(),
                        CapsuleTone::UpdateAmber,
                        BrewActionItem::Upgrade {
                            name: pkg.name.clone(),
                            kind: pkg.kind,
                        },
                    ));
                }
                if pkg.kind == BrewKind::Formula {
                    if pkg.pinned {
                        pin_overflow = Some((
                            lang.pick("取消固定版本", "Unpin Version").to_string(),
                            BrewActionItem::Unpin {
                                name: pkg.name.clone(),
                            },
                        ));
                    } else {
                        pin_overflow = Some((
                            lang.pick("固定当前版本", "Pin Version").to_string(),
                            BrewActionItem::Pin {
                                name: pkg.name.clone(),
                            },
                        ));
                    }
                }
                uninstall_target = Some(BrewUninstallTarget {
                    name: pkg.name.clone(),
                    display_name: pkg.display_name.clone(),
                    kind: pkg.kind,
                    used_by: pkg.used_by.clone(),
                    bytes: pkg.bytes,
                    app_path: pkg.app_path.clone(),
                });

                if !pkg.used_by.is_empty() {
                    bar_summary_warn = true;
                    let deps = if pkg.used_by.len() <= 2 {
                        pkg.used_by.join("、")
                    } else {
                        format!(
                            "{} 等 {} 项",
                            pkg.used_by[..2].join("、"),
                            pkg.used_by.len()
                        )
                    };
                    bar_summary = match lang {
                        Lang::Zh => {
                            format!("被 {deps} 依赖 · 占用 {}", format_file_size(pkg.bytes))
                        }
                        Lang::En => format!("Required by {deps} · {}", format_file_size(pkg.bytes)),
                    };
                } else if pkg.bytes > 0 {
                    bar_summary = match lang {
                        Lang::Zh => {
                            format!(
                                "Homebrew {} · 占用 {}",
                                pkg.kind.label(),
                                format_file_size(pkg.bytes)
                            )
                        }
                        Lang::En => {
                            format!(
                                "Homebrew {} · {}",
                                pkg.kind.label(),
                                format_file_size(pkg.bytes)
                            )
                        }
                    };
                } else {
                    bar_summary = format!("Homebrew {}", pkg.kind.label());
                }

                meta_rows.push((
                    lang.pick("当前版本", "Installed").into(),
                    pkg.installed_version.clone(),
                ));
                if pkg.outdated {
                    meta_rows.push((
                        lang.pick("最新版本", "Latest").into(),
                        pkg.latest_version.clone(),
                    ));
                }
                meta_rows.push((lang.pick("类型", "Kind").into(), pkg.kind.label().into()));
                if !pkg.tap.is_empty() {
                    meta_rows.push((lang.pick("来源仓库", "Tap").into(), pkg.tap.clone()));
                }
                if pkg.bytes > 0 {
                    meta_rows.push((
                        lang.pick("占用空间", "Disk Size").into(),
                        format_file_size(pkg.bytes),
                    ));
                }
                if let Some(ref p) = pkg.app_path {
                    meta_rows.push((
                        lang.pick("应用路径", "App Path").into(),
                        p.display().to_string(),
                    ));
                }
                if !pkg.dependencies.is_empty() {
                    meta_rows.push((
                        lang.pick("依赖项", "Dependencies").into(),
                        pkg.dependencies.join(", "),
                    ));
                }
                if !pkg.used_by.is_empty() {
                    meta_rows.push((
                        lang.pick("被以下依赖", "Required By").into(),
                        pkg.used_by.join(", "),
                    ));
                }
                if !pkg.homepage.is_empty() {
                    meta_rows.push((
                        lang.pick("官方网站", "Homepage").into(),
                        pkg.homepage.clone(),
                    ));
                }

                let mut ps = vec![(pkg.kind.label(), BrewBadgeTone::Neutral)];
                if let Some(live) = brew_pkg_live_badge(
                    active_op.as_ref(),
                    progress_opt.as_ref(),
                    pkg.kind,
                    &pkg.name,
                    pkg.outdated,
                    lang,
                ) {
                    ps.push(live);
                } else if pkg.outdated {
                    ps.push((
                        lang.pick("可更新", "Outdated"),
                        BrewBadgeTone::OutdatedAmber,
                    ));
                }
                if pkg.pinned {
                    ps.push((lang.pick("已固定", "Pinned"), BrewBadgeTone::Neutral));
                }
                if pkg.is_orphan {
                    ps.push((lang.pick("孤立依赖", "Orphan"), BrewBadgeTone::Neutral));
                }
                (
                    pkg.display_name.clone(),
                    format!("{} · {}", pkg.name, pkg.tap),
                    ps,
                    pkg.app_path.clone(),
                    if pkg.kind == BrewKind::Cask {
                        "shippingbox"
                    } else {
                        "terminal"
                    },
                )
            }
            BrewDetailTarget::Catalog {
                item,
                installed_pkg,
            } => {
                desc = item.desc.clone();
                homepage = item.homepage.clone();
                caveats = item.caveats.clone();
                let flag = if item.kind == BrewKind::Cask {
                    "--cask"
                } else {
                    "--formula"
                };
                copy_cmd = format!("brew install {flag} {}", item.name);
                match &item.install_state {
                    BrewInstallState::BrewInstalled { outdated, .. } => {
                        reveal_path = installed_pkg
                            .and_then(|p| p.app_path.clone())
                            .or_else(|| item.app_path.clone());
                        if *outdated {
                            bar_actions.push((
                                lang.pick("立即升级", "Upgrade").to_string(),
                                CapsuleTone::UpdateAmber,
                                BrewActionItem::Upgrade {
                                    name: item.name.clone(),
                                    kind: item.kind,
                                },
                            ));
                        }
                        let bytes = installed_pkg.map_or(0, |p| p.bytes);
                        uninstall_target = Some(BrewUninstallTarget {
                            name: item.name.clone(),
                            display_name: item.display_name.clone(),
                            kind: item.kind,
                            used_by: installed_pkg.map(|p| p.used_by.clone()).unwrap_or_default(),
                            bytes,
                            app_path: reveal_path.clone(),
                        });
                        bar_summary = if bytes > 0 {
                            match lang {
                                Lang::Zh => format!(
                                    "Homebrew {} · 占用 {}",
                                    item.kind.label(),
                                    format_file_size(bytes)
                                ),
                                Lang::En => {
                                    format!(
                                        "Homebrew {} · {}",
                                        item.kind.label(),
                                        format_file_size(bytes)
                                    )
                                }
                            }
                        } else {
                            lang.pick("已通过 Homebrew 安装", "Installed via Homebrew")
                                .to_string()
                        };
                    }
                    BrewInstallState::LocalApp(p) => {
                        reveal_path = Some(p.clone());
                        bar_summary = lang
                            .pick(
                                "本机已安装（非 Homebrew 管理）",
                                "Installed locally outside Homebrew",
                            )
                            .to_string();
                        bar_actions.push((
                            lang.pick("改由 Homebrew 安装", "Install via Homebrew")
                                .to_string(),
                            CapsuleTone::SoftAccent,
                            BrewActionItem::Install {
                                name: item.name.clone(),
                                kind: item.kind,
                                local_app_path: Some(p.clone()),
                            },
                        ));
                    }
                    BrewInstallState::NotInstalled => {
                        bar_summary = format!(
                            "{} · {}",
                            lang.pick("尚未安装", "Not installed"),
                            item.kind.label()
                        );
                        bar_actions.push((
                            lang.pick("安装", "Install").to_string(),
                            CapsuleTone::PrimaryAccent,
                            BrewActionItem::Install {
                                name: item.name.clone(),
                                kind: item.kind,
                                local_app_path: None,
                            },
                        ));
                    }
                }

                if !item.version.is_empty() {
                    meta_rows.push((lang.pick("版本", "Version").into(), item.version.clone()));
                }
                let kind_str = if item.kind == BrewKind::Cask && item.auto_updates {
                    lang.pick(
                        "Cask · 桌面应用（自动更新）",
                        "Cask · Desktop App (auto-updates)",
                    )
                } else if item.kind == BrewKind::Cask {
                    lang.pick("Cask · 桌面应用", "Cask · Desktop App")
                } else {
                    lang.pick("Formula · 命令行/开发库", "Formula · CLI / Library")
                };
                meta_rows.push((lang.pick("类型", "Kind").into(), kind_str.into()));
                if !item.tap.is_empty() {
                    meta_rows.push((lang.pick("来源仓库", "Tap").into(), item.tap.clone()));
                }
                let status_str = match &item.install_state {
                    BrewInstallState::BrewInstalled {
                        installed_version,
                        outdated: true,
                    } => format!(
                        "{} ({installed_version})",
                        lang.pick("已安装 · 有可用更新", "Installed · Update available")
                    ),
                    BrewInstallState::BrewInstalled {
                        installed_version, ..
                    } => format!(
                        "{} ({installed_version})",
                        lang.pick("已通过 Homebrew 安装", "Installed via Homebrew")
                    ),
                    BrewInstallState::LocalApp(_) => lang
                        .pick(
                            "本机已安装（非 Homebrew 管理）",
                            "Installed locally (outside Homebrew)",
                        )
                        .to_string(),
                    BrewInstallState::NotInstalled => {
                        lang.pick("尚未安装", "Not Installed").to_string()
                    }
                };
                meta_rows.push((lang.pick("安装状态", "Status").into(), status_str));
                if let Some(ref p) = reveal_path {
                    meta_rows.push((
                        lang.pick("应用路径", "App Path").into(),
                        p.display().to_string(),
                    ));
                }
                if !item.homepage.is_empty() {
                    meta_rows.push((
                        lang.pick("官方网站", "Homepage").into(),
                        item.homepage.clone(),
                    ));
                }

                let mut ps = vec![(item.kind.label(), BrewBadgeTone::Neutral)];
                let item_outdated = matches!(
                    item.install_state,
                    BrewInstallState::BrewInstalled { outdated: true, .. }
                );
                if let Some(live) = brew_pkg_live_badge(
                    active_op.as_ref(),
                    progress_opt.as_ref(),
                    item.kind,
                    &item.name,
                    item_outdated,
                    lang,
                ) {
                    ps.push(live);
                } else {
                    match &item.install_state {
                        BrewInstallState::BrewInstalled { outdated: true, .. } => {
                            ps.push((
                                lang.pick("可更新", "Outdated"),
                                BrewBadgeTone::OutdatedAmber,
                            ));
                        }
                        BrewInstallState::BrewInstalled { .. } => {
                            ps.push((lang.pick("已安装", "Installed"), BrewBadgeTone::Accent));
                        }
                        BrewInstallState::LocalApp(_) => {
                            ps.push((lang.pick("本机已装", "Local App"), BrewBadgeTone::Accent));
                        }
                        BrewInstallState::NotInstalled => {}
                    }
                }
                (
                    item.display_name.clone(),
                    format!("{} · {}", item.name, item.tap),
                    ps,
                    reveal_path.clone(),
                    if item.kind == BrewKind::Cask {
                        "shippingbox"
                    } else {
                        "terminal"
                    },
                )
            }
            BrewDetailTarget::Service(svc) => {
                copy_cmd = if svc.status == BrewServiceStatus::Running {
                    format!("brew services restart {}", svc.name)
                } else {
                    format!("brew services start {}", svc.name)
                };
                if svc.status == BrewServiceStatus::Running {
                    bar_summary = match svc.pid {
                        Some(pid) => match lang {
                            Lang::Zh => format!("后台服务运行中 · PID {pid}"),
                            Lang::En => format!("Service running · PID {pid}"),
                        },
                        None => lang.pick("后台服务运行中", "Service running").to_string(),
                    };
                    bar_actions.push((
                        lang.pick("停止服务", "Stop").to_string(),
                        CapsuleTone::SoftNeutral,
                        BrewActionItem::Service {
                            name: svc.name.clone(),
                            action: BrewServiceAction::Stop,
                        },
                    ));
                    bar_actions.push((
                        lang.pick("重启服务", "Restart").to_string(),
                        CapsuleTone::PrimaryAccent,
                        BrewActionItem::Service {
                            name: svc.name.clone(),
                            action: BrewServiceAction::Restart,
                        },
                    ));
                } else {
                    bar_summary = if svc.status == BrewServiceStatus::Error {
                        bar_summary_warn = true;
                        lang.pick("服务状态异常", "Service error").to_string()
                    } else {
                        lang.pick("服务已停止", "Service stopped").to_string()
                    };
                    bar_actions.push((
                        lang.pick("启动服务", "Start").to_string(),
                        CapsuleTone::PrimaryAccent,
                        BrewActionItem::Service {
                            name: svc.name.clone(),
                            action: BrewServiceAction::Start,
                        },
                    ));
                }
                meta_rows.push((
                    lang.pick("服务标识", "Service").into(),
                    svc.service_name.clone(),
                ));
                if let Some(pid) = svc.pid {
                    meta_rows.push(("PID".into(), pid.to_string()));
                }
                if let Some(ref u) = svc.user {
                    meta_rows.push((lang.pick("运行用户", "User").into(), u.clone()));
                }
                if let Some(ref f) = svc.file {
                    meta_rows.push((lang.pick("配置文件", "Plist").into(), f.clone()));
                }
                if let Some(ref cmd) = svc.command {
                    meta_rows.push((lang.pick("启动命令", "Command").into(), cmd.clone()));
                }
                if let Some(ref log) = svc.log_path {
                    meta_rows.push((lang.pick("日志路径", "Log Path").into(), log.clone()));
                }
                let ps = vec![(
                    match svc.status {
                        BrewServiceStatus::Running => lang.pick("运行中", "Running"),
                        BrewServiceStatus::Error => lang.pick("异常", "Error"),
                        _ => lang.pick("已停止", "Stopped"),
                    },
                    match svc.status {
                        BrewServiceStatus::Running => BrewBadgeTone::Accent,
                        BrewServiceStatus::Error => BrewBadgeTone::OutdatedAmber,
                        _ => BrewBadgeTone::Neutral,
                    },
                )];
                (
                    svc.name.clone(),
                    svc.service_name.clone(),
                    ps,
                    None,
                    "bolt.horizontal.circle",
                )
            }
        };

        // Trigger lazy background bound-residual scan for installed Cask desktop apps
        if let Some(ref ut) = uninstall_target
            && ut.kind == BrewKind::Cask
            && let Some(ref app_p) = ut.app_path
        {
            self.ensure_brew_cask_residuals(app_p);
        }

        // Unified Detail Header (exact parity with App Uninstaller: 48×48 icon + top-right Reveal / `···`)
        let icon_iv = NSImageView::initWithFrame(
            NSImageView::alloc(mtm),
            CGRect::new(CGPoint::new(pad, y), CGSize::new(48.0, 48.0)),
        );
        icon_iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        if let Some(ref p) = icon_path
            && let Some(img) = resolve_app_icon(&format!("brew-det:{title}"), Some(p))
        {
            icon_iv.setImage(Some(&img));
        } else if let Some(sym) = sf_symbol(icon_sym, 28.0, false) {
            icon_iv.setImage(Some(&sym));
            icon_iv.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
        }
        doc.addSubview(&icon_iv);

        // Top-right lightweight utility controls (`在访达中显示` + `···`)
        let mut hrx = w - pad;
        let more_show_home = !homepage.is_empty();
        let has_more = pin_overflow.is_some() || more_show_home || !copy_cmd.is_empty();
        let detail_more_btn = if has_more {
            let mw = 26.0;
            hrx -= mw;
            let mbtn = make_symbol_button(
                "ellipsis.circle",
                lang.pick("更多操作（官网、复制命令、固定版本）", "More Actions"),
                CGRect::new(CGPoint::new(hrx, y + 8.0), CGSize::new(mw, 26.0)),
                0,
                None,
                target,
                objc2::sel!(hubBrewDetailMoreMenu:),
                mtm,
            );
            mbtn.setEnabled(!busy);
            mbtn.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
            doc.addSubview(&mbtn);
            hrx -= 6.0;
            Some(mbtn)
        } else {
            None
        };
        if reveal_path.is_some() {
            let rev_lbl = lang.pick("在访达中显示", "Reveal");
            let rev_w = measure_btn_w(rev_lbl, 11.5, mtm) - 4.0;
            hrx -= rev_w;
            let rev_btn = MistCapsuleButton::new(
                rev_lbl,
                CGRect::new(CGPoint::new(hrx, y + 8.0), CGSize::new(rev_w, 26.0)),
                CapsuleTone::SoftNeutral,
                11.5,
                0,
                target,
                objc2::sel!(hubBrewRevealPath:),
                mtm,
            );
            rev_btn.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
            doc.addSubview(&rev_btn);
            hrx -= 8.0;
        }

        let title_x = pad + 60.0;
        let hdr_avail = (hrx - title_x).max(120.0);
        let title_lbl = make_bold_title(&title, 17.5, mtm);
        title_lbl.sizeToFit();
        let tw = title_lbl.frame().size.width.ceil().min(hdr_avail);
        title_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        title_lbl.setFrame(CGRect::new(
            CGPoint::new(title_x, y + 2.0),
            CGSize::new(tw + 4.0, 22.0),
        ));
        doc.addSubview(&title_lbl);

        let mut px = title_x + tw + 8.0;
        for (ptxt, tone) in pills {
            let (pill, pw) = make_brew_status_pill(ptxt, tone, CGPoint::new(px, y + 3.5), mtm);
            if px + pw <= hrx {
                doc.addSubview(&pill);
                px += pw + 6.0;
            }
        }

        let sub_lbl =
            make_colored_label(&subtitle, 11.5, false, &NSColor::secondaryLabelColor(), mtm);
        sub_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        sub_lbl.setFrame(CGRect::new(
            CGPoint::new(title_x, y + 26.0),
            CGSize::new(hdr_avail, 16.0),
        ));
        sub_lbl.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        doc.addSubview(&sub_lbl);
        y += 60.0;

        // Description
        if !desc.is_empty() {
            let dl = make_wrapped_label(
                &desc,
                12.5,
                false,
                CGRect::new(CGPoint::new(pad, y), CGSize::new(inner_w, 80.0)),
                mtm,
            );
            let dh = dl
                .sizeThatFits(CGSize::new(inner_w, 120.0))
                .height
                .ceil()
                .max(18.0);
            dl.setFrame(CGRect::new(CGPoint::new(pad, y), CGSize::new(inner_w, dh)));
            dl.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
            doc.addSubview(&dl);
            y += dh + 14.0;
        }

        // Structured Metadata Table
        if !meta_rows.is_empty() {
            let row_h = 32.0;
            let tbl_h = (meta_rows.len() as f64) * row_h + 4.0;
            let tbl = MistCardView::new(
                CGRect::new(CGPoint::new(pad, y), CGSize::new(inner_w, tbl_h)),
                SurfaceStyle::CardFooterInset,
                false,
                mtm,
            );
            tbl.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
            for (i, (k, v)) in meta_rows.iter().enumerate() {
                let ry = 2.0 + (i as f64) * row_h;
                let kl = make_colored_label(k, 12.0, false, &NSColor::secondaryLabelColor(), mtm);
                kl.setFrame(CGRect::new(
                    CGPoint::new(14.0, ry + 7.5),
                    CGSize::new(96.0, 17.0),
                ));
                tbl.addSubview(&kl);

                let vl = make_colored_label(v, 12.0, false, &NSColor::labelColor(), mtm);
                vl.setAlignment(NSTextAlignment::Right);
                vl.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
                vl.setFrame(CGRect::new(
                    CGPoint::new(114.0, ry + 7.5),
                    CGSize::new((inner_w - 128.0).max(80.0), 17.0),
                ));
                vl.setToolTip(Some(&NSString::from_str(v)));
                vl.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
                tbl.addSubview(&vl);

                if i + 1 < meta_rows.len() {
                    let sep = MistCardView::new(
                        CGRect::new(
                            CGPoint::new(14.0, ry + row_h - 1.0),
                            CGSize::new(inner_w - 28.0, 1.0),
                        ),
                        SurfaceStyle::Hairline,
                        false,
                        mtm,
                    );
                    sep.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
                    tbl.addSubview(&sep);
                }
            }
            doc.addSubview(&tbl);
            y += tbl_h + 16.0;
        }

        // Unified Bound Residual Data Section for Installed Homebrew Casks (identical grammar to App Uninstaller!)
        let mut cask_res_count = 0usize;
        let mut cask_res_bytes = 0u64;
        let mut res_paths_in_view = Vec::new();
        if let Some(ref ut) = uninstall_target
            && ut.kind == BrewKind::Cask
            && let Some(ref app_p) = ut.app_path
        {
            let cache_state = self
                .ivars()
                .brew
                .borrow()
                .cask_residuals
                .get(app_p)
                .cloned();
            let chosen_set = self
                .ivars()
                .brew
                .borrow()
                .selected_residuals
                .get(app_p)
                .cloned()
                .unwrap_or_default();

            match cache_state {
                Some(CaskResidualCache::Loading) | None => {
                    let sec_lbl = make_colored_label(
                        lang.pick("绑定关联数据与残留", "BOUND DATA & LEFTOVERS"),
                        11.0,
                        true,
                        &NSColor::secondaryLabelColor(),
                        mtm,
                    );
                    sec_lbl.setFrame(CGRect::new(
                        CGPoint::new(pad, y),
                        CGSize::new(inner_w, 15.0),
                    ));
                    doc.addSubview(&sec_lbl);
                    y += 20.0;

                    let wait_lbl = make_colored_label(
                        lang.pick(
                            "正在检测该 Cask 在 ~/Library 下的关联配置与缓存…",
                            "Inspecting bound ~/Library leftovers for this Cask…",
                        ),
                        12.0,
                        false,
                        &NSColor::tertiaryLabelColor(),
                        mtm,
                    );
                    wait_lbl.setFrame(CGRect::new(
                        CGPoint::new(pad, y),
                        CGSize::new(inner_w, 18.0),
                    ));
                    doc.addSubview(&wait_lbl);
                    y += 30.0;
                }
                Some(CaskResidualCache::Ready(Some(ref entry))) => {
                    let out = render_residual_section(
                        &doc,
                        entry,
                        &chosen_set,
                        &home,
                        pad,
                        w,
                        y,
                        busy,
                        lang,
                        target,
                        ResidualSectionSelectors {
                            toggle_all: objc2::sel!(hubBrewToggleAllRes:),
                            toggle_one: objc2::sel!(hubBrewToggleRes:),
                            reveal_one: objc2::sel!(hubBrewRevealRes:),
                        },
                        mtm,
                    );
                    y = out.next_y;
                    cask_res_count = out.selected_count;
                    cask_res_bytes = out.selected_bytes;
                    res_paths_in_view = out.paths_in_view;
                }
                Some(CaskResidualCache::Ready(None)) => {}
            }
        }

        // Caveats
        if !caveats.is_empty() {
            let cv_title = make_bold_title(lang.pick("使用提示", "Caveats"), 12.5, mtm);
            cv_title.setFrame(CGRect::new(
                CGPoint::new(pad, y),
                CGSize::new(inner_w, 17.0),
            ));
            doc.addSubview(&cv_title);
            y += 22.0;

            let cv_lbl = make_mono_wrapped_label(
                &caveats,
                11.0,
                CGRect::new(
                    CGPoint::new(pad + 12.0, y + 10.0),
                    CGSize::new(inner_w - 24.0, 300.0),
                ),
                mtm,
            );
            let ch = cv_lbl
                .sizeThatFits(CGSize::new(inner_w - 24.0, 600.0))
                .height
                .ceil()
                .max(24.0);
            let cv_box = MistCardView::new(
                CGRect::new(CGPoint::new(pad, y), CGSize::new(inner_w, ch + 20.0)),
                SurfaceStyle::CardFooterInset,
                false,
                mtm,
            );
            cv_box.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
            cv_lbl.setFrame(CGRect::new(
                CGPoint::new(12.0, 10.0),
                CGSize::new(inner_w - 24.0, ch),
            ));
            cv_lbl.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
            cv_box.addSubview(&cv_lbl);
            doc.addSubview(&cv_box);
            y += ch + 30.0;
        }

        let min_doc_h = y + 8.0;
        let total_h = min_doc_h.max(scroll_h);
        doc.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(w, total_h)));
        scroll.setDocumentView(Some(&doc));
        card.addSubview(&scroll);

        // Unified 56pt Pinned Bottom Action Bar wrapped in bottom-anchored container for 120Hz live resize
        let footer_bar = MistFlippedView::new(
            CGRect::new(CGPoint::new(0.0, scroll_h), CGSize::new(w, footer_h)),
            mtm,
        );
        footer_bar.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewMinYMargin,
        );
        let bar_sep = MistCardView::new(
            CGRect::new(CGPoint::ZERO, CGSize::new(w, 1.0)),
            SurfaceStyle::Hairline,
            false,
            mtm,
        );
        bar_sep.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        footer_bar.addSubview(&bar_sep);

        let remove_mode = self.ivars().brew.borrow().remove_mode;
        let mut bx = w - pad;
        let mut mode_anchor: Option<Retained<MistSplitActionButton>> = None;

        if let Some(ref ut) = uninstall_target {
            if ut.kind == BrewKind::Cask && cask_res_count > 0 {
                let (act_label, act_tip) = match remove_mode {
                    RemoveMode::Trash => (
                        lang.pick("卸载并移至废纸篓", "Uninstall & Trash"),
                        lang.pick(
                            "卸载 Homebrew Cask 并将勾选残留移至废纸篓（可恢复）",
                            "Uninstall Cask & move selected leftovers to Trash",
                        ),
                    ),
                    RemoveMode::Permanent => (
                        lang.pick("卸载并彻底清理", "Uninstall & Delete"),
                        lang.pick(
                            "卸载 Homebrew Cask 并永久删除勾选残留（不可恢复）",
                            "Uninstall Cask & permanently delete leftovers",
                        ),
                    ),
                };
                let menu_tip = lang.pick(
                    "选择残留清理方式（废纸篓 / 彻底清理）",
                    "Choose leftover cleanup mode",
                );
                let split_w = (measure_btn_w(act_label, 12.0, mtm) + 28.0).max(146.0);
                bx -= split_w;
                let split_btn = MistSplitActionButton::new(
                    act_label,
                    act_tip,
                    menu_tip,
                    CGRect::new(CGPoint::new(bx, 13.0), CGSize::new(split_w, 30.0)),
                    12.0,
                    0,
                    target,
                    objc2::sel!(hubBrewUninstallExecute:),
                    objc2::sel!(hubBrewRemoveModeMenu:),
                    mtm,
                );
                split_btn.set_enabled(!busy);
                split_btn.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
                footer_bar.addSubview(&split_btn);
                mode_anchor = Some(split_btn);
                bx -= 8.0;

                let total_free = ut.bytes.saturating_add(cask_res_bytes);
                bar_summary = match lang {
                    Lang::Zh => format!(
                        "卸载 Cask + {cask_res_count} 项残留 · 释放 {}",
                        format_file_size(total_free)
                    ),
                    Lang::En => format!(
                        "Cask + {cask_res_count} leftover(s) · {} to free",
                        format_file_size(total_free)
                    ),
                };
                if remove_mode == RemoveMode::Permanent {
                    bar_summary.push_str(lang.pick("（彻底清理）", " (Permanent)"));
                }
            } else {
                let is_removing = matches!(
                    brew_pkg_live_badge(
                        active_op.as_ref(),
                        progress_opt.as_ref(),
                        ut.kind,
                        &ut.name,
                        false,
                        lang,
                    ),
                    Some((_, BrewBadgeTone::RemovingRed))
                );
                let u_lbl = if is_removing {
                    lang.pick("卸载中…", "Removing…")
                } else {
                    lang.pick("卸载", "Uninstall")
                };
                let uw = measure_btn_w(u_lbl, 12.5, mtm).max(78.0);
                bx -= uw;
                let u_btn = MistCapsuleButton::new(
                    u_lbl,
                    CGRect::new(CGPoint::new(bx, 13.0), CGSize::new(uw, 30.0)),
                    CapsuleTone::DestructiveRed,
                    12.5,
                    0,
                    target,
                    objc2::sel!(hubBrewUninstallExecute:),
                    mtm,
                );
                u_btn.set_enabled(!busy);
                u_btn.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
                footer_bar.addSubview(&u_btn);
                bx -= 8.0;
            }
        }

        // Remaining bar actions (Upgrade / Install / Start / Restart / Stop) right-aligned beside Uninstall
        let mut stored_actions = Vec::with_capacity(bar_actions.len());
        let action_count = bar_actions.len();
        for (rev_i, (label, tone, act)) in bar_actions.into_iter().rev().enumerate() {
            let idx = action_count - 1 - rev_i;
            let live_override = match &act {
                BrewActionItem::Upgrade { name, kind } => brew_pkg_live_badge(
                    active_op.as_ref(),
                    progress_opt.as_ref(),
                    *kind,
                    name,
                    true,
                    lang,
                ),
                BrewActionItem::Install { name, kind, .. } => brew_pkg_live_badge(
                    active_op.as_ref(),
                    progress_opt.as_ref(),
                    *kind,
                    name,
                    false,
                    lang,
                ),
                _ => None,
            };
            if let Some((live_txt, live_tone)) = live_override {
                let bw = measure_btn_w(live_txt, 12.5, mtm).max(86.0);
                bx -= bw;
                let frame = CGRect::new(CGPoint::new(bx, 13.0), CGSize::new(bw, 30.0));
                let btn = match live_tone {
                    BrewBadgeTone::UpdatingAmber => {
                        let b = MistCapsuleButton::new_progress(
                            live_txt,
                            Some(lang.pick("取消", "Cancel")),
                            0.35,
                            frame,
                            CapsuleTone::ProgressAmber,
                            12.5,
                            0,
                            target,
                            objc2::sel!(hubBrewCancel:),
                            mtm,
                        );
                        b.setToolTip(Some(&NSString::from_str(lang.pick(
                            "正在通过 Homebrew 升级此软件（点击取消）",
                            "Upgrading via Homebrew (Click to cancel)",
                        ))));
                        b
                    }
                    BrewBadgeTone::QueuedAmber => {
                        let b = MistCapsuleButton::new_progress(
                            live_txt,
                            Some(lang.pick("取消", "Cancel")),
                            0.0,
                            frame,
                            CapsuleTone::ProgressAmber,
                            12.5,
                            0,
                            target,
                            objc2::sel!(hubBrewCancel:),
                            mtm,
                        );
                        b.setToolTip(Some(&NSString::from_str(lang.pick(
                            "已加入本次批量升级队列，等待升级（点击取消）",
                            "Queued in batch upgrade (Click to cancel)",
                        ))));
                        b
                    }
                    BrewBadgeTone::DoneGreen => {
                        let b = MistCapsuleButton::new(
                            live_txt,
                            frame,
                            CapsuleTone::ConfirmedGreen,
                            12.5,
                            idx as isize,
                            target,
                            objc2::sel!(hubBrewDetailAction:),
                            mtm,
                        );
                        b.set_enabled(false);
                        b
                    }
                    BrewBadgeTone::InstallingBlue => {
                        let b = MistCapsuleButton::new_progress(
                            live_txt,
                            Some(lang.pick("取消", "Cancel")),
                            0.35,
                            frame,
                            CapsuleTone::ProgressAccent,
                            12.5,
                            0,
                            target,
                            objc2::sel!(hubBrewCancel:),
                            mtm,
                        );
                        b.setToolTip(Some(&NSString::from_str(lang.pick(
                            "正在通过 Homebrew 安装（点击取消）",
                            "Installing via Homebrew (Click to cancel)",
                        ))));
                        b
                    }
                    _ => {
                        let b = MistCapsuleButton::new(
                            &label,
                            frame,
                            tone,
                            12.5,
                            idx as isize,
                            target,
                            objc2::sel!(hubBrewDetailAction:),
                            mtm,
                        );
                        b.set_enabled(!busy);
                        b
                    }
                };
                btn.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
                footer_bar.addSubview(&btn);
                bx -= 8.0;
                stored_actions.push((idx, act));
            } else {
                let bw = measure_btn_w(&label, 12.5, mtm).max(80.0);
                bx -= bw;
                let btn = MistCapsuleButton::new(
                    &label,
                    CGRect::new(CGPoint::new(bx, 13.0), CGSize::new(bw, 30.0)),
                    tone,
                    12.5,
                    idx as isize,
                    target,
                    objc2::sel!(hubBrewDetailAction:),
                    mtm,
                );
                btn.set_enabled(!busy);
                btn.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
                footer_bar.addSubview(&btn);
                bx -= 8.0;
                stored_actions.push((idx, act));
            }
        }
        stored_actions.sort_by_key(|(idx, _)| *idx);
        let stored_actions: Vec<BrewActionItem> =
            stored_actions.into_iter().map(|(_, a)| a).collect();

        let sum_color = if cask_res_count > 0 && remove_mode == RemoveMode::Permanent {
            NSColor::systemRedColor()
        } else if bar_summary_warn {
            NSColor::systemOrangeColor()
        } else {
            NSColor::secondaryLabelColor()
        };
        let sum_lbl = make_colored_label(&bar_summary, 12.0, true, &sum_color, mtm);
        sum_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        sum_lbl.setFrame(CGRect::new(
            CGPoint::new(pad, 19.0),
            CGSize::new((bx - pad - 6.0).max(80.0), 18.0),
        ));
        sum_lbl.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        footer_bar.addSubview(&sum_lbl);
        card.addSubview(&footer_bar);

        {
            let mut st = self.ivars().brew.borrow_mut();
            st.detail_actions = stored_actions;
            st.detail_more_btn = detail_more_btn;
            st.detail_more_pin_action = pin_overflow;
            st.detail_more_show_homepage = more_show_home;
            st.detail_homepage = homepage;
            st.detail_reveal_path = reveal_path;
            st.detail_copy_cmd = copy_cmd;
            st.uninstall_target = uninstall_target;
            st.mode_menu_anchor = mode_anchor;
            st.residual_paths_in_view = res_paths_in_view;
        }
        Some((scroll, doc, min_doc_h))
    }
}

fn build_brew_virtual_row(
    item: &BrewVirtualRow,
    y: f64,
    h: f64,
    w: f64,
    target: &AnyObject,
    mtm: MainThreadMarker,
) -> Retained<MistFlippedView> {
    match item {
        BrewVirtualRow::SectionHeader { title, accent } => {
            let wrap =
                MistFlippedView::new(CGRect::new(CGPoint::new(0.0, y), CGSize::new(w, h)), mtm);
            wrap.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
            let color = if *accent {
                NSColor::controlAccentColor()
            } else {
                NSColor::tertiaryLabelColor()
            };
            let hdr = make_colored_label(title, 11.0, true, &color, mtm);
            hdr.setFrame(CGRect::new(
                CGPoint::new(16.0, 2.0),
                CGSize::new((w - 32.0).max(80.0), 15.0),
            ));
            hdr.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
            wrap.addSubview(&hdr);
            wrap
        }
        BrewVirtualRow::Row {
            tag,
            title,
            sub,
            badge,
            badge_tone,
            kind,
            icon_path,
            selected,
        } => {
            let row_w = (w - 16.0).max(160.0);
            let row = MistFlippedView::new(
                CGRect::new(CGPoint::new(8.0, y), CGSize::new(row_w, h)),
                mtm,
            );
            row.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);

            if *selected {
                let bg = MistCardView::new(
                    CGRect::new(CGPoint::ZERO, CGSize::new(row_w, h)),
                    SurfaceStyle::Pill {
                        r: 0.0,
                        g: 0.478,
                        b: 1.0,
                        alpha: 0.14,
                    },
                    false,
                    mtm,
                );
                bg.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
                row.addSubview(&bg);
            } else {
                let sep = MistCardView::new(
                    CGRect::new(
                        CGPoint::new(52.0, h - 0.5),
                        CGSize::new((row_w - 62.0).max(40.0), 0.5),
                    ),
                    SurfaceStyle::Hairline,
                    false,
                    mtm,
                );
                sep.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
                row.addSubview(&sep);
            }

            let iv = NSImageView::initWithFrame(
                NSImageView::alloc(mtm),
                CGRect::new(CGPoint::new(10.0, 11.0), CGSize::new(32.0, 32.0)),
            );
            iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            if let Some(p) = icon_path.as_deref()
                && let Some(img) = resolve_app_icon(&format!("brew:{title}"), Some(p))
            {
                iv.setImage(Some(&img));
            } else if let Some(sym) = sf_symbol(
                if *kind == BrewKind::Cask {
                    "shippingbox"
                } else {
                    "terminal"
                },
                18.0,
                false,
            ) {
                iv.setImage(Some(&sym));
                iv.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
            }
            row.addSubview(&iv);

            let (pill, pw) = make_brew_status_pill(badge, *badge_tone, CGPoint::ZERO, mtm);
            pill.setFrameOrigin(CGPoint::new((row_w - pw - 10.0).max(120.0), 17.5));
            pill.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
            row.addSubview(&pill);

            let text_w = (row_w - 52.0 - pw - 18.0).max(80.0);
            let tl = make_bold_title(title, 13.0, mtm);
            tl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            tl.setFrame(CGRect::new(
                CGPoint::new(50.0, 10.0),
                CGSize::new(text_w, 17.0),
            ));
            tl.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
            row.addSubview(&tl);

            let sl = make_colored_label(sub, 11.0, false, &NSColor::secondaryLabelColor(), mtm);
            sl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            sl.setFrame(CGRect::new(
                CGPoint::new(50.0, 29.0),
                CGSize::new(text_w, 15.0),
            ));
            sl.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
            row.addSubview(&sl);

            let hit = make_transparent_hit_button(
                CGRect::new(CGPoint::ZERO, CGSize::new(row_w, h)),
                *tag,
                mtm,
            );
            unsafe {
                hit.setTarget(Some(target));
                hit.setAction(Some(objc2::sel!(hubBrewSelectRow:)));
            }
            hit.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
            row.addSubview(&hit);
            row
        }
    }
}

fn brew_pkg_live_badge(
    active_op: Option<&BrewOp>,
    progress: Option<&Arc<BrewProgress>>,
    kind: BrewKind,
    name: &str,
    outdated: bool,
    lang: Lang,
) -> Option<(&'static str, BrewBadgeTone)> {
    match active_op? {
        BrewOp::UpgradeAll => {
            let phase = progress
                .and_then(|p| p.pkg_phase(name))
                .or_else(|| outdated.then_some(BrewPkgPhase::Active));
            match phase? {
                BrewPkgPhase::Active => Some((
                    lang.pick("更新中…", "Updating…"),
                    BrewBadgeTone::UpdatingAmber,
                )),
                BrewPkgPhase::Queued => {
                    Some((lang.pick("排队中", "Queued"), BrewBadgeTone::QueuedAmber))
                }
                BrewPkgPhase::Done => {
                    Some((lang.pick("✓ 已更新", "✓ Updated"), BrewBadgeTone::DoneGreen))
                }
            }
        }
        BrewOp::Upgrade {
            name: op_name,
            kind: op_kind,
        } if *op_kind == kind && op_name.eq_ignore_ascii_case(name) => Some((
            lang.pick("更新中…", "Updating…"),
            BrewBadgeTone::UpdatingAmber,
        )),
        BrewOp::Install {
            name: op_name,
            kind: op_kind,
        } if *op_kind == kind && op_name.eq_ignore_ascii_case(name) => Some((
            lang.pick("安装中…", "Installing…"),
            BrewBadgeTone::InstallingBlue,
        )),
        BrewOp::Uninstall {
            name: op_name,
            kind: op_kind,
        } if *op_kind == kind && op_name.eq_ignore_ascii_case(name) => Some((
            lang.pick("卸载中…", "Removing…"),
            BrewBadgeTone::RemovingRed,
        )),
        _ => None,
    }
}

fn brew_upgrade_all_header_progress(
    progress: Option<&Arc<BrewProgress>>,
    lang: Lang,
) -> (f64, String, String) {
    let (done, total, has_active) = progress.map_or((0, 0, true), |p| p.batch_counts());
    let label = if total > 1 {
        match lang {
            Lang::Zh => format!("更新中 {done}/{total}"),
            Lang::En => format!("Updating {done}/{total}"),
        }
    } else {
        lang.pick("更新中…", "Updating…").to_string()
    };
    let frac = if total > 0 {
        ((done as f64
            + if has_active && done < total {
                0.25
            } else {
                0.0
            })
            / total as f64)
            .clamp(0.08, 1.0)
    } else {
        0.25
    };
    let detail = progress
        .map(|p| p.detail(lang))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            lang.pick("正在执行 brew upgrade…", "Running brew upgrade…")
                .to_string()
        });
    let tip = match lang {
        Lang::Zh => format!("{detail}（点击取消）"),
        Lang::En => format!("{detail} (Click to cancel)"),
    };
    (frac, label, tip)
}

fn make_brew_status_pill(
    text: &str,
    tone: BrewBadgeTone,
    origin: CGPoint,
    mtm: MainThreadMarker,
) -> (Retained<MistCardView>, f64) {
    let (style, fg, with_spinner) = match tone {
        BrewBadgeTone::Neutral => (
            SurfaceStyle::Pill {
                r: 0.5,
                g: 0.5,
                b: 0.55,
                alpha: 0.14,
            },
            NSColor::secondaryLabelColor(),
            false,
        ),
        BrewBadgeTone::Accent => (
            SurfaceStyle::Pill {
                r: 0.0,
                g: 0.478,
                b: 1.0,
                alpha: 0.16,
            },
            NSColor::controlAccentColor(),
            false,
        ),
        BrewBadgeTone::OutdatedAmber => (
            SurfaceStyle::Pill {
                r: 0.92,
                g: 0.50,
                b: 0.08,
                alpha: 0.16,
            },
            NSColor::systemOrangeColor(),
            false,
        ),
        BrewBadgeTone::UpdatingAmber => (
            SurfaceStyle::Pill {
                r: 0.92,
                g: 0.50,
                b: 0.08,
                alpha: 0.20,
            },
            NSColor::systemOrangeColor(),
            true,
        ),
        BrewBadgeTone::QueuedAmber => (
            SurfaceStyle::Pill {
                r: 0.92,
                g: 0.50,
                b: 0.08,
                alpha: 0.11,
            },
            NSColor::systemOrangeColor(),
            false,
        ),
        BrewBadgeTone::DoneGreen => (
            SurfaceStyle::Pill {
                r: 0.14,
                g: 0.68,
                b: 0.34,
                alpha: 0.16,
            },
            NSColor::systemGreenColor(),
            false,
        ),
        BrewBadgeTone::InstallingBlue => (
            SurfaceStyle::Pill {
                r: 0.0,
                g: 0.478,
                b: 1.0,
                alpha: 0.18,
            },
            NSColor::controlAccentColor(),
            true,
        ),
        BrewBadgeTone::RemovingRed => (
            SurfaceStyle::Pill {
                r: 0.92,
                g: 0.24,
                b: 0.22,
                alpha: 0.18,
            },
            NSColor::systemRedColor(),
            true,
        ),
    };

    if !with_spinner {
        return make_pill(text, style, &fg, origin, mtm);
    }

    let lbl = make_colored_label(text, 10.5, true, &fg, mtm);
    lbl.sizeToFit();
    let tw = lbl.frame().size.width.ceil();
    let h = 20.0;
    let w = (6.0 + 12.0 + 4.0 + tw + 8.0).ceil();
    let pill = MistCardView::new(CGRect::new(origin, CGSize::new(w, h)), style, false, mtm);

    let spin = NSProgressIndicator::initWithFrame(
        NSProgressIndicator::alloc(mtm),
        CGRect::new(CGPoint::new(6.0, 4.0), CGSize::new(12.0, 12.0)),
    );
    spin.setStyle(NSProgressIndicatorStyle::Spinning);
    spin.setControlSize(NSControlSize::Mini);
    spin.setIndeterminate(true);
    unsafe { spin.startAnimation(None) };
    pill.addSubview(&spin);

    lbl.setFrame(CGRect::new(
        CGPoint::new(22.0, 3.0),
        CGSize::new(tw + 2.0, 14.0),
    ));
    pill.addSubview(&lbl);
    (pill, w)
}
