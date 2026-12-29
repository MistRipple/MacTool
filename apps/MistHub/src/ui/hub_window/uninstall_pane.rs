//! Native MistHub Full-Machine App Uninstaller & Bound-Residual Cleaner pane.
//! Powered by shared `mistkit::app_inventory` (same Bundle-ID ownership rules,
//! social-data protection, and TOCTOU identity checks as Tido), enhanced with
//! MistHub's curated `residualPaths`.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dispatch2::{DispatchQueue, DispatchTime};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAlertStyle, NSButton, NSButtonType, NSColor, NSControlStateValueOff, NSControlStateValueOn,
    NSImageScaling, NSImageView, NSLineBreakMode, NSMenu, NSMenuItem, NSScrollView,
    NSScrollerStyle, NSSearchField, NSTextAlignment, NSTextField,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::NSString;

use misthub::core::updater::MISTHUB_BUNDLE_ID;
use mistkit::app_inventory::{self, AppInventoryReport, InstalledAppEntry, RemoveMode};

use super::mgmt_ui::{
    ResidualSectionSelectors, SplitLayoutRefs, VirtualList, compact_home_path, make_small_spinner,
    measure_btn_w, render_residual_section, split_card_widths, user_home,
};
use super::*;

pub(super) struct UninstallVirtualRow {
    pub tag: isize,
    pub name: String,
    pub sub: String,
    pub size_str: String,
    pub bundle_id: String,
    pub path: PathBuf,
    pub selected: bool,
    pub show_sep: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum UninstallFilter {
    #[default]
    All,
    WithResiduals,
    Running,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum UninstallSort {
    #[default]
    Size,
    Name,
}

#[derive(Default)]
pub(super) struct UninstallPaneState {
    pub report: Option<AppInventoryReport>,
    pub busy: bool,
    pub busy_removing: bool,
    pub cancel: Option<Arc<AtomicBool>>,
    pub live_detail: Option<Arc<Mutex<String>>>,
    pub live_status_lbl: Option<Retained<NSTextField>>,
    pub poll_gen: u64,
    pub filter: UninstallFilter,
    pub sort: UninstallSort,
    pub query: String,
    pub selected_path: Option<PathBuf>,
    pub list_paths: Vec<PathBuf>,
    pub include_app: bool,
    pub selected_residuals: HashSet<PathBuf>,
    pub residual_paths_in_view: Vec<PathBuf>,
    pub remove_mode: RemoveMode,
    pub mode_menu_anchor: Option<Retained<MistSplitActionButton>>,
    pub sort_btn: Option<Retained<MistCapsuleButton>>,
    pub body_host: Option<Retained<MistFlippedView>>,
    pub list_scroll_y: f64,
    pub list_scroll_view: Option<Retained<NSScrollView>>,
    pub virtual_list: Option<VirtualList<UninstallVirtualRow>>,
    pub split_layout: Option<SplitLayoutRefs>,
}

impl HubWindowController {
    pub(super) fn detach_uninstall_list(&self) {
        let observer: &AnyObject = self;
        if let Ok(mut st) = self.ivars().uninstall.try_borrow_mut() {
            if let Some(mut vl) = st.virtual_list.take() {
                vl.detach(observer);
            }
            st.split_layout = None;
        }
    }

    pub(super) fn update_uninstall_list_rows(&self, mtm: MainThreadMarker) {
        let target: &AnyObject = self;
        let Ok(mut st) = self.ivars().uninstall.try_borrow_mut() else {
            return;
        };
        if let Some(ref mut vl) = st.virtual_list {
            vl.sync_visible(|item, y, h, w| build_uninstall_row(item, y, h, w, target, mtm));
        }
    }

    pub(super) fn relayout_uninstall_pane(&self, mtm: MainThreadMarker) -> bool {
        let (pane_w, win_h, pad_x, card_w) = self.split_pane_metrics();
        let body_y = 104.0;
        let body_h = (win_h - body_y - 18.0).max(260.0);
        let target: &AnyObject = self;
        let Ok(mut st) = self.ivars().uninstall.try_borrow_mut() else {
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
                build_uninstall_row(item, y, h, w, target, mtm)
            });
        }
        true
    }
    pub(super) fn uninstall_app_count(&self) -> usize {
        self.ivars()
            .uninstall
            .borrow()
            .report
            .as_ref()
            .map_or(0, |r| r.apps.len())
    }

    pub(super) fn maybe_lazy_scan_uninstall(&self) {
        let should_scan = {
            let st = self.ivars().uninstall.borrow();
            st.report.is_none() && !st.busy
        };
        if should_scan {
            self.launch_uninstall_scan();
        }
    }

    fn start_uninstall_progress_ticker(&self) {
        let next_gen = {
            let mut st = self.ivars().uninstall.borrow_mut();
            st.poll_gen = st.poll_gen.wrapping_add(1);
            st.poll_gen
        };
        self.schedule_uninstall_progress_tick(next_gen);
    }

    fn schedule_uninstall_progress_tick(&self, tick_gen: u64) {
        let Ok(when) = DispatchTime::try_from(Duration::from_millis(100)) else {
            return;
        };
        let _ = DispatchQueue::main().after(when, move || {
            ACTIVE_CONTROLLER.with(|cell| {
                let Some(ref ctrl) = *cell.borrow() else {
                    return;
                };
                let still_busy = {
                    let st = ctrl.ivars().uninstall.borrow();
                    if st.poll_gen != tick_gen || !st.busy {
                        false
                    } else {
                        if let (Some(lbl), Some(detail)) = (&st.live_status_lbl, &st.live_detail)
                            && let Ok(txt) = detail.lock()
                            && !txt.is_empty()
                        {
                            lbl.setStringValue(&NSString::from_str(&txt));
                        }
                        true
                    }
                };
                if still_busy {
                    ctrl.schedule_uninstall_progress_tick(tick_gen);
                }
            });
        });
    }

