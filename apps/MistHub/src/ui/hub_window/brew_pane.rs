//! Native MistHub Homebrew Manager pane powered by `misthub::core::brew`.
//! Lazy-loaded on first visit, zero vertical layout jitter, zero `sudo`,
//! with full Installed / Outdated / Discover / Services master-detail management.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use dispatch2::{DispatchQueue, DispatchTime};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAlertStyle, NSColor, NSControlSize, NSImageScaling, NSImageView, NSLineBreakMode, NSMenu,
    NSMenuItem, NSProgressIndicator, NSProgressIndicatorStyle, NSScrollView, NSScrollerStyle,
    NSSearchField, NSTextAlignment, NSTextField,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::NSString;

use misthub::core::brew::{
    self, BrewCatalogItem, BrewInstallState, BrewKind, BrewOp, BrewPackage, BrewProgress,
    BrewService, BrewServiceAction, BrewServiceStatus, BrewSnapshot,
};

use super::*;

const QUICK_QUERIES: [&str; 6] = [
    "claude", "raycast", "ffmpeg", "ripgrep", "ghostty", "ollama",
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum BrewSubTab {
    #[default]
    Installed,
    Outdated,
    Discover,
    Services,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum BrewPkgFilter {
    #[default]
    All,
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
    Uninstall {
        name: String,
        kind: BrewKind,
        used_by: Vec<String>,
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

#[derive(Default)]
pub(super) struct BrewPaneState {
    pub snapshot: Option<BrewSnapshot>,
    pub not_installed: bool,
    pub load_cancelled: bool,
    pub busy: bool,
    pub busy_is_mutate: bool,
    pub progress: Option<Arc<BrewProgress>>,
    pub live_status_lbl: Option<Retained<NSTextField>>,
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
    pub detail_homepage: String,
    pub detail_reveal_path: Option<PathBuf>,
    pub detail_copy_cmd: String,
    pub cleanup_btn: Option<Retained<MistCapsuleButton>>,
    pub discover_search_field: Option<Retained<NSSearchField>>,
    pub local_search_field: Option<Retained<NSSearchField>>,
    pub body_host: Option<Retained<MistFlippedView>>,
    pub list_scroll_y: f64,
    pub list_scroll_view: Option<Retained<NSScrollView>>,
}

fn make_spinner(frame: CGRect, mtm: MainThreadMarker) -> Retained<NSProgressIndicator> {
    let spin = NSProgressIndicator::initWithFrame(NSProgressIndicator::alloc(mtm), frame);
    spin.setStyle(NSProgressIndicatorStyle::Spinning);
    spin.setControlSize(NSControlSize::Small);
    spin.setIndeterminate(true);
    unsafe { spin.startAnimation(None) };
    spin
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

fn user_home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/Users"))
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

fn measure_btn_w(title: &str, font_size: f64, mtm: MainThreadMarker) -> f64 {
    let l = make_label(title, font_size, true, false, mtm);
    l.sizeToFit();
    (l.frame().size.width.ceil() + 26.0).max(66.0)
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
                let still_busy = {
                    let st = ctrl.ivars().brew.borrow();
                    if st.poll_gen != tick_gen || !st.busy {
                        false
                    } else {
                        if let (Some(lbl), Some(prog)) = (&st.live_status_lbl, &st.progress) {
                            let detail = prog.detail(lang);
                            if !detail.is_empty() {
                                lbl.setStringValue(&NSString::from_str(&detail));
                            }
                        }
                        true
                    }
                };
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
            st.busy_is_mutate = false;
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
                            st.busy_is_mutate = false;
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

    pub(super) fn launch_brew_discover(&self, query: String) {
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
            st.busy_is_mutate = false;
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
            st.busy_is_mutate = true;
            let prog = Arc::new(BrewProgress::new());
            prog.set_detail("正在执行 Homebrew 操作…", "Running Homebrew operation…");
            st.progress = Some(Arc::clone(&prog));
            ACTIVE_TASK_COUNT.fetch_add(1, Ordering::SeqCst);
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
                            st.busy_is_mutate = false;
                            st.progress = None;
                            st.poll_gen = st.poll_gen.wrapping_add(1);
                        }
                        if outcome.ok {
                            ctrl.show_toast(
                                lang.pick(&outcome.summary_zh, &outcome.summary_en),
                                ToastTone::Success,
                            );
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
            1 => BrewSubTab::Outdated,
            2 => BrewSubTab::Discover,
            3 => BrewSubTab::Services,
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
                BrewSubTab::Installed | BrewSubTab::Outdated => {
                    st.pkg_filter = match idx {
                        1 => BrewPkgFilter::Formula,
                        2 => BrewPkgFilter::Cask,
                        3 => BrewPkgFilter::Leaves,
                        4 => BrewPkgFilter::Orphan,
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

    pub(super) fn handle_brew_sort(&self) {
        {
            let mut st = self.ivars().brew.borrow_mut();
            st.sort = match st.sort {
                BrewSort::Size => BrewSort::Name,
                BrewSort::Name => BrewSort::Size,
            };
            st.list_scroll_y = 0.0;
        }
        self.rebuild_ui();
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
            self.launch_brew_discover(q);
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
            self.launch_brew_discover(q);
        }
    }

    pub(super) fn handle_brew_quick_query(&self, idx: isize) {
        if let Ok(u) = usize::try_from(idx)
            && let Some(&q) = QUICK_QUERIES.get(u)
        {
            self.launch_brew_discover(q.to_string());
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
            BrewActionItem::Uninstall {
                name,
                kind,
                used_by,
            } => {
                let Some(mtm) = MainThreadMarker::new() else {
                    return;
                };
                let flag = if kind == BrewKind::Cask {
                    "cask"
                } else {
                    "formula"
                };
                let body = if !used_by.is_empty() {
                    let list = used_by.join("、");
                    match lang {
                        Lang::Zh => format!(
                            "注意：以下包仍依赖「{name}」：{list}\nHomebrew 默认会阻止卸载仍在被依赖的 Formula。将执行 `brew uninstall --{flag} {name}`。"
                        ),
                        Lang::En => format!(
                            "Warning: “{name}” is still required by: {list}\nHomebrew blocks uninstalling required formulae by default."
                        ),
                    }
                } else {
                    match lang {
                        Lang::Zh => format!("将执行 `brew uninstall --{flag} {name}`。"),
                        Lang::En => format!("Runs `brew uninstall --{flag} {name}`."),
                    }
                };
                if confirm_alert(
                    &match lang {
                        Lang::Zh => format!("卸载 Homebrew 包「{name}」？"),
                        Lang::En => format!("Uninstall “{name}”?"),
                    },
                    &body,
                    lang.pick("确认卸载", "Uninstall"),
                    lang.pick("取消", "Cancel"),
                    NSAlertStyle::Warning,
                    mtm,
                ) {
                    self.launch_brew_op(BrewOp::Uninstall { name, kind });
                }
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

    // -----------------------------------------------------------------------
    // Native MistHub Rendering
    // -----------------------------------------------------------------------

    pub(super) fn build_brew_pane(&self, host: &MistFlippedView, mtm: MainThreadMarker) {
        let lang = self.ivars().lang.get();
        let target: &AnyObject = self;
        let (pane_w, win_h, pad_x, card_w) = self.content_metrics();

        {
            let mut st = self.ivars().brew.borrow_mut();
            st.live_status_lbl = None;
            st.cleanup_btn = None;
            st.discover_search_field = None;
            st.local_search_field = None;
            st.list_scroll_view = None;
            st.list_keys.clear();
            st.detail_actions.clear();
            st.detail_homepage.clear();
            st.detail_reveal_path = None;
            st.detail_copy_cmd.clear();
        }

        let (busy, not_installed, snapshot_opt, tab) = {
            let st = self.ivars().brew.borrow();
            (st.busy, st.not_installed, st.snapshot.clone(), st.tab)
        };

        // 1. Page Header (fixed height, zero vertical jitter)
        let title_str = snapshot_opt
            .as_ref()
            .map(|s| s.brew_version.clone())
            .unwrap_or_else(|| "Homebrew".to_string());
        let title_lbl = make_bold_title(&title_str, 24.0, mtm);
        title_lbl.sizeToFit();
        let tw = title_lbl.frame().size.width.ceil().min(260.0);
        title_lbl.setFrame(CGRect::new(
            CGPoint::new(pad_x, 22.0),
            CGSize::new(tw + 6.0, 30.0),
        ));
        host.addSubview(&title_lbl);

        if let Some(ref snap) = snapshot_opt {
            let summary = format!(
                "{} Formula · {} Cask · {} {}",
                snap.formula_count(),
                snap.cask_count(),
                lang.pick("占用", "Size"),
                format_file_size(snap.total_bytes)
            );
            let sum_lbl =
                make_colored_label(&summary, 12.0, false, &NSColor::secondaryLabelColor(), mtm);
            sum_lbl.setFrame(CGRect::new(
                CGPoint::new(pad_x + tw + 14.0, 30.0),
                CGSize::new(260.0, 16.0),
            ));
            host.addSubview(&sum_lbl);
        }

        // Top-right Controls
        let mut rx = pane_w - pad_x;
        let refresh_btn = make_symbol_button(
            "arrow.clockwise",
            lang.pick("刷新 Homebrew 状态", "Refresh Homebrew"),
            CGRect::new(CGPoint::new(rx - 28.0, 24.0), CGSize::new(28.0, 28.0)),
            0,
            None,
            target,
            objc2::sel!(hubBrewReload:),
            mtm,
        );
        refresh_btn.setEnabled(!busy);
        host.addSubview(&refresh_btn);
        rx -= 36.0;

        if !not_installed {
            let upd_idx_title = lang.pick("更新索引", "Update");
            let upd_idx_w = measure_btn_w(upd_idx_title, 12.0, mtm);
            rx -= upd_idx_w;
            let upd_idx_btn = MistCapsuleButton::new(
                upd_idx_title,
                CGRect::new(CGPoint::new(rx, 24.0), CGSize::new(upd_idx_w, 28.0)),
                CapsuleTone::SoftNeutral,
                12.0,
                0,
                target,
                objc2::sel!(hubBrewUpdateIndex:),
                mtm,
            );
            upd_idx_btn.set_enabled(!busy);
            host.addSubview(&upd_idx_btn);
            rx -= 8.0;

            let clean_title = lang.pick("清理维护 ▾", "Maintain ▾");
            let clean_w = measure_btn_w(clean_title, 12.0, mtm);
            rx -= clean_w;
            let clean_btn = MistCapsuleButton::new(
                clean_title,
                CGRect::new(CGPoint::new(rx, 24.0), CGSize::new(clean_w, 28.0)),
                CapsuleTone::SoftNeutral,
                12.0,
                0,
                target,
                objc2::sel!(hubBrewCleanupMenu:),
                mtm,
            );
            clean_btn.set_enabled(!busy && snapshot_opt.is_some());
            self.ivars().brew.borrow_mut().cleanup_btn = Some(clean_btn.clone());
            host.addSubview(&clean_btn);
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
                    CapsuleTone::PrimaryAccent,
                    12.0,
                    0,
                    target,
                    objc2::sel!(hubBrewUpgradeAll:),
                    mtm,
                );
                up_btn.set_enabled(!busy);
                host.addSubview(&up_btn);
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

        // 2. Sub-tab Strip + Inline Progress Corridor (y = 64..94, zero layout jump!)
        let inst_cnt = snapshot_opt.as_ref().map_or(0, |s| s.packages.len());
        let out_cnt = snapshot_opt
            .as_ref()
            .map_or(0, BrewSnapshot::outdated_count);
        let svc_cnt = snapshot_opt.as_ref().map_or(0, |s| s.services.len());
        let tabs_spec = [
            (
                0isize,
                BrewSubTab::Installed,
                match lang {
                    Lang::Zh => format!("已安装 ({inst_cnt})"),
                    Lang::En => format!("Installed ({inst_cnt})"),
                },
            ),
            (
                1isize,
                BrewSubTab::Outdated,
                match lang {
                    Lang::Zh => format!("可更新 ({out_cnt})"),
                    Lang::En => format!("Outdated ({out_cnt})"),
                },
            ),
            (
                2isize,
                BrewSubTab::Discover,
                lang.pick("发现安装", "Discover").to_string(),
            ),
            (
                3isize,
                BrewSubTab::Services,
                match lang {
                    Lang::Zh => format!("服务 ({svc_cnt})"),
                    Lang::En => format!("Services ({svc_cnt})"),
                },
            ),
        ];

        let mut tx = pad_x;
        let tab_y = 64.0;
        for (tag, which, label) in tabs_spec {
            let active = tab == which;
            let w = measure_btn_w(&label, 12.0, mtm);
            let btn = MistCapsuleButton::new(
                &label,
                CGRect::new(CGPoint::new(tx, tab_y), CGSize::new(w, 26.0)),
                if active {
                    CapsuleTone::SoftAccent
                } else {
                    CapsuleTone::SoftNeutral
                },
                12.0,
                tag,
                target,
                objc2::sel!(hubBrewTab:),
                mtm,
            );
            host.addSubview(&btn);
            tx += w + 6.0;
        }

        // Inline Spinner + Status + Cancel right behind the tabs (never pushes content down!)
        if busy {
            let spin = make_spinner(
                CGRect::new(CGPoint::new(tx + 6.0, tab_y + 5.0), CGSize::new(16.0, 16.0)),
                mtm,
            );
            host.addSubview(&spin);

            let cancel_w = 54.0;
            let cancel_x = pane_w - pad_x - cancel_w;
            let cancel_btn = MistCapsuleButton::new(
                lang.pick("取消", "Cancel"),
                CGRect::new(
                    CGPoint::new(cancel_x, tab_y + 1.0),
                    CGSize::new(cancel_w, 24.0),
                ),
                CapsuleTone::SoftNeutral,
                11.5,
                0,
                target,
                objc2::sel!(hubBrewCancel:),
                mtm,
            );
            host.addSubview(&cancel_btn);

            let status_x = tx + 26.0;
            let status_w = (cancel_x - status_x - 8.0).max(80.0);
            let init_txt = self
                .ivars()
                .brew
                .borrow()
                .progress
                .as_ref()
                .map(|p| p.detail(lang))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| lang.pick("处理中…", "Working…").to_string());
            let st_lbl =
                make_colored_label(&init_txt, 11.5, false, &NSColor::secondaryLabelColor(), mtm);
            st_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            st_lbl.setFrame(CGRect::new(
                CGPoint::new(status_x, tab_y + 5.0),
                CGSize::new(status_w, 16.0),
            ));
            host.addSubview(&st_lbl);
            self.ivars().brew.borrow_mut().live_status_lbl = Some(st_lbl);
        }

        // 3. Filter Chips + Search Bar Row (y = 100..130)
        let row_y = 100.0;
        let mut fx = pad_x;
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
        let filter_chips: Vec<(isize, &str, bool)> = match tab {
            BrewSubTab::Installed | BrewSubTab::Outdated => vec![
                (
                    0,
                    lang.pick("全部", "All"),
                    pkg_filter == BrewPkgFilter::All,
                ),
                (1, "Formula", pkg_filter == BrewPkgFilter::Formula),
                (2, "Cask", pkg_filter == BrewPkgFilter::Cask),
                (
                    3,
                    lang.pick("手动安装", "Leaves"),
                    pkg_filter == BrewPkgFilter::Leaves,
                ),
                (
                    4,
                    lang.pick("孤立依赖", "Orphans"),
                    pkg_filter == BrewPkgFilter::Orphan,
                ),
            ],
            BrewSubTab::Discover => vec![
                (
                    0,
                    lang.pick("全部", "All"),
                    disc_filter == BrewDiscoverFilter::All,
                ),
                (1, "Formula", disc_filter == BrewDiscoverFilter::Formula),
                (2, "Cask", disc_filter == BrewDiscoverFilter::Cask),
                (
                    3,
                    lang.pick("未安装", "Not Installed"),
                    disc_filter == BrewDiscoverFilter::NotInstalled,
                ),
            ],
            BrewSubTab::Services => vec![
                (
                    0,
                    lang.pick("全部", "All"),
                    svc_filter == BrewServiceFilter::All,
                ),
                (
                    1,
                    lang.pick("运行中", "Running"),
                    svc_filter == BrewServiceFilter::Running,
                ),
                (
                    2,
                    lang.pick("已停止", "Stopped"),
                    svc_filter == BrewServiceFilter::Stopped,
                ),
            ],
        };
        for (tag, label, active) in filter_chips {
            let cw = measure_btn_w(label, 11.5, mtm) - 6.0;
            let btn = MistCapsuleButton::new(
                label,
                CGRect::new(CGPoint::new(fx, row_y + 2.0), CGSize::new(cw, 24.0)),
                if active {
                    CapsuleTone::SoftAccent
                } else {
                    CapsuleTone::SoftNeutral
                },
                11.5,
                tag,
                target,
                objc2::sel!(hubBrewFilter:),
                mtm,
            );
            host.addSubview(&btn);
            fx += cw + 5.0;
        }

        // Right-aligned search (or sort + search)
        let mut srx = pane_w - pad_x;
        if tab == BrewSubTab::Discover {
            let go_title = lang.pick("搜索", "Search");
            let go_w = measure_btn_w(go_title, 12.0, mtm);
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
            host.addSubview(&go_btn);
            srx -= 8.0;

            let sf_w = (srx - fx - 12.0).clamp(160.0, 240.0);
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
            host.addSubview(&sf);
            self.ivars().brew.borrow_mut().discover_search_field = Some(sf);
        } else {
            if matches!(tab, BrewSubTab::Installed | BrewSubTab::Outdated) {
                let sort_lbl = match sort_mode {
                    BrewSort::Size => lang.pick("按占用 ↓", "By Size ↓"),
                    BrewSort::Name => lang.pick("按名称 A-Z", "By Name"),
                };
                let sw = measure_btn_w(sort_lbl, 11.5, mtm) - 4.0;
                srx -= sw;
                let s_btn = MistCapsuleButton::new(
                    sort_lbl,
                    CGRect::new(CGPoint::new(srx, row_y + 2.0), CGSize::new(sw, 24.0)),
                    CapsuleTone::SoftNeutral,
                    11.5,
                    0,
                    target,
                    objc2::sel!(hubBrewSort:),
                    mtm,
                );
                host.addSubview(&s_btn);
                srx -= 8.0;
            }
            let sf_w = (srx - fx - 12.0).clamp(140.0, 220.0);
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
            host.addSubview(&sf);
            self.ivars().brew.borrow_mut().local_search_field = Some(sf);
        }

        // 4. Master-Detail Body inside dedicated body_host so local filtering never drops search focus
        let body_y = 140.0;
        let body_h = (win_h - body_y - 18.0).max(260.0);
        let body_host = MistFlippedView::new(
            CGRect::new(CGPoint::new(0.0, body_y), CGSize::new(pane_w, body_h)),
            mtm,
        );
        host.addSubview(&body_host);
        self.ivars().brew.borrow_mut().body_host = Some(body_host.clone());
        self.render_brew_body(&body_host, pad_x, card_w, body_h, mtm);
    }

    fn rebuild_brew_body_only(&self, mtm: MainThreadMarker) -> bool {
        let Some(body_host) = self.ivars().brew.borrow().body_host.clone() else {
            return false;
        };
        let (_, win_h, pad_x, card_w) = self.content_metrics();
        let body_h = (win_h - 140.0 - 18.0).max(260.0);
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

        let gap = 14.0;
        let left_w = ((card_w - gap) * 0.42).clamp(250.0, 340.0).floor();
        let right_w = (card_w - gap - left_w).max(280.0);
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
        let list_doc = MistFlippedView::new(
            CGRect::new(CGPoint::ZERO, CGSize::new(left_w, body_h - 12.0)),
            mtm,
        );

        let mut list_keys: Vec<String> = Vec::new();
        let mut row_y = 6.0;
        let row_h = 54.0;

        match tab {
            BrewSubTab::Installed | BrewSubTab::Outdated => {
                let mut items: Vec<&BrewPackage> = snapshot_opt
                    .as_ref()
                    .map(|s| s.packages.iter().collect())
                    .unwrap_or_default();
                items.retain(|p| {
                    if tab == BrewSubTab::Outdated && !p.outdated {
                        return false;
                    }
                    let kind_ok = match pkg_filter {
                        BrewPkgFilter::All => true,
                        BrewPkgFilter::Formula => p.kind == BrewKind::Formula,
                        BrewPkgFilter::Cask => p.kind == BrewKind::Cask,
                        BrewPkgFilter::Leaves => {
                            p.kind == BrewKind::Formula && p.installed_on_request
                        }
                        BrewPkgFilter::Orphan => p.is_orphan,
                    };
                    kind_ok && pkg_matches(p, &q_low)
                });
                match sort_mode {
                    BrewSort::Size => items.sort_by(|a, b| {
                        b.bytes.cmp(&a.bytes).then_with(|| {
                            a.name
                                .to_ascii_lowercase()
                                .cmp(&b.name.to_ascii_lowercase())
                        })
                    }),
                    BrewSort::Name => items.sort_by(|a, b| {
                        a.name
                            .to_ascii_lowercase()
                            .cmp(&b.name.to_ascii_lowercase())
                    }),
                }
                if selected_key
                    .as_ref()
                    .is_none_or(|k| !items.iter().any(|p| pkg_key(p.kind, &p.name) == *k))
                {
                    selected_key = items.first().map(|p| pkg_key(p.kind, &p.name));
                }
                for (i, pkg) in items.iter().enumerate() {
                    let key = pkg_key(pkg.kind, &pkg.name);
                    let is_sel = selected_key.as_deref() == Some(key.as_str());
                    list_keys.push(key);
                    let badge = if pkg.outdated {
                        (lang.pick("可更新", "Update"), true)
                    } else if pkg.bytes > 0 {
                        (
                            if pkg.kind == BrewKind::Cask {
                                "Cask"
                            } else {
                                "Formula"
                            },
                            false,
                        )
                    } else {
                        (pkg.kind.label(), false)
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
                    self.add_brew_list_row(
                        &list_doc,
                        row_y,
                        left_w,
                        row_h,
                        i as isize,
                        &pkg.display_name,
                        &sub,
                        badge.0,
                        badge.1,
                        pkg.kind,
                        pkg.app_path.as_deref(),
                        is_sel,
                        mtm,
                    );
                    row_y += row_h + 4.0;
                }
                if items.is_empty() {
                    let msg = if tab == BrewSubTab::Outdated {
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
                    let (badge, hi) = match &item.install_state {
                        BrewInstallState::BrewInstalled { outdated: true, .. } => {
                            (lang.pick("可更新", "Update"), true)
                        }
                        BrewInstallState::BrewInstalled { .. } => {
                            (lang.pick("已安装", "Installed"), false)
                        }
                        BrewInstallState::LocalApp(_) => (lang.pick("本机已装", "Local App"), true),
                        BrewInstallState::NotInstalled => (item.kind.label(), false),
                    };
                    let sub = if item.version.is_empty() {
                        item.name.clone()
                    } else {
                        format!("{} · {}", item.name, item.version)
                    };
                    let icon_path = match &item.install_state {
                        BrewInstallState::LocalApp(p) => Some(p.as_path()),
                        _ => item.app_path.as_deref(),
                    };
                    self.add_brew_list_row(
                        &list_doc,
                        row_y,
                        left_w,
                        row_h,
                        i as isize,
                        &item.display_name,
                        &sub,
                        badge,
                        hi,
                        item.kind,
                        icon_path,
                        is_sel,
                        mtm,
                    );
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
                    let (badge, hi) = match svc.status {
                        BrewServiceStatus::Running => (lang.pick("运行中", "Running"), true),
                        BrewServiceStatus::Error => (lang.pick("异常", "Error"), true),
                        _ => (lang.pick("已停止", "Stopped"), false),
                    };
                    let sub = svc
                        .pid
                        .map(|pid| format!("PID {pid} · {}", svc.service_name))
                        .unwrap_or_else(|| svc.service_name.clone());
                    self.add_brew_list_row(
                        &list_doc,
                        row_y,
                        left_w,
                        row_h,
                        i as isize,
                        &svc.name,
                        &sub,
                        badge,
                        hi,
                        BrewKind::Formula,
                        None,
                        is_sel,
                        mtm,
                    );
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
                    list_doc.addSubview(&lbl);
                }
            }
        }

        let doc_h = (row_y + 8.0).max(body_h - 12.0);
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

        {
            let mut st = self.ivars().brew.borrow_mut();
            st.selected_key = selected_key.clone();
            st.list_keys = list_keys;
            st.list_scroll_view = Some(list_scroll);
        }

        // Right Detail Pane
        let detail_target: Option<BrewDetailTarget<'_>> =
            selected_key.as_deref().and_then(|sel| match tab {
                BrewSubTab::Installed | BrewSubTab::Outdated => snapshot_opt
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

        self.render_brew_detail(&right_card, right_w, body_h, detail_target, busy, mtm);
    }

    #[allow(clippy::too_many_arguments)]
    fn add_brew_list_row(
        &self,
        doc: &MistFlippedView,
        y: f64,
        w: f64,
        h: f64,
        tag: isize,
        title: &str,
        subtitle: &str,
        badge: &str,
        highlight_badge: bool,
        kind: BrewKind,
        app_path: Option<&Path>,
        selected: bool,
        mtm: MainThreadMarker,
    ) {
        let target: &AnyObject = self;
        let row_w = w - 16.0;
        let row = MistFlippedView::new(
            CGRect::new(CGPoint::new(8.0, y), CGSize::new(row_w, h)),
            mtm,
        );
        if selected {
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
            row.addSubview(&sep);
        }

        let iv = NSImageView::initWithFrame(
            NSImageView::alloc(mtm),
            CGRect::new(CGPoint::new(10.0, 11.0), CGSize::new(32.0, 32.0)),
        );
        iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        if let Some(p) = app_path
            && let Some(img) = resolve_app_icon(&format!("brew:{title}"), Some(p))
        {
            iv.setImage(Some(&img));
        } else if let Some(sym) = sf_symbol(
            if kind == BrewKind::Cask {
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

        let badge_color = if highlight_badge {
            NSColor::controlAccentColor()
        } else {
            NSColor::secondaryLabelColor()
        };
        let (pill, pw) = make_pill(
            badge,
            if highlight_badge {
                SurfaceStyle::Pill {
                    r: 0.0,
                    g: 0.478,
                    b: 1.0,
                    alpha: 0.16,
                }
            } else {
                SurfaceStyle::Pill {
                    r: 0.5,
                    g: 0.5,
                    b: 0.55,
                    alpha: 0.14,
                }
            },
            &badge_color,
            CGPoint::new((w - 16.0 - pw_estimate(badge) - 10.0).max(120.0), 17.5),
            mtm,
        );
        pill.setFrameOrigin(CGPoint::new((w - 16.0 - pw - 10.0).max(120.0), 17.5));
        row.addSubview(&pill);

        let text_w = (w - 16.0 - 52.0 - pw - 18.0).max(80.0);
        let tl = make_bold_title(title, 13.0, mtm);
        tl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        tl.setFrame(CGRect::new(
            CGPoint::new(50.0, 10.0),
            CGSize::new(text_w, 17.0),
        ));
        row.addSubview(&tl);

        let sl = make_colored_label(subtitle, 11.0, false, &NSColor::secondaryLabelColor(), mtm);
        sl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        sl.setFrame(CGRect::new(
            CGPoint::new(50.0, 29.0),
            CGSize::new(text_w, 15.0),
        ));
        row.addSubview(&sl);

        let hit = make_transparent_hit_button(
            CGRect::new(CGPoint::ZERO, CGSize::new(w - 16.0, h)),
            tag,
            mtm,
        );
        unsafe {
            hit.setTarget(Some(target));
            hit.setAction(Some(objc2::sel!(hubBrewSelectRow:)));
        }
        row.addSubview(&hit);
        doc.addSubview(&row);
    }

    fn render_brew_detail(
        &self,
        card: &MistCardView,
        w: f64,
        h: f64,
        target_opt: Option<BrewDetailTarget<'_>>,
        busy: bool,
        mtm: MainThreadMarker,
    ) {
        let lang = self.ivars().lang.get();
        let target: &AnyObject = self;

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
            card.addSubview(&empty);
            return;
        };

        let scroll = NSScrollView::initWithFrame(
            NSScrollView::alloc(mtm),
            CGRect::new(CGPoint::ZERO, CGSize::new(w, h)),
        );
        scroll.setDrawsBackground(false);
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setScrollerStyle(NSScrollerStyle::Overlay);

        let doc = MistFlippedView::new(CGRect::new(CGPoint::ZERO, CGSize::new(w, h)), mtm);
        let pad = 20.0;
        let inner_w = w - pad * 2.0;
        let mut y = 20.0;

        let mut actions: Vec<(String, CapsuleTone, BrewActionItem)> = Vec::new();
        let mut meta_rows: Vec<(String, String)> = Vec::new();
        let mut homepage = String::new();
        let mut reveal_path: Option<PathBuf> = None;
        let copy_cmd: String;
        let mut caveats = String::new();
        let mut desc = String::new();

        type DetailHeader<'a> = (
            String,
            String,
            Vec<(&'a str, bool)>,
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
                    actions.push((
                        lang.pick("立即升级", "Upgrade").to_string(),
                        CapsuleTone::PrimaryAccent,
                        BrewActionItem::Upgrade {
                            name: pkg.name.clone(),
                            kind: pkg.kind,
                        },
                    ));
                }
                if pkg.kind == BrewKind::Formula {
                    if pkg.pinned {
                        actions.push((
                            lang.pick("取消固定", "Unpin").to_string(),
                            CapsuleTone::SoftNeutral,
                            BrewActionItem::Unpin {
                                name: pkg.name.clone(),
                            },
                        ));
                    } else {
                        actions.push((
                            lang.pick("固定版本", "Pin").to_string(),
                            CapsuleTone::SoftNeutral,
                            BrewActionItem::Pin {
                                name: pkg.name.clone(),
                            },
                        ));
                    }
                }
                actions.push((
                    lang.pick("卸载", "Uninstall").to_string(),
                    CapsuleTone::SoftNeutral,
                    BrewActionItem::Uninstall {
                        name: pkg.name.clone(),
                        kind: pkg.kind,
                        used_by: pkg.used_by.clone(),
                    },
                ));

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

                let mut ps = vec![(pkg.kind.label(), false)];
                if pkg.outdated {
                    ps.push((lang.pick("可更新", "Outdated"), true));
                }
                if pkg.pinned {
                    ps.push((lang.pick("已固定", "Pinned"), false));
                }
                if pkg.is_orphan {
                    ps.push((lang.pick("孤立依赖", "Orphan"), false));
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
                            actions.push((
                                lang.pick("立即升级", "Upgrade").to_string(),
                                CapsuleTone::PrimaryAccent,
                                BrewActionItem::Upgrade {
                                    name: item.name.clone(),
                                    kind: item.kind,
                                },
                            ));
                        }
                        actions.push((
                            lang.pick("卸载", "Uninstall").to_string(),
                            CapsuleTone::SoftNeutral,
                            BrewActionItem::Uninstall {
                                name: item.name.clone(),
                                kind: item.kind,
                                used_by: installed_pkg
                                    .map(|p| p.used_by.clone())
                                    .unwrap_or_default(),
                            },
                        ));
                    }
                    BrewInstallState::LocalApp(p) => {
                        reveal_path = Some(p.clone());
                        actions.push((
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
                        actions.push((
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

                let mut ps = vec![(item.kind.label(), false)];
                match &item.install_state {
                    BrewInstallState::BrewInstalled { outdated: true, .. } => {
                        ps.push((lang.pick("可更新", "Outdated"), true));
                    }
                    BrewInstallState::BrewInstalled { .. } => {
                        ps.push((lang.pick("已安装", "Installed"), true));
                    }
                    BrewInstallState::LocalApp(_) => {
                        ps.push((lang.pick("本机已装", "Local App"), true));
                    }
                    BrewInstallState::NotInstalled => {}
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
                    actions.push((
                        lang.pick("重启服务", "Restart").to_string(),
                        CapsuleTone::PrimaryAccent,
                        BrewActionItem::Service {
                            name: svc.name.clone(),
                            action: BrewServiceAction::Restart,
                        },
                    ));
                    actions.push((
                        lang.pick("停止服务", "Stop").to_string(),
                        CapsuleTone::SoftNeutral,
                        BrewActionItem::Service {
                            name: svc.name.clone(),
                            action: BrewServiceAction::Stop,
                        },
                    ));
                } else {
                    actions.push((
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
                    svc.status == BrewServiceStatus::Running,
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

        // Header icon + title + pills
        let icon_iv = NSImageView::initWithFrame(
            NSImageView::alloc(mtm),
            CGRect::new(CGPoint::new(pad, y), CGSize::new(44.0, 44.0)),
        );
        icon_iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        if let Some(ref p) = icon_path
            && let Some(img) = resolve_app_icon(&format!("brew-det:{title}"), Some(p))
        {
            icon_iv.setImage(Some(&img));
        } else if let Some(sym) = sf_symbol(icon_sym, 26.0, false) {
            icon_iv.setImage(Some(&sym));
            icon_iv.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
        }
        doc.addSubview(&icon_iv);

        let title_x = pad + 56.0;
        let title_lbl = make_bold_title(&title, 18.0, mtm);
        title_lbl.sizeToFit();
        let tw = title_lbl.frame().size.width.ceil().min(inner_w - 140.0);
        title_lbl.setFrame(CGRect::new(
            CGPoint::new(title_x, y + 1.0),
            CGSize::new(tw + 4.0, 23.0),
        ));
        doc.addSubview(&title_lbl);

        let mut px = title_x + tw + 10.0;
        for (ptxt, hi) in pills {
            let badge_color = if hi {
                NSColor::controlAccentColor()
            } else {
                NSColor::secondaryLabelColor()
            };
            let (pill, pw) = make_pill(
                ptxt,
                if hi {
                    SurfaceStyle::Pill {
                        r: 0.0,
                        g: 0.478,
                        b: 1.0,
                        alpha: 0.16,
                    }
                } else {
                    SurfaceStyle::Pill {
                        r: 0.5,
                        g: 0.5,
                        b: 0.55,
                        alpha: 0.14,
                    }
                },
                &badge_color,
                CGPoint::new(px, y + 3.0),
                mtm,
            );
            if px + pw <= w - pad {
                doc.addSubview(&pill);
                px += pw + 6.0;
            }
        }

        let sub_lbl =
            make_colored_label(&subtitle, 11.5, false, &NSColor::secondaryLabelColor(), mtm);
        sub_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        sub_lbl.setFrame(CGRect::new(
            CGPoint::new(title_x, y + 26.0),
            CGSize::new((inner_w - 56.0).max(120.0), 16.0),
        ));
        doc.addSubview(&sub_lbl);
        y += 56.0;

        // Description
        if !desc.is_empty() {
            let dl = make_wrapped_label(
                &desc,
                13.0,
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
            doc.addSubview(&dl);
            y += dh + 14.0;
        }

        // Action Buttons Row (wraps cleanly if narrow)
        let mut ax = pad;
        let mut ay = y;
        let mut stored_actions = Vec::with_capacity(actions.len());
        for (idx, (label, tone, act)) in actions.into_iter().enumerate() {
            let bw = measure_btn_w(&label, 12.0, mtm);
            if ax + bw > w - pad && ax > pad {
                ax = pad;
                ay += 34.0;
            }
            let btn = MistCapsuleButton::new(
                &label,
                CGRect::new(CGPoint::new(ax, ay), CGSize::new(bw, 28.0)),
                tone,
                12.0,
                idx as isize,
                target,
                objc2::sel!(hubBrewDetailAction:),
                mtm,
            );
            btn.set_enabled(!busy);
            doc.addSubview(&btn);
            ax += bw + 8.0;
            stored_actions.push(act);
        }
        if reveal_path.is_some() {
            let label = lang.pick("在访达中显示", "Reveal in Finder");
            let bw = measure_btn_w(label, 12.0, mtm);
            if ax + bw > w - pad && ax > pad {
                ax = pad;
                ay += 34.0;
            }
            let btn = MistCapsuleButton::new(
                label,
                CGRect::new(CGPoint::new(ax, ay), CGSize::new(bw, 28.0)),
                CapsuleTone::SoftNeutral,
                12.0,
                0,
                target,
                objc2::sel!(hubBrewRevealPath:),
                mtm,
            );
            doc.addSubview(&btn);
            ax += bw + 8.0;
        }
        if !homepage.is_empty() {
            let label = lang.pick("打开官网 ↗", "Homepage ↗");
            let bw = measure_btn_w(label, 12.0, mtm);
            if ax + bw > w - pad && ax > pad {
                ax = pad;
                ay += 34.0;
            }
            let btn = MistCapsuleButton::new(
                label,
                CGRect::new(CGPoint::new(ax, ay), CGSize::new(bw, 28.0)),
                CapsuleTone::SoftNeutral,
                12.0,
                0,
                target,
                objc2::sel!(hubBrewOpenHomepage:),
                mtm,
            );
            doc.addSubview(&btn);
            ax += bw + 8.0;
        }
        if !copy_cmd.is_empty() {
            let label = lang.pick("复制命令", "Copy Command");
            let bw = measure_btn_w(label, 12.0, mtm);
            if ax + bw > w - pad && ax > pad {
                ax = pad;
                ay += 34.0;
            }
            let btn = MistCapsuleButton::new(
                label,
                CGRect::new(CGPoint::new(ax, ay), CGSize::new(bw, 28.0)),
                CapsuleTone::SoftNeutral,
                12.0,
                0,
                target,
                objc2::sel!(hubBrewCopyCmd:),
                mtm,
            );
            doc.addSubview(&btn);
        }
        y = ay + 42.0;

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
                    tbl.addSubview(&sep);
                }
            }
            doc.addSubview(&tbl);
            y += tbl_h + 14.0;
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
            cv_lbl.setFrame(CGRect::new(
                CGPoint::new(12.0, 10.0),
                CGSize::new(inner_w - 24.0, ch),
            ));
            cv_box.addSubview(&cv_lbl);
            doc.addSubview(&cv_box);
            y += ch + 34.0;
        }

        {
            let mut st = self.ivars().brew.borrow_mut();
            st.detail_actions = stored_actions;
            st.detail_homepage = homepage;
            st.detail_reveal_path = reveal_path;
            st.detail_copy_cmd = copy_cmd;
        }

        let total_h = (y + 12.0).max(h);
        doc.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(w, total_h)));
        scroll.setDocumentView(Some(&doc));
        card.addSubview(&scroll);
    }
}

fn pw_estimate(text: &str) -> f64 {
    (text.chars().count() as f64 * 9.0 + 18.0).clamp(40.0, 120.0)
}