    pub(super) fn launch_uninstall_scan(&self) {
        let curated: HashMap<String, Vec<String>> = {
            let catalog = self.ivars().catalog.borrow();
            let mut map = HashMap::new();
            for spec in catalog.iter() {
                if !spec.residual_paths.is_empty() {
                    map.insert(
                        spec.bundle_id.to_ascii_lowercase(),
                        spec.residual_paths.clone(),
                    );
                }
            }
            map
        };
        let lang = self.ivars().lang.get();
        let home = user_home();
        {
            let mut st = self.ivars().uninstall.borrow_mut();
            if st.busy {
                return;
            }
            st.busy = true;
            st.busy_removing = false;
            let cancel = Arc::new(AtomicBool::new(false));
            let detail = Arc::new(Mutex::new(
                lang.pick(
                    "正在扫描已安装应用与绑定残留…",
                    "Scanning installed apps & leftovers…",
                )
                .to_string(),
            ));
            st.cancel = Some(Arc::clone(&cancel));
            st.live_detail = Some(Arc::clone(&detail));
            ACTIVE_TASK_COUNT.fetch_add(1, Ordering::SeqCst);

            let detail_bg = Arc::clone(&detail);
            std::thread::spawn(move || {
                let report = objc2::rc::autoreleasepool(|_| {
                    app_inventory::scan_installed_apps(
                        &home,
                        MISTHUB_BUNDLE_ID,
                        &curated,
                        &cancel,
                        |name, done, total| {
                            if let Ok(mut d) = detail_bg.lock() {
                                *d = match lang {
                                    Lang::Zh => format!("正在分析 ({done}/{total}) · {name}"),
                                    Lang::En => format!("Analyzing ({done}/{total}) · {name}"),
                                };
                            }
                        },
                    )
                });
                let was_cancelled = cancel.load(Ordering::Relaxed);
                DispatchQueue::main().exec_async(move || {
                    ACTIVE_TASK_COUNT.fetch_sub(1, Ordering::SeqCst);
                    ACTIVE_CONTROLLER.with(|cell| {
                        let Some(ref ctrl) = *cell.borrow() else {
                            return;
                        };
                        {
                            let mut st = ctrl.ivars().uninstall.borrow_mut();
                            st.busy = false;
                            st.cancel = None;
                            st.live_detail = None;
                            st.poll_gen = st.poll_gen.wrapping_add(1);
                            if !was_cancelled {
                                // Keep selection if still present; otherwise auto-select first app.
                                let prev = st.selected_path.clone();
                                let keep = prev
                                    .as_ref()
                                    .and_then(|p| report.apps.iter().find(|a| &a.path == p));
                                if let Some(app) = keep {
                                    let valid: HashSet<PathBuf> =
                                        app.residuals.iter().map(|r| r.path.clone()).collect();
                                    st.selected_residuals.retain(|p| valid.contains(p));
                                } else if let Some(first) = report.apps.first() {
                                    st.selected_path = Some(first.path.clone());
                                    st.include_app = true;
                                    st.selected_residuals =
                                        first.residuals.iter().map(|r| r.path.clone()).collect();
                                } else {
                                    st.selected_path = None;
                                    st.include_app = false;
                                    st.selected_residuals.clear();
                                }
                                st.report = Some(report);
                            }
                        }
                        if was_cancelled {
                            let lang = ctrl.ivars().lang.get();
                            ctrl.show_toast(
                                lang.pick("已取消应用扫描", "App scan cancelled"),
                                ToastTone::Info,
                            );
                        }
                        ctrl.rebuild_ui();
                        ctrl.terminate_if_window_closed_and_idle();
                    });
                });
            });
        }
        self.rebuild_ui();
        self.start_uninstall_progress_ticker();
    }

    pub(super) fn uninstall_cancel_scan(&self) {
        if let Some(ref c) = self.ivars().uninstall.borrow().cancel {
            c.store(true, Ordering::SeqCst);
        }
    }

    pub(super) fn uninstall_save_scroll(&self) {
        let mut st = self.ivars().uninstall.borrow_mut();
        if let Some(ref sv) = st.list_scroll_view {
            st.list_scroll_y = sv.contentView().bounds().origin.y.max(0.0);
        }
    }

    pub(super) fn handle_uninstall_filter(&self, idx: isize) {
        {
            let mut st = self.ivars().uninstall.borrow_mut();
            st.filter = match idx {
                1 => UninstallFilter::WithResiduals,
                2 => UninstallFilter::Running,
                _ => UninstallFilter::All,
            };
            st.list_scroll_y = 0.0;
        }
        self.rebuild_ui();
    }

    pub(super) fn handle_uninstall_sort_menu(&self) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let Some(anchor) = self.ivars().uninstall.borrow().sort_btn.clone() else {
            return;
        };
        let lang = self.ivars().lang.get();
        let cur = self.ivars().uninstall.borrow().sort;
        let menu = NSMenu::new(mtm);
        let target: &AnyObject = self;
        for (tag, title, checked) in [
            (
                0isize,
                lang.pick("按占用空间排序", "Sort by Size"),
                cur == UninstallSort::Size,
            ),
            (
                1isize,
                lang.pick("按名称 A–Z 排序", "Sort by Name"),
                cur == UninstallSort::Name,
            ),
        ] {
            unsafe {
                let item = NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &NSString::from_str(title),
                    Some(objc2::sel!(hubUninstallSortPick:)),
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
        popup_menu_inside_window(&menu, &anchor, &self.ivars().window);
    }

    pub(super) fn handle_uninstall_sort_pick(&self, tag: isize) {
        let next = if tag == 1 {
            UninstallSort::Name
        } else {
            UninstallSort::Size
        };
        let changed = {
            let mut st = self.ivars().uninstall.borrow_mut();
            if st.sort == next {
                false
            } else {
                st.sort = next;
                st.list_scroll_y = 0.0;
                true
            }
        };
        if changed {
            self.rebuild_ui();
        }
    }

    pub(super) fn handle_uninstall_search(&self, sender: &NSSearchField) {
        let q = sender.stringValue().to_string();
        {
            let mut st = self.ivars().uninstall.borrow_mut();
            if st.query == q {
                return;
            }
            st.query = q;
            st.list_scroll_y = 0.0;
        }
        if let Some(mtm) = MainThreadMarker::new()
            && self.rebuild_uninstall_body_only(mtm)
        {
            return;
        }
        self.rebuild_ui();
    }

    pub(super) fn handle_uninstall_select_app(&self, idx: isize) {
        self.uninstall_save_scroll();
        let changed = {
            let mut st = self.ivars().uninstall.borrow_mut();
            let Some(path) = usize::try_from(idx)
                .ok()
                .and_then(|u| st.list_paths.get(u).cloned())
            else {
                return;
            };
            if st.selected_path.as_ref() == Some(&path) {
                false
            } else {
                let residuals: HashSet<PathBuf> = st
                    .report
                    .as_ref()
                    .and_then(|r| r.apps.iter().find(|a| a.path == path))
                    .map(|a| a.residuals.iter().map(|r| r.path.clone()).collect())
                    .unwrap_or_default();
                st.selected_path = Some(path);
                st.include_app = true;
                st.selected_residuals = residuals;
                true
            }
        };
        if changed {
            self.rebuild_ui();
        }
    }

    pub(super) fn handle_uninstall_toggle_app(&self, sender: &NSButton) {
        let on = sender.state() == NSControlStateValueOn;
        self.ivars().uninstall.borrow_mut().include_app = on;
        self.rebuild_ui();
    }

    pub(super) fn handle_uninstall_toggle_residual(&self, sender: &NSButton) {
        let idx = sender.tag();
        let on = sender.state() == NSControlStateValueOn;
        {
            let mut st = self.ivars().uninstall.borrow_mut();
            if let Ok(u) = usize::try_from(idx)
                && let Some(p) = st.residual_paths_in_view.get(u).cloned()
            {
                if on {
                    st.selected_residuals.insert(p);
                } else {
                    st.selected_residuals.remove(&p);
                }
            }
        }
        self.rebuild_ui();
    }

    pub(super) fn handle_uninstall_toggle_all_residuals(&self) {
        {
            let mut st = self.ivars().uninstall.borrow_mut();
            let all = st.residual_paths_in_view.clone();
            let all_selected =
                !all.is_empty() && all.iter().all(|p| st.selected_residuals.contains(p));
            if all_selected {
                st.selected_residuals.clear();
            } else {
                st.selected_residuals = all.into_iter().collect();
            }
        }
        self.rebuild_ui();
    }

    pub(super) fn handle_uninstall_reveal_app(&self) {
        if let Some(ref p) = self.ivars().uninstall.borrow().selected_path {
            let _ = reveal_in_finder(p);
        }
    }

    pub(super) fn handle_uninstall_reveal_residual(&self, idx: isize) {
        if let Ok(u) = usize::try_from(idx)
            && let Some(p) = self
                .ivars()
                .uninstall
                .borrow()
                .residual_paths_in_view
                .get(u)
                .cloned()
        {
            let _ = reveal_in_finder(&p);
        }
    }

    pub(super) fn handle_uninstall_mode_menu(&self) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let Some(anchor) = self.ivars().uninstall.borrow().mode_menu_anchor.clone() else {
            return;
        };
        let lang = self.ivars().lang.get();
        let cur = self.ivars().uninstall.borrow().remove_mode;
        let menu = NSMenu::initWithTitle(
            NSMenu::alloc(mtm),
            &NSString::from_str(lang.pick("清理方式", "Clean Mode")),
        );
        let target: &AnyObject = self;

        for (tag, title, checked) in [
            (
                0isize,
                lang.pick("移至废纸篓（可恢复）", "Move to Trash (Recoverable)"),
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
                    Some(objc2::sel!(hubUninstallPickMode:)),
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

    pub(super) fn handle_uninstall_pick_mode(&self, tag: isize) {
        let mode = if tag == 1 {
            RemoveMode::Permanent
        } else {
            RemoveMode::Trash
        };
        self.ivars().uninstall.borrow_mut().remove_mode = mode;
        self.rebuild_ui();
    }

    pub(super) fn handle_uninstall_execute(&self) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let lang = self.ivars().lang.get();
        let (app, include_app, selected_res, mode) = {
            let st = self.ivars().uninstall.borrow();
            if st.busy {
                return;
            }
            let Some(ref sel_path) = st.selected_path else {
                return;
            };
            let Some(app) = st
                .report
                .as_ref()
                .and_then(|r| r.apps.iter().find(|a| &a.path == sel_path))
                .cloned()
            else {
                return;
            };
            let selected_res: Vec<PathBuf> = app
                .residuals
                .iter()
                .filter(|r| st.selected_residuals.contains(&r.path))
                .map(|r| r.path.clone())
                .collect();
            (app, st.include_app, selected_res, st.remove_mode)
        };

        if !include_app && selected_res.is_empty() {
            self.show_toast(
                lang.pick(
                    "请至少勾选应用本体或一项残留数据",
                    "Select the app or at least one leftover item",
                ),
                ToastTone::Info,
            );
            return;
        }

        let sel_count = usize::from(include_app) + selected_res.len();
        let sel_bytes: u64 = (if include_app { app.app_bytes } else { 0 })
            + app
                .residuals
                .iter()
                .filter(|r| selected_res.contains(&r.path))
                .map(|r| r.bytes)
                .sum::<u64>();
        let running = app_inventory::is_bundle_running(&app.bundle_id);

        let (title, body, ok_btn, style) = match mode {
            RemoveMode::Trash => (
                match lang {
                    Lang::Zh => format!("将「{}」所选 {sel_count} 项移至废纸篓？", app.name),
                    Lang::En => format!(
                        "Move {sel_count} selected item(s) for {} to Trash?",
                        app.name
                    ),
                },
                match lang {
                    Lang::Zh => format!(
                        "预计释放 {}。{}{}\n\n所有文件均安全移入系统废纸篓，清倒前可随时还原。",
                        format_file_size(sel_bytes),
                        if include_app {
                            "包含应用程序本体与已勾选的绑定数据。"
                        } else {
                            "仅清理已勾选的关联残留，保留应用本体。"
                        },
                        if running {
                            "\n检测到该应用当前正在运行，确认后将先尝试安全退出。"
                        } else {
                            ""
                        }
                    ),
                    Lang::En => format!(
                        "Estimated space freed: {}. {}\n\nItems are moved safely to macOS Trash and can be restored before emptying.",
                        format_file_size(sel_bytes),
                        if running {
                            "The app is currently running and will be asked to quit first."
                        } else {
                            ""
                        }
                    ),
                },
                if running {
                    lang.pick("退出并移至废纸篓", "Quit & Move to Trash")
                } else {
                    lang.pick("移至废纸篓", "Move to Trash")
                },
                NSAlertStyle::Informational,
            ),
            RemoveMode::Permanent => (
                match lang {
                    Lang::Zh => format!("彻底清理「{}」所选 {sel_count} 项？", app.name),
                    Lang::En => format!("Permanently delete {sel_count} item(s) for {}?", app.name),
                },
                match lang {
                    Lang::Zh => format!(
                        "警告：彻底清理将直接永久删除所选文件与目录（预计释放 {}），不会经过废纸篓且无法恢复！{}",
                        format_file_size(sel_bytes),
                        if running {
                            "\n\n检测到该应用正在运行，确认后将先尝试安全退出。"
                        } else {
                            ""
                        }
                    ),
                    Lang::En => format!(
                        "Warning: Permanent deletion removes selected files immediately ({}) without using Trash and CANNOT be undone.{}",
                        format_file_size(sel_bytes),
                        if running {
                            "\n\nThe app is currently running and will be asked to quit first."
                        } else {
                            ""
                        }
                    ),
                },
                lang.pick("确认彻底清理", "Delete Permanently"),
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

        {
            let mut st = self.ivars().uninstall.borrow_mut();
            st.busy = true;
            st.busy_removing = true;
            let detail = Arc::new(Mutex::new(match lang {
                Lang::Zh => format!("正在清理 {}…", app.name),
                Lang::En => format!("Removing {}…", app.name),
            }));
            st.live_detail = Some(detail);
            ACTIVE_TASK_COUNT.fetch_add(1, Ordering::SeqCst);
        }
        self.rebuild_ui();

        let app_name = app.name.clone();
        std::thread::spawn(move || {
            let summary = objc2::rc::autoreleasepool(|_| {
                app_inventory::remove_app_and_residuals(
                    &app,
                    include_app,
                    &selected_res,
                    mode,
                    true,
                )
            });
            DispatchQueue::main().exec_async(move || {
                ACTIVE_TASK_COUNT.fetch_sub(1, Ordering::SeqCst);
                ACTIVE_CONTROLLER.with(|cell| {
                    let Some(ref ctrl) = *cell.borrow() else {
                        return;
                    };
                    let lang = ctrl.ivars().lang.get();
                    {
                        let mut st = ctrl.ivars().uninstall.borrow_mut();
                        st.busy = false;
                        st.busy_removing = false;
                        st.live_detail = None;
                        st.remove_mode = RemoveMode::Trash;
                    }
                    {
                        let mut bst = ctrl.ivars().brew.borrow_mut();
                        bst.cask_residuals.clear();
                        bst.selected_residuals.clear();
                    }
                    ctrl.rescan_local_state();
                    if summary.failures.is_empty() {
                        let verb = if mode == RemoveMode::Permanent {
                            lang.pick("已彻底清理", "Permanently deleted")
                        } else {
                            lang.pick("已移至废纸篓", "Moved to Trash")
                        };
                        ctrl.show_toast(
                            &format!(
                                "{verb} {app_name}（{} 项，释放 {}）",
                                summary.removed_count,
                                format_file_size(summary.freed_bytes)
                            ),
                            ToastTone::Success,
                        );
                    } else if let Some(mtm) = MainThreadMarker::new() {
                        let fail_lines: Vec<String> = summary
                            .failures
                            .iter()
                            .take(6)
                            .map(|f| format!("• {}：{}", f.path.display(), f.reason))
                            .collect();
                        show_alert(
                            &match lang {
                                Lang::Zh => format!("{} 部分项目未能移除", app_name),
                                Lang::En => {
                                    format!("Some items for {} could not be removed", app_name)
                                }
                            },
                            &format!(
                                "{}\n\n{}",
                                match lang {
                                    Lang::Zh => format!(
                                        "已移除 {} 项（释放 {}），以下 {} 项被安全保留：",
                                        summary.removed_count,
                                        format_file_size(summary.freed_bytes),
                                        summary.failures.len()
                                    ),
                                    Lang::En => format!(
                                        "Removed {} item(s) ({}), {} item(s) kept:",
                                        summary.removed_count,
                                        format_file_size(summary.freed_bytes),
                                        summary.failures.len()
                                    ),
                                },
                                fail_lines.join("\n")
                            ),
                            NSAlertStyle::Warning,
                            lang.pick("好", "OK"),
                            mtm,
                        );
                    }
                    ctrl.launch_uninstall_scan();
                    ctrl.terminate_if_window_closed_and_idle();
                });
            });
        });
    }

    // -----------------------------------------------------------------------
    // Native MistHub Rendering
    // -----------------------------------------------------------------------

    pub(super) fn build_uninstall_pane(&self, host: &MistFlippedView, mtm: MainThreadMarker) {
        let lang = self.ivars().lang.get();
        let target: &AnyObject = self;
        let (pane_w, win_h, pad_x, card_w) = self.split_pane_metrics();
        self.detach_uninstall_list();

        {
            let mut st = self.ivars().uninstall.borrow_mut();
            st.live_status_lbl = None;
            st.mode_menu_anchor = None;
            st.sort_btn = None;
            st.list_scroll_view = None;
            st.list_paths.clear();
            st.residual_paths_in_view.clear();
        }

        let (busy, busy_removing, report_opt, filter, sort, query) = {
            let st = self.ivars().uninstall.borrow();
            (
                st.busy,
                st.busy_removing,
                st.report.clone(),
                st.filter,
                st.sort,
                st.query.clone(),
            )
        };

        // 1. Unified Row 1 Header (exact parity with Homebrew: Title + Live Status Dot / In-Place Spinner + Right CTA)
        let title_lbl = make_bold_title(lang.pick("应用卸载", "App Uninstaller"), 24.0, mtm);
        title_lbl.sizeToFit();
        let tw = title_lbl.frame().size.width.ceil();
        title_lbl.setFrame(CGRect::new(
            CGPoint::new(pad_x, 22.0),
            CGSize::new(tw + 6.0, 30.0),
        ));
        host.addSubview(&title_lbl);

        // Top-right action: Cancel while scanning, or Rescan when idle
        let mut rx = pane_w - pad_x;
        if busy && !busy_removing {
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
                objc2::sel!(hubUninstallCancel:),
                mtm,
            );
            cancel_btn.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
            host.addSubview(&cancel_btn);
        } else {
            let scan_title = lang.pick("重新扫描", "Rescan");
            let scan_w = measure_btn_w(scan_title, 12.0, mtm);
            rx -= scan_w;
            let scan_btn = MistCapsuleButton::new(
                scan_title,
                CGRect::new(CGPoint::new(rx, 24.0), CGSize::new(scan_w, 28.0)),
                CapsuleTone::SoftNeutral,
                12.0,
                0,
                target,
                objc2::sel!(hubUninstallRescan:),
                mtm,
            );
            scan_btn.set_enabled(!busy);
            scan_btn.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
            host.addSubview(&scan_btn);
        }

        // Inline Live Status in Row 1 (swaps in-place to Spinner while scanning/removing — zero Row 2 jitter!)
        let status_x = pad_x + tw + 14.0;
        let status_w = (rx - status_x - 10.0).max(0.0);
        if status_w > 70.0 {
            if busy {
                let spin = make_small_spinner(
                    CGRect::new(CGPoint::new(status_x, 30.0), CGSize::new(16.0, 16.0)),
                    mtm,
                );
                host.addSubview(&spin);
                let txt = self
                    .ivars()
                    .uninstall
                    .borrow()
                    .live_detail
                    .as_ref()
                    .and_then(|d| d.lock().ok().map(|s| s.clone()))
                    .unwrap_or_else(|| lang.pick("扫描中…", "Scanning…").to_string());
                let lbl =
                    make_colored_label(&txt, 12.0, false, &NSColor::secondaryLabelColor(), mtm);
                lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
                lbl.setFrame(CGRect::new(
                    CGPoint::new(status_x + 22.0, 30.5),
                    CGSize::new((status_w - 22.0).max(40.0), 16.0),
                ));
                lbl.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
                host.addSubview(&lbl);
                self.ivars().uninstall.borrow_mut().live_status_lbl = Some(lbl);
            } else if let Some(ref rep) = report_opt {
                let res_apps = rep.apps.iter().filter(|a| !a.residuals.is_empty()).count();
                let total_sz: u64 = rep.apps.iter().map(InstalledAppEntry::total_bytes).sum();
                let dot = MistCardView::new(
                    CGRect::new(CGPoint::new(status_x, 35.0), CGSize::new(7.0, 7.0)),
                    SurfaceStyle::StatusDot(DotTone::Green),
                    false,
                    mtm,
                );
                host.addSubview(&dot);

                let sum_txt = match lang {
                    Lang::Zh => format!(
                        "{} 款应用 · {res_apps} 款含残留 · 共占用 {}",
                        rep.apps.len(),
                        format_file_size(total_sz)
                    ),
                    Lang::En => format!(
                        "{} apps · {res_apps} with leftovers · {}",
                        rep.apps.len(),
                        format_file_size(total_sz)
                    ),
                };
                let sl =
                    make_colored_label(&sum_txt, 12.0, false, &NSColor::secondaryLabelColor(), mtm);
                sl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
                sl.setFrame(CGRect::new(
                    CGPoint::new(status_x + 13.0, 30.5),
                    CGSize::new((status_w - 13.0).max(40.0), 16.0),
                ));
                sl.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
                host.addSubview(&sl);
            }
        }

        // 2. Unified Row 2 Control Bar: Sequoia Segmented Tabs + Search + Compact Sort Dropdown (y = 64..92)
        let row_y = 64.0;
        let seg_labels = [
            lang.pick("全部应用", "All Apps"),
            lang.pick("含残留", "Leftovers"),
            lang.pick("运行中", "Running"),
        ];
        let seg_idx = match filter {
            UninstallFilter::All => 0,
            UninstallFilter::WithResiduals => 1,
            UninstallFilter::Running => 2,
        };
        let seg_w = 234.0;
        let seg = make_apple_segmented_tabs(
            &seg_labels,
            seg_idx,
            CGRect::new(CGPoint::new(pad_x, row_y), CGSize::new(seg_w, 28.0)),
            target,
            objc2::sel!(hubUninstallFilter:),
            mtm,
        );
        host.addSubview(&seg);

        let (sort_label, sort_active) = match sort {
            UninstallSort::Size => (lang.pick("按占用 ▾", "By Size ▾"), false),
            UninstallSort::Name => (lang.pick("按名称 ▾", "By Name ▾"), true),
        };
        let mut srx = pane_w - pad_x;
        let sw = (measure_btn_w(sort_label, 11.5, mtm) - 6.0).max(68.0);
        srx -= sw;
        let sort_btn = MistCapsuleButton::new(
            sort_label,
            CGRect::new(CGPoint::new(srx, row_y + 1.0), CGSize::new(sw, 26.0)),
            if sort_active {
                CapsuleTone::SoftAccent
            } else {
                CapsuleTone::SoftNeutral
            },
            11.5,
            0,
            target,
            objc2::sel!(hubUninstallSortMenu:),
            mtm,
        );
        sort_btn.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
        self.ivars().uninstall.borrow_mut().sort_btn = Some(sort_btn.clone());
        host.addSubview(&sort_btn);
        srx -= 8.0;

        let min_left = pad_x + seg_w + 14.0;
        let sf_w = (srx - min_left).clamp(150.0, 240.0);
        srx -= sf_w;
        let sf = NSSearchField::initWithFrame(
            NSSearchField::alloc(mtm),
            CGRect::new(CGPoint::new(srx, row_y), CGSize::new(sf_w, 28.0)),
        );
        sf.setStringValue(&NSString::from_str(&query));
        sf.setPlaceholderString(Some(&NSString::from_str(
            lang.pick("搜索应用名称或 Bundle ID…", "Search app name or Bundle ID…"),
        )));
        sf.setSendsSearchStringImmediately(true);
        sf.setSendsWholeSearchString(false);
        unsafe {
            sf.setTarget(Some(target));
            sf.setAction(Some(objc2::sel!(hubUninstallSearch:)));
        }
        sf.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
        host.addSubview(&sf);

        // 3. Master-Detail Body inside dedicated body_host so search typing never drops focus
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
        self.ivars().uninstall.borrow_mut().body_host = Some(body_host.clone());
        self.render_uninstall_body(&body_host, pad_x, card_w, body_h, mtm);
    }

    fn rebuild_uninstall_body_only(&self, mtm: MainThreadMarker) -> bool {
        let Some(body_host) = self.ivars().uninstall.borrow().body_host.clone() else {
            return false;
        };
        let (_, win_h, pad_x, card_w) = self.split_pane_metrics();
        let body_h = (win_h - 104.0 - 18.0).max(260.0);
        self.detach_uninstall_list();
        clear_subviews(&body_host);
        self.render_uninstall_body(&body_host, pad_x, card_w, body_h, mtm);
        true
    }

    fn render_uninstall_body(
        &self,
        body_host: &MistFlippedView,
        pad_x: f64,
        card_w: f64,
        body_h: f64,
        mtm: MainThreadMarker,
    ) {
        let lang = self.ivars().lang.get();
        let target: &AnyObject = self;
        let home = user_home();
        let (busy, report_opt, filter, sort, query, remove_mode) = {
            let mut st = self.ivars().uninstall.borrow_mut();
            st.mode_menu_anchor = None;
            st.list_scroll_view = None;
            st.list_paths.clear();
            st.residual_paths_in_view.clear();
            (
                st.busy,
                st.report.clone(),
                st.filter,
                st.sort,
                st.query.clone(),
                st.remove_mode,
            )
        };

        let Some(ref rep) = report_opt else {
            let empty = MistCardView::new(
                CGRect::new(CGPoint::new(pad_x, 0.0), CGSize::new(card_w, 180.0)),
                SurfaceStyle::ElevatedCard,
                false,
                mtm,
            );
            let t = make_bold_title(
                if busy {
                    lang.pick(
                        "正在扫描本机已安装应用与绑定残留…",
                        "Scanning installed apps & bound leftovers…",
                    )
                } else {
                    lang.pick("点击扫描本机已安装应用", "Scan Installed Applications")
                },
                15.5,
                mtm,
            );
            t.setAlignment(NSTextAlignment::Center);
            t.setFrame(CGRect::new(
                CGPoint::new(24.0, 50.0),
                CGSize::new(card_w - 48.0, 22.0),
            ));
            empty.addSubview(&t);

            let sub = make_colored_label(
                lang.pick(
                    "只读分析 /Applications 与 ~/Applications 及 ~/Library 绑定数据，自动保护社交聊天记录与多副本共享配置。",
                    "Read-only scan of /Applications, ~/Applications and bound ~/Library data with social-data and multi-copy safety guards.",
                ),
                12.0,
                false,
                &NSColor::secondaryLabelColor(),
                mtm,
            );
            sub.setAlignment(NSTextAlignment::Center);
            sub.setFrame(CGRect::new(
                CGPoint::new(36.0, 78.0),
                CGSize::new(card_w - 72.0, 18.0),
            ));
            empty.addSubview(&sub);

            if !busy {
                let bw = 118.0;
                let btn = MistCapsuleButton::new(
                    lang.pick("开始扫描", "Scan Now"),
                    CGRect::new(
                        CGPoint::new((card_w - bw) * 0.5, 114.0),
                        CGSize::new(bw, 30.0),
                    ),
                    CapsuleTone::PrimaryAccent,
                    12.5,
                    0,
                    target,
                    objc2::sel!(hubUninstallRescan:),
                    mtm,
                );
                empty.addSubview(&btn);
            }
            body_host.addSubview(&empty);
            return;
        };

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

        // Filtered app list
        let q_low = query.trim().to_ascii_lowercase();
        let mut apps: Vec<&InstalledAppEntry> = rep
            .apps
            .iter()
            .filter(|a| {
                let f_ok = match filter {
                    UninstallFilter::All => true,
                    UninstallFilter::WithResiduals => !a.residuals.is_empty(),
                    UninstallFilter::Running => a.is_running,
                };
                let q_ok = q_low.is_empty()
                    || a.name.to_ascii_lowercase().contains(&q_low)
                    || a.bundle_id.to_ascii_lowercase().contains(&q_low);
                f_ok && q_ok
            })
            .collect();
        match sort {
            UninstallSort::Size => apps.sort_by(|a, b| {
                b.total_bytes().cmp(&a.total_bytes()).then_with(|| {
                    a.name
                        .to_ascii_lowercase()
                        .cmp(&b.name.to_ascii_lowercase())
                })
            }),
            UninstallSort::Name => apps.sort_by(|a, b| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            }),
        }

        let mut selected_path = self.ivars().uninstall.borrow().selected_path.clone();
        if selected_path
            .as_ref()
            .is_none_or(|p| !apps.iter().any(|a| &a.path == p))
        {
            selected_path = apps.first().map(|a| a.path.clone());
            if let Some(first) = apps.first() {
                let mut st = self.ivars().uninstall.borrow_mut();
                st.selected_path = selected_path.clone();
                st.include_app = true;
                st.selected_residuals = first.residuals.iter().map(|r| r.path.clone()).collect();
            }
        }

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

        let mut list_paths = Vec::with_capacity(apps.len());
        let mut virtual_items: Vec<(f64, f64, UninstallVirtualRow)> =
            Vec::with_capacity(apps.len());
        let mut ly = 6.0;
        let row_h = 56.0;
        for (i, app) in apps.iter().enumerate() {
            let is_sel = selected_path.as_ref() == Some(&app.path);
            list_paths.push(app.path.clone());

            let sz_str = format_file_size(app.total_bytes());
            let name_txt = if app.is_running {
                format!("{} · {}", app.name, lang.pick("运行中", "Running"))
            } else {
                app.name.clone()
            };
            let sub_txt = if !app.residuals.is_empty() {
                match lang {
                    Lang::Zh => format!(
                        "v{} · +{} 项关联数据 ({})",
                        app.version,
                        app.residuals.len(),
                        format_file_size(app.residual_bytes())
                    ),
                    Lang::En => format!(
                        "v{} · +{} leftovers ({})",
                        app.version,
                        app.residuals.len(),
                        format_file_size(app.residual_bytes())
                    ),
                }
            } else if !app.sole_owner {
                format!("v{} · {}", app.version, lang.pick("多副本", "Multi-copy"))
            } else {
                format!("v{} · {}", app.version, app.bundle_id)
            };

            virtual_items.push((
                ly,
                row_h,
                UninstallVirtualRow {
                    tag: i as isize,
                    name: name_txt,
                    sub: sub_txt,
                    size_str: sz_str,
                    bundle_id: app.bundle_id.clone(),
                    path: app.path.clone(),
                    selected: is_sel,
                    show_sep: i + 1 < apps.len(),
                },
            ));
            ly += row_h + 4.0;
        }
        if apps.is_empty() {
            let lbl = make_colored_label(
                lang.pick("没有匹配的已安装应用", "No matching installed apps"),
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

        let content_h = ly + 8.0;
        let doc_h = content_h.max(body_h - 12.0);
        list_doc.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(left_w, doc_h)));
        list_scroll.setDocumentView(Some(&list_doc));
        let saved_y = self.ivars().uninstall.borrow().list_scroll_y;
        if saved_y > 0.5 && doc_h > body_h - 12.0 {
            let max_y = (doc_h - (body_h - 12.0)).max(0.0);
            list_scroll
                .contentView()
                .scrollToPoint(CGPoint::new(0.0, saved_y.min(max_y)));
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
                objc2::sel!(hubUninstallListScrolled:),
            );
            vl.sync_visible(|item, y, h, w| build_uninstall_row(item, y, h, w, target, mtm));
            Some(vl)
        } else {
            None
        };

        {
            let mut st = self.ivars().uninstall.borrow_mut();
            st.list_paths = list_paths;
            st.list_scroll_view = Some(list_scroll);
            st.virtual_list = vlist.take();
        }

        // Right Detail & Residual Inspector
        let selected_app = selected_path
            .as_ref()
            .and_then(|p| apps.iter().copied().find(|a| &a.path == p));

        let Some(app) = selected_app else {
            let lbl = make_colored_label(
                lang.pick(
                    "在左侧选择一款应用查看绑定数据并卸载",
                    "Select an app to inspect its bound data",
                ),
                13.0,
                false,
                &NSColor::tertiaryLabelColor(),
                mtm,
            );
            lbl.setAlignment(NSTextAlignment::Center);
            lbl.setFrame(CGRect::new(
                CGPoint::new(20.0, (body_h - 20.0) * 0.5),
                CGSize::new(right_w - 40.0, 20.0),
            ));
            lbl.setAutoresizingMask(
                NSAutoresizingMaskOptions::ViewWidthSizable
                    | NSAutoresizingMaskOptions::ViewMinYMargin
                    | NSAutoresizingMaskOptions::ViewMaxYMargin,
            );
            right_card.addSubview(&lbl);
            self.ivars().uninstall.borrow_mut().split_layout = Some(SplitLayoutRefs {
                left_card,
                right_card,
                detail_scroll: None,
                detail_doc: None,
                detail_doc_min_h: 0.0,
            });
            return;
        };

        let (include_app, selected_res) = {
            let st = self.ivars().uninstall.borrow();
            (st.include_app, st.selected_residuals.clone())
        };

        let footer_h = 56.0;
        let scroll_h = (body_h - footer_h).max(160.0);
        let d_scroll = NSScrollView::initWithFrame(
            NSScrollView::alloc(mtm),
            CGRect::new(CGPoint::ZERO, CGSize::new(right_w, scroll_h)),
        );
        d_scroll.setDrawsBackground(false);
        d_scroll.setHasVerticalScroller(true);
        d_scroll.setAutohidesScrollers(true);
        d_scroll.setScrollerStyle(NSScrollerStyle::Overlay);
        d_scroll.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        let d_doc = MistFlippedView::new(
            CGRect::new(CGPoint::ZERO, CGSize::new(right_w, scroll_h)),
            mtm,
        );

        let pad = 20.0;
        let inner_w = right_w - pad * 2.0;
        let mut dy = 18.0;

        // App Header
        let iv = NSImageView::initWithFrame(
            NSImageView::alloc(mtm),
            CGRect::new(CGPoint::new(pad, dy), CGSize::new(48.0, 48.0)),
        );
        iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        if let Some(img) =
            resolve_app_icon(&format!("uninst-det:{}", app.bundle_id), Some(&app.path))
        {
            iv.setImage(Some(&img));
        }
        d_doc.addSubview(&iv);

        let rev_lbl = lang.pick("在访达中显示", "Reveal");
        let rev_w = measure_btn_w(rev_lbl, 11.5, mtm) - 4.0;
        let rev_btn = MistCapsuleButton::new(
            rev_lbl,
            CGRect::new(
                CGPoint::new(right_w - pad - rev_w, dy + 8.0),
                CGSize::new(rev_w, 26.0),
            ),
            CapsuleTone::SoftNeutral,
            11.5,
            0,
            target,
            objc2::sel!(hubUninstallRevealApp:),
            mtm,
        );
        rev_btn.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
        d_doc.addSubview(&rev_btn);

        let hdr_w = (right_w - pad - rev_w - (pad + 60.0) - 10.0).max(120.0);
        let nl = make_bold_title(&app.name, 17.5, mtm);
        nl.sizeToFit();
        let nw = nl.frame().size.width.ceil().min(hdr_w);
        nl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        nl.setFrame(CGRect::new(
            CGPoint::new(pad + 60.0, dy + 2.0),
            CGSize::new(nw + 4.0, 22.0),
        ));
        d_doc.addSubview(&nl);

        let is_brew_cask = self
            .ivars()
            .brew
            .borrow()
            .snapshot
            .as_ref()
            .is_some_and(|snap| {
                snap.packages
                    .iter()
                    .any(|p| p.app_path.as_ref() == Some(&app.path))
            });
        if is_brew_cask {
            let (bp, bpw) = make_pill(
                "Homebrew Cask",
                SurfaceStyle::Pill {
                    r: 0.0,
                    g: 0.478,
                    b: 1.0,
                    alpha: 0.14,
                },
                &NSColor::controlAccentColor(),
                CGPoint::new(pad + 60.0 + nw + 8.0, dy + 3.5),
                mtm,
            );
            if pad + 60.0 + nw + 8.0 + bpw <= right_w - pad - rev_w - 8.0 {
                d_doc.addSubview(&bp);
            }
        }

        let meta_sub = format!("v{} · {}", app.version, app.bundle_id);
        let ml = make_colored_label(&meta_sub, 11.5, false, &NSColor::secondaryLabelColor(), mtm);
        ml.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
        ml.setFrame(CGRect::new(
            CGPoint::new(pad + 60.0, dy + 26.0),
            CGSize::new(hdr_w, 16.0),
        ));
        ml.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        d_doc.addSubview(&ml);
        dy += 60.0;

        if app.is_running {
            let (pill, _) = make_pill(
                lang.pick(
                    "该应用正在运行，卸载时将先尝试安全退出",
                    "Currently running; will be asked to quit before uninstalling",
                ),
                SurfaceStyle::Pill {
                    r: 0.94,
                    g: 0.48,
                    b: 0.08,
                    alpha: 0.16,
                },
                &NSColor::systemOrangeColor(),
                CGPoint::new(pad, dy),
                mtm,
            );
            d_doc.addSubview(&pill);
            dy += 28.0;
        }

        // Section 1: App Bundle Checkbox Row
        let sec1 = make_colored_label(
            lang.pick("应用程序本体", "APPLICATION BUNDLE"),
            11.0,
            true,
            &NSColor::secondaryLabelColor(),
            mtm,
        );
        sec1.setFrame(CGRect::new(
            CGPoint::new(pad, dy),
            CGSize::new(inner_w, 15.0),
        ));
        d_doc.addSubview(&sec1);
        dy += 20.0;

        let app_box = MistCardView::new(
            CGRect::new(CGPoint::new(pad, dy), CGSize::new(inner_w, 44.0)),
            SurfaceStyle::CardFooterInset,
            false,
            mtm,
        );
        app_box.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        let app_cb = NSButton::initWithFrame(
            NSButton::alloc(mtm),
            CGRect::new(CGPoint::new(12.0, 12.0), CGSize::new(20.0, 20.0)),
        );
        app_cb.setButtonType(NSButtonType::Switch);
        app_cb.setTitle(&NSString::from_str(""));
        app_cb.setState(if include_app {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
        app_cb.setEnabled(!busy);
        unsafe {
            app_cb.setTarget(Some(target));
            app_cb.setAction(Some(objc2::sel!(hubUninstallToggleApp:)));
        }
        app_box.addSubview(&app_cb);

        let app_sz = make_colored_label(
            &format_file_size(app.app_bytes),
            12.0,
            true,
            &NSColor::labelColor(),
            mtm,
        );
        app_sz.setAlignment(NSTextAlignment::Right);
        app_sz.setFrame(CGRect::new(
            CGPoint::new(inner_w - 92.0, 13.0),
            CGSize::new(78.0, 17.0),
        ));
        app_sz.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
        app_box.addSubview(&app_sz);

        let app_p_str = compact_home_path(&app.path, &home);
        let app_pl = make_colored_label(&app_p_str, 12.5, false, &NSColor::labelColor(), mtm);
        app_pl.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
        app_pl.setFrame(CGRect::new(
            CGPoint::new(36.0, 13.0),
            CGSize::new((inner_w - 134.0).max(100.0), 17.0),
        ));
        app_pl.setToolTip(Some(&NSString::from_str(&app.path.to_string_lossy())));
        app_pl.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        app_box.addSubview(&app_pl);
        d_doc.addSubview(&app_box);
        dy += 58.0;

        // Section 2: Bound Residual Data (shared with Homebrew Cask detail view)
        let res_out = render_residual_section(
            &d_doc,
            app,
            &selected_res,
            &home,
            pad,
            right_w,
            dy,
            busy,
            lang,
            target,
            ResidualSectionSelectors {
                toggle_all: objc2::sel!(hubUninstallToggleAllRes:),
                toggle_one: objc2::sel!(hubUninstallToggleRes:),
                reveal_one: objc2::sel!(hubUninstallRevealRes:),
            },
            mtm,
        );
        dy = res_out.next_y;
        self.ivars().uninstall.borrow_mut().residual_paths_in_view = res_out.paths_in_view;

        let d_min_h = dy + 8.0;
        let d_total_h = d_min_h.max(scroll_h);
        d_doc.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(right_w, d_total_h)));
        d_scroll.setDocumentView(Some(&d_doc));
        right_card.addSubview(&d_scroll);

        // Pinned Bottom Action Bar wrapped in a bottom-anchored container for 120Hz live resize
        let footer_bar = MistFlippedView::new(
            CGRect::new(CGPoint::new(0.0, scroll_h), CGSize::new(right_w, footer_h)),
            mtm,
        );
        footer_bar.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewMinYMargin,
        );
        let sep = MistCardView::new(
            CGRect::new(CGPoint::ZERO, CGSize::new(right_w, 1.0)),
            SurfaceStyle::Hairline,
            false,
            mtm,
        );
        sep.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        footer_bar.addSubview(&sep);

        let sel_count = usize::from(include_app)
            + app
                .residuals
                .iter()
                .filter(|r| selected_res.contains(&r.path))
                .count();
        let sel_bytes: u64 = (if include_app { app.app_bytes } else { 0 })
            + app
                .residuals
                .iter()
                .filter(|r| selected_res.contains(&r.path))
                .map(|r| r.bytes)
                .sum::<u64>();

        let sum_text = if sel_count > 0 {
            let base = match lang {
                Lang::Zh => format!(
                    "已选 {sel_count} 项 · 预计释放 {}",
                    format_file_size(sel_bytes)
                ),
                Lang::En => format!(
                    "{sel_count} selected · {} to free",
                    format_file_size(sel_bytes)
                ),
            };
            if remove_mode == RemoveMode::Permanent {
                format!(
                    "{base} {}",
                    lang.pick("（彻底清理 · 不可恢复）", "(Permanent · Irreversible)")
                )
            } else {
                base
            }
        } else {
            lang.pick("未勾选任何项目", "Nothing selected").to_string()
        };
        let sum_color = if sel_count > 0 && remove_mode == RemoveMode::Permanent {
            NSColor::systemRedColor()
        } else {
            NSColor::secondaryLabelColor()
        };
        let (act_label, act_tip) = match remove_mode {
            RemoveMode::Trash => (
                lang.pick("移至废纸篓", "Move to Trash"),
                lang.pick(
                    "核对后移至废纸篓（可从废纸篓恢复）",
                    "Confirm and move to Trash (recoverable)",
                ),
            ),
            RemoveMode::Permanent => (
                lang.pick("彻底清理", "Delete Permanently"),
                lang.pick(
                    "二次确认后永久删除（不可恢复）",
                    "Confirm and delete permanently (irreversible)",
                ),
            ),
        };
        let menu_tip = lang.pick("选择清理方式（废纸篓 / 彻底清理）", "Choose removal mode");
        let split_w = (measure_btn_w(act_label, 12.5, mtm) + 28.0).max(132.0);
        let split_x = right_w - pad - split_w;

        let sum_lbl = make_colored_label(&sum_text, 12.0, true, &sum_color, mtm);
        sum_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        sum_lbl.setFrame(CGRect::new(
            CGPoint::new(pad, 19.0),
            CGSize::new((split_x - pad - 12.0).max(100.0), 18.0),
        ));
        sum_lbl.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        footer_bar.addSubview(&sum_lbl);

        // Unified Red Split Action Pill (left action + right chevron mode dropdown)
        let split_btn = MistSplitActionButton::new(
            act_label,
            act_tip,
            menu_tip,
            CGRect::new(CGPoint::new(split_x, 13.0), CGSize::new(split_w, 30.0)),
            12.5,
            0,
            target,
            objc2::sel!(hubUninstallExecute:),
            objc2::sel!(hubUninstallModeMenu:),
            mtm,
        );
        split_btn.set_enabled(!busy && sel_count > 0);
        split_btn.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
        footer_bar.addSubview(&split_btn);
        right_card.addSubview(&footer_bar);

        let mut st = self.ivars().uninstall.borrow_mut();
        st.mode_menu_anchor = Some(split_btn);
        st.split_layout = Some(SplitLayoutRefs {
            left_card,
            right_card,
            detail_scroll: Some(d_scroll),
            detail_doc: Some(d_doc),
            detail_doc_min_h: d_min_h,
        });
    }
}

fn build_uninstall_row(
    item: &UninstallVirtualRow,
    y: f64,
    h: f64,
    left_w: f64,
    target: &AnyObject,
    mtm: MainThreadMarker,
) -> Retained<MistFlippedView> {
    let row_w = (left_w - 16.0).max(160.0);
    let row = MistFlippedView::new(
        CGRect::new(CGPoint::new(8.0, y), CGSize::new(row_w, h)),
        mtm,
    );
    row.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);

    if item.selected {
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
    } else if item.show_sep {
        let sep = MistCardView::new(
            CGRect::new(
                CGPoint::new(50.0, h - 0.5),
                CGSize::new((row_w - 60.0).max(40.0), 0.5),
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
        CGRect::new(CGPoint::new(10.0, 12.0), CGSize::new(32.0, 32.0)),
    );
    iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
    if let Some(img) = resolve_app_icon(&format!("uninst:{}", item.bundle_id), Some(&item.path)) {
        iv.setImage(Some(&img));
    }
    row.addSubview(&iv);

    let sz_lbl = make_colored_label(
        &item.size_str,
        11.5,
        true,
        &NSColor::secondaryLabelColor(),
        mtm,
    );
    sz_lbl.setAlignment(NSTextAlignment::Right);
    sz_lbl.setFrame(CGRect::new(
        CGPoint::new(row_w - 78.0, 12.0),
        CGSize::new(68.0, 16.0),
    ));
    sz_lbl.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
    row.addSubview(&sz_lbl);

    let text_w = (row_w - 50.0 - 80.0).max(80.0);
    let nl = make_bold_title(&item.name, 13.0, mtm);
    nl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    nl.setFrame(CGRect::new(
        CGPoint::new(50.0, 10.0),
        CGSize::new(text_w, 17.0),
    ));
    nl.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
    row.addSubview(&nl);

    let sl = make_colored_label(&item.sub, 11.0, false, &NSColor::secondaryLabelColor(), mtm);
    sl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    sl.setFrame(CGRect::new(
        CGPoint::new(50.0, 30.0),
        CGSize::new((row_w - 60.0).max(80.0), 15.0),
    ));
    sl.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
    row.addSubview(&sl);

    let hit = make_transparent_hit_button(
        CGRect::new(CGPoint::ZERO, CGSize::new(row_w, h)),
        item.tag,
        mtm,
    );
    unsafe {
        hit.setTarget(Some(target));
        hit.setAction(Some(objc2::sel!(hubUninstallSelectApp:)));
    }
    hit.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
    row.addSubview(&hit);
    row
}
