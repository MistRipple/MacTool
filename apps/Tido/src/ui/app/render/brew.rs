//! Native Tahoe Liquid Glass master-detail view for `Mode::Brew` (Homebrew Manager).
//! Automatic on-demand lazy-loading, zero background polling, zero `sudo`, with accurate
//! Homebrew and local `.app` installation detection.
use super::*;
use crate::core::brew::{
    self, BrewCatalogItem, BrewInstallState, BrewKind, BrewPackage, BrewService, BrewServiceAction,
    BrewServiceStatus, BrewSnapshot,
};
use crate::ui::glass::{GlassModuleView, ModuleTone};

const BREW_ROW_H: f64 = 56.0;
const BREW_HEADER_H: f64 = 56.0;
const BREW_TOOLBAR_H: f64 = 38.0;
const BREW_SUBHEAD_H: f64 = 32.0;
const QUICK_QUERIES: [&str; 6] = [
    "claude", "raycast", "ffmpeg", "ripgrep", "ghostty", "ollama",
];

fn pkg_key(kind: BrewKind, name: &str) -> String {
    match kind {
        BrewKind::Formula => format!("f:{name}"),
        BrewKind::Cask => format!("c:{name}"),
    }
}

fn svc_key(name: &str) -> String {
    format!("s:{name}")
}

#[allow(clippy::too_many_arguments)]
fn make_chip(
    parent: &NSView,
    x: f64,
    y: f64,
    label: &str,
    active: bool,
    tag: isize,
    enabled: bool,
    target: &Controller,
    action: objc2::runtime::Sel,
) -> f64 {
    let m = parent.mtm();
    let lbl = make_mono_digit_label(label, 11.5, active, !active, m);
    lbl.setTextColor(Some(&*if active {
        NSColor::labelColor()
    } else {
        NSColor::secondaryLabelColor()
    }));
    lbl.sizeToFit();
    let tw = lbl.frame().size.width.ceil();
    let pad_x = if active { 10.0 } else { 7.0 };
    let chip_w = (tw + pad_x * 2.0).ceil();
    let chip_h = 24.0;

    if active {
        let pill = GlassModuleView::new(
            rect(x, y, chip_w, chip_h),
            chip_h * 0.5,
            ModuleTone::SoftPill,
            m,
        );
        parent.addSubview(&pill);
    }
    lbl.setFrame(rect(x + pad_x, y + 4.5, tw + 2.0, 15.0));
    parent.addSubview(&lbl);

    let hit = make_transparent_hit_button(rect(x, y, chip_w, chip_h), tag, m);
    hit.setEnabled(enabled);
    unsafe {
        hit.setTarget(Some(target));
        hit.setAction(Some(action));
    }
    hit.setTitle(&ns(label));
    parent.addSubview(&hit);

    chip_w + 5.0
}

fn pkg_matches_query(pkg: &BrewPackage, q_low: &str) -> bool {
    if q_low.is_empty() {
        return true;
    }
    pkg.name.to_ascii_lowercase().contains(q_low)
        || pkg.display_name.to_ascii_lowercase().contains(q_low)
        || pkg.desc.to_ascii_lowercase().contains(q_low)
        || pkg.tap.to_ascii_lowercase().contains(q_low)
}

fn svc_matches_query(svc: &BrewService, q_low: &str) -> bool {
    if q_low.is_empty() {
        return true;
    }
    svc.name.to_ascii_lowercase().contains(q_low)
        || svc.service_name.to_ascii_lowercase().contains(q_low)
}

fn measure_wrapped_label(
    text: &str,
    font_size: f64,
    bold: bool,
    mono: bool,
    max_w: f64,
    color: &NSColor,
    m: MainThreadMarker,
) -> (Retained<NSTextField>, f64) {
    let lbl = if mono {
        let l = make_mono_digit_label(text, font_size, bold, false, m);
        l.setTextColor(Some(color));
        l
    } else {
        make_colored_label(text, font_size, bold, color, m)
    };
    lbl.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
    lbl.setMaximumNumberOfLines(0);
    lbl.setPreferredMaxLayoutWidth(max_w);
    let h = lbl
        .cell()
        .map_or((font_size + 6.0).ceil(), |c| {
            c.cellSizeForBounds(rect(0.0, 0.0, max_w, 4000.0))
                .height
                .ceil()
        })
        .max((font_size + 5.0).ceil());
    (lbl, h)
}

fn measure_capsule_w(title: &str, font_size: f64, m: MainThreadMarker) -> f64 {
    let lbl = make_label(title, font_size, true, false, m);
    lbl.sizeToFit();
    (lbl.frame().size.width.ceil() + 26.0).max(62.0)
}

enum DetailTarget<'a> {
    Package {
        pkg: &'a BrewPackage,
    },
    Catalog {
        item: &'a BrewCatalogItem,
        installed_pkg: Option<&'a BrewPackage>,
    },
    Service(&'a BrewService),
}

struct ActionSpec {
    title: String,
    tone: CapsuleTone,
    tag: isize,
    action: objc2::runtime::Sel,
    enabled: bool,
}

impl Controller {
    fn brew_app_icon(&self, path: &Path, pt_size: f64) -> Option<Retained<NSImage>> {
        let px = (pt_size * 2.0).round().max(1.0) as u32;
        let key = format!("brew-app:{px}:{}", path.display());
        if let Some(cached) = self.ivars().icon_cache.borrow_mut().get(&key, px).cloned() {
            return Some(cached);
        }
        let raw = NSWorkspace::sharedWorkspace().iconForFile(&ns(&path.to_string_lossy()));
        let flat = crate::ui::widgets::rasterize_icon_bitmap(&raw, pt_size, 2.0)?;
        let est = (px as usize).pow(2) * 4;
        self.ivars()
            .icon_cache
            .borrow_mut()
            .insert(&key, px, flat.clone(), est);
        Some(flat)
    }

    fn place_brew_icon(
        &self,
        parent: &NSView,
        frame: CGRect,
        app_path: Option<&Path>,
        fallback_symbol: &str,
        fallback_pt: f64,
        tint: &NSColor,
    ) {
        if let Some(path) = app_path
            && let Some(img) = self.brew_app_icon(path, frame.size.width)
        {
            let iv = NSImageView::initWithFrame(NSImageView::alloc(parent.mtm()), frame);
            iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            iv.setImage(Some(&img));
            parent.addSubview(&iv);
            return;
        }
        if frame.size.width >= 40.0 {
            let well = GlassModuleView::new(frame, 12.0, ModuleTone::IconWell, parent.mtm());
            parent.addSubview(&well);
            symbol_in(
                &well,
                fallback_symbol,
                rect(0.0, 0.0, frame.size.width, frame.size.height),
                fallback_pt,
                false,
                tint,
            );
        } else {
            make_glass_icon_well(parent, frame, fallback_symbol, fallback_pt, false, tint);
        }
    }

    pub(super) fn render_brew(&self, body: &NSView, w: f64, h: f64, l: Lang) {
        let v = self.ivars();
        let m = self.mtm();
        let busy = self.current_busy();
        let home = v.panels.borrow().current.scope.home.clone();
        let detected = brew::detect(&home);
        let snap = v.brew_snapshot.borrow().clone();

        if v.brew_not_installed.get() || detected.is_none() {
            self.render_brew_missing(body, w, h, l);
            return;
        }

        let Some(snap) = snap else {
            self.render_brew_empty_or_loading(body, w, h, &detected.unwrap(), l, busy);
            if busy && let Some(job) = v.jobs.borrow().0.get(&Mode::Brew) {
                self.show_progress(job);
            }
            return;
        };

        let tab = v.brew_tab.get();
        let outdated_count = snap.outdated_count();
        let formula_count = snap.formula_count();
        let cask_count = snap.cask_count();
        let orphan_count = snap.orphan_count();
        let total_size = size(snap.total_bytes);

        // 1. Locked 56pt Header band (never pushed down by progress bars)
        let head = make_mono_digit_label(&snap.brew_version, 22.0, true, false, m);
        head.sizeToFit();
        let hw = head.frame().size.width.ceil().min(260.0);
        head.setFrame(rect(PAGE_PAD_X, 12.0, hw + 6.0, 28.0));
        body.addSubview(&head);

        let mut meta = format!(
            "{formula_count} Formula · {cask_count} Cask · {} {total_size}",
            l.t("占用", "Used")
        );
        if orphan_count > 0 {
            meta.push_str(&format!(" · {orphan_count} {}", l.t("孤儿依赖", "unused")));
        }
        let mut rx = w - PAGE_PAD_X;
        let ctrl_y = 14.0;

        let ref_sz = 28.0;
        rx -= ref_sz;
        let ref_btn = make_symbol_button_sized(
            "arrow.clockwise",
            12.5,
            false,
            l.t("重新读取已安装包", "Refresh installed packages"),
            rect(rx, ctrl_y, ref_sz, ref_sz),
            0,
            Some(&NSColor::secondaryLabelColor()),
            self,
            sel!(tidoBrewLoad:),
            m,
        );
        ref_btn.setEnabled(!busy);
        body.addSubview(&ref_btn);
        rx -= 6.0;

        if outdated_count > 0 {
            let title = if l == Lang::Zh {
                format!("全部升级 ({outdated_count})")
            } else {
                format!("Upgrade All ({outdated_count})")
            };
            let bw: f64 = if l == Lang::Zh { 108.0 } else { 124.0 };
            rx -= bw;
            let btn = MistCapsuleButton::new(
                &title,
                rect(rx, ctrl_y, bw, 28.0),
                CapsuleTone::PrimaryAccent,
                12.0,
                0,
                self,
                sel!(tidoBrewUpgradeAll:),
                m,
            );
            btn.set_enabled(!busy);
            body.addSubview(&btn);
            rx -= 8.0;
        }

        let upd_w = 78.0;
        rx -= upd_w;
        let upd_btn = MistCapsuleButton::new(
            l.t("更新索引", "Update"),
            rect(rx, ctrl_y, upd_w, 28.0),
            CapsuleTone::SoftNeutral,
            12.0,
            0,
            self,
            sel!(tidoBrewUpdate:),
            m,
        );
        upd_btn.set_enabled(!busy);
        body.addSubview(&upd_btn);
        rx -= 8.0;

        let clean_w = if l == Lang::Zh { 82.0 } else { 98.0 };
        rx -= clean_w;
        let clean_btn = MistCapsuleButton::new(
            l.t("清理维护 ▾", "Cleanup ▾"),
            rect(rx, ctrl_y, clean_w, 28.0),
            CapsuleTone::SoftNeutral,
            12.0,
            0,
            self,
            sel!(tidoBrewCleanupMenu:),
            m,
        );
        clean_btn.set_enabled(!busy);
        body.addSubview(&clean_btn);

        let sub_x = PAGE_PAD_X + hw + 12.0;
        let sub_lbl = make_mono_digit_label(&meta, 12.0, false, true, m);
        sub_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        sub_lbl.setFrame(rect(sub_x, 19.0, (rx - sub_x - 10.0).max(80.0), 17.0));
        body.addSubview(&sub_lbl);

        // 2. Toolbar band (progress pill sits inline between segmented tabs and search box)
        let tb_y = BREW_HEADER_H;
        let t_installed = format!("{} ({})", l.t("已安装", "Installed"), snap.packages.len());
        let t_outdated = format!("{} ({outdated_count})", l.t("可更新", "Outdated"));
        let t_discover = l.t("发现安装", "Discover").to_owned();
        let t_services = format!("{} ({})", l.t("服务", "Services"), snap.services.len());
        let seg_w = if l == Lang::Zh { 340.0 } else { 356.0 };
        let seg_idx = match tab {
            BrewTab::Installed => 0,
            BrewTab::Outdated => 1,
            BrewTab::Discover => 2,
            BrewTab::Services => 3,
        };
        let seg = make_apple_segmented_tabs(
            &[&t_installed, &t_outdated, &t_discover, &t_services],
            seg_idx,
            rect(PAGE_PAD_X, tb_y + 2.0, seg_w, 28.0),
            self,
            sel!(tidoBrewTab:),
            m,
        );
        body.addSubview(&seg);

        let mut trx = w - PAGE_PAD_X;
        let sw = (w - 820.0).clamp(184.0, 240.0);
        let (search_field, search_x) = if tab == BrewTab::Discover {
            let go_w = if l == Lang::Zh { 60.0 } else { 68.0 };
            trx -= go_w;
            let go_btn = MistCapsuleButton::new(
                l.t("搜索", "Search"),
                rect(trx, tb_y + 2.0, go_w, 28.0),
                CapsuleTone::PrimaryAccent,
                12.0,
                0,
                self,
                sel!(tidoBrewDiscoverGo:),
                m,
            );
            go_btn.set_enabled(!busy);
            body.addSubview(&go_btn);
            trx -= 8.0;

            trx -= sw;
            let search = NSSearchField::initWithFrame(
                NSSearchField::alloc(m),
                rect(trx, tb_y + 3.0, sw, 26.0),
            );
            search.setPlaceholderString(Some(&ns(l.t(
                "输入包名回车搜索（如 claude）",
                "Search formulae or casks (Return)",
            ))));
            search.setStringValue(&ns(&v.brew_discover_query.borrow()));
            search.setSendsWholeSearchString(false);
            search.setSendsSearchStringImmediately(true);
            search.setEnabled(!busy);
            unsafe {
                search.setTarget(Some(self));
                search.setAction(Some(sel!(tidoBrewDiscoverSearch:)));
            }
            body.addSubview(&search);
            (Some(search), trx)
        } else {
            trx -= sw;
            let search = NSSearchField::initWithFrame(
                NSSearchField::alloc(m),
                rect(trx, tb_y + 3.0, sw, 26.0),
            );
            search.setPlaceholderString(Some(&ns(
                l.t("筛选包名、简介或 tap", "Filter name, desc or tap")
            )));
            search.setStringValue(&ns(&v.brew_query.borrow()));
            search.setSendsWholeSearchString(false);
            search.setSendsSearchStringImmediately(true);
            unsafe {
                search.setTarget(Some(self));
                search.setAction(Some(sel!(tidoBrewSearch:)));
            }
            body.addSubview(&search);
            (Some(search), trx)
        };

        if busy {
            let pill_x = PAGE_PAD_X + seg_w + 10.0;
            let avail = (search_x - pill_x - 10.0).max(0.0);
            if avail >= 120.0 {
                let pill_w = avail.min(286.0);
                self.render_compact_progress_pill(body, rect(pill_x, tb_y + 2.0, pill_w, 28.0), l);
                if let Some(job) = v.jobs.borrow().0.get(&Mode::Brew) {
                    self.show_progress(job);
                }
            }
        }

        let live_y = tb_y + BREW_TOOLBAR_H;
        let live_host = MistFlippedView::new(rect(0.0, live_y, w, (h - live_y).max(160.0)), m);
        body.addSubview(&live_host);

        {
            let mut bv = v.body.borrow_mut();
            bv.search_field = search_field;
            bv.brew_cleanup_btn = Some(clean_btn);
            bv.brew_live_host = Some(live_host);
        }
        self.refresh_brew_list_only();
    }

    pub(in crate::ui::app) fn refresh_brew_list_only(&self) {
        let v = self.ivars();
        let m = self.mtm();
        let l = language();
        let Some(host) = v.body.borrow().brew_live_host.clone() else {
            return;
        };
        let Some(snap) = v.brew_snapshot.borrow().clone() else {
            return;
        };
        clear_subviews(&host);
        v.brew_list_keys.borrow_mut().clear();
        {
            let mut bv = v.body.borrow_mut();
            bv.brew_list_rows.clear();
            bv.brew_detail_host = None;
            bv.brew_clip = None;
        }

        let w = host.bounds().size.width;
        let h = host.bounds().size.height;
        let cw = (w - PAGE_PAD_X * 2.0).max(680.0);
        let tab = v.brew_tab.get();
        let busy = self.current_busy();
        let query = v.brew_query.borrow().trim().to_ascii_lowercase();

        // Locked 32pt contextual filter row across ALL 4 Brew sub-tabs so cards never shift vertically
        let card_y = 32.0;
        let mut cx = PAGE_PAD_X;
        match tab {
            BrewTab::Installed => {
                let filter = v.brew_filter.get();
                let sort = v.brew_sort.get();
                let filters: &[(BrewFilter, &str, isize)] = &[
                    (BrewFilter::All, l.t("全部", "All"), 0),
                    (BrewFilter::Formula, "Formula", 1),
                    (BrewFilter::Cask, "Cask", 2),
                    (BrewFilter::Leaves, l.t("主动安装", "Leaves"), 3),
                    (BrewFilter::Orphan, l.t("孤儿依赖", "Unused"), 4),
                ];
                for &(fl, lbl, tag) in filters {
                    cx += make_chip(
                        &host,
                        cx,
                        2.0,
                        lbl,
                        filter == fl,
                        tag,
                        !busy,
                        self,
                        sel!(tidoBrewFilter:),
                    );
                }
                let mut sx = PAGE_PAD_X + cw;
                for &(st, lbl, tag) in &[
                    (BrewSort::Name, l.t("名称", "Name"), 1),
                    (BrewSort::Size, l.t("大小", "Size"), 0),
                ] {
                    let tw = if l == Lang::Zh { 44.0 } else { 52.0 };
                    sx -= tw;
                    let _ = make_chip(
                        &host,
                        sx,
                        2.0,
                        lbl,
                        sort == st,
                        tag,
                        !busy,
                        self,
                        sel!(tidoBrewSort:),
                    );
                    sx -= 4.0;
                }
            }
            BrewTab::Outdated => {
                let raw_filter = v.brew_filter.get();
                let filter = match raw_filter {
                    BrewFilter::Formula | BrewFilter::Cask => raw_filter,
                    _ => BrewFilter::All,
                };
                let sort = v.brew_sort.get();
                for &(fl, lbl, tag) in &[
                    (BrewFilter::All, l.t("全部", "All"), 0),
                    (BrewFilter::Formula, "Formula", 1),
                    (BrewFilter::Cask, "Cask", 2),
                ] {
                    cx += make_chip(
                        &host,
                        cx,
                        2.0,
                        lbl,
                        filter == fl,
                        tag,
                        !busy,
                        self,
                        sel!(tidoBrewFilter:),
                    );
                }
                let mut sx = PAGE_PAD_X + cw;
                for &(st, lbl, tag) in &[
                    (BrewSort::Name, l.t("名称", "Name"), 1),
                    (BrewSort::Size, l.t("大小", "Size"), 0),
                ] {
                    let tw = if l == Lang::Zh { 44.0 } else { 52.0 };
                    sx -= tw;
                    let _ = make_chip(
                        &host,
                        sx,
                        2.0,
                        lbl,
                        sort == st,
                        tag,
                        !busy,
                        self,
                        sel!(tidoBrewSort:),
                    );
                    sx -= 4.0;
                }
            }
            BrewTab::Discover => {
                let filter = v.brew_discover_filter.get();
                for &(fl, lbl, tag) in &[
                    (BrewDiscoverFilter::All, l.t("全部", "All"), 0),
                    (BrewDiscoverFilter::Formula, "Formula", 1),
                    (BrewDiscoverFilter::Cask, "Cask", 2),
                    (BrewDiscoverFilter::NotInstalled, l.t("仅未装", "New"), 3),
                ] {
                    cx += make_chip(
                        &host,
                        cx,
                        2.0,
                        lbl,
                        filter == fl,
                        tag,
                        !busy,
                        self,
                        sel!(tidoBrewFilter:),
                    );
                }
                let hint = make_colored_label(
                    l.t(
                        "自动识别 Homebrew 与本机已装应用",
                        "Auto-detects Brew & local apps",
                    ),
                    11.2,
                    false,
                    &NSColor::tertiaryLabelColor(),
                    m,
                );
                hint.setAlignment(NSTextAlignment::Right);
                hint.setFrame(rect(PAGE_PAD_X + cw - 240.0, 5.5, 240.0, 16.0));
                host.addSubview(&hint);
            }
            BrewTab::Services => {
                let filter = v.brew_service_filter.get();
                for &(fl, lbl, tag) in &[
                    (BrewServiceFilter::All, l.t("全部", "All"), 0),
                    (BrewServiceFilter::Running, l.t("运行中", "Running"), 1),
                    (BrewServiceFilter::Stopped, l.t("已停止", "Stopped"), 2),
                ] {
                    cx += make_chip(
                        &host,
                        cx,
                        2.0,
                        lbl,
                        filter == fl,
                        tag,
                        !busy,
                        self,
                        sel!(tidoBrewFilter:),
                    );
                }
                let hint = make_colored_label(
                    l.t(
                        "用户级 launchd 服务 · 零 sudo",
                        "User launchd services · no sudo",
                    ),
                    11.2,
                    false,
                    &NSColor::tertiaryLabelColor(),
                    m,
                );
                hint.setAlignment(NSTextAlignment::Right);
                hint.setFrame(rect(PAGE_PAD_X + cw - 240.0, 5.5, 240.0, 16.0));
                host.addSubview(&hint);
            }
        }

        // Master-Detail split geometry
        let split_h = (h - card_y - 12.0).max(180.0);
        let gap = 12.0;
        let left_w = (cw * 0.37).clamp(304.0, 376.0).round();
        let right_w = (cw - left_w - gap).max(360.0);

        let left_card = GlassModuleView::new(
            rect(PAGE_PAD_X, card_y, left_w, split_h),
            16.0,
            ModuleTone::Card,
            m,
        );
        host.addSubview(&left_card);

        let right_card = GlassModuleView::new(
            rect(PAGE_PAD_X + left_w + gap, card_y, right_w, split_h),
            16.0,
            ModuleTone::Card,
            m,
        );
        host.addSubview(&right_card);

        let detail_host = MistFlippedView::new(rect(0.0, 0.0, right_w, split_h), m);
        right_card.addSubview(&detail_host);
        v.body.borrow_mut().brew_detail_host = Some(detail_host);

        // Build visible items and resolve active selection
        let subhead_txt: String;
        let scroll_h = (split_h - BREW_SUBHEAD_H - 2.0).max(60.0);
        let scroll = NSScrollView::initWithFrame(
            NSScrollView::alloc(m),
            rect(1.0, BREW_SUBHEAD_H + 1.0, left_w - 2.0, scroll_h),
        );
        scroll.setDrawsBackground(false);
        scroll.setHasHorizontalScroller(false);
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        left_card.addSubview(&scroll);

        let rw = scroll.contentSize().width.max(240.0);
        let mut keys = Vec::new();
        let mut rows_ui = Vec::new();

        let doc_h = match tab {
            BrewTab::Installed | BrewTab::Outdated => {
                let filter = v.brew_filter.get();
                let sort = v.brew_sort.get();
                let mut list: Vec<&BrewPackage> = snap
                    .packages
                    .iter()
                    .filter(|p| {
                        if tab == BrewTab::Outdated {
                            p.outdated
                                && match filter {
                                    BrewFilter::Formula => p.kind == BrewKind::Formula,
                                    BrewFilter::Cask => p.kind == BrewKind::Cask,
                                    _ => true,
                                }
                        } else {
                            match filter {
                                BrewFilter::All => true,
                                BrewFilter::Formula => p.kind == BrewKind::Formula,
                                BrewFilter::Cask => p.kind == BrewKind::Cask,
                                BrewFilter::Leaves => p.installed_on_request,
                                BrewFilter::Orphan => p.is_orphan,
                            }
                        }
                    })
                    .filter(|p| pkg_matches_query(p, &query))
                    .collect();
                list.sort_by(|a, b| match sort {
                    BrewSort::Name => a
                        .display_name
                        .to_ascii_lowercase()
                        .cmp(&b.display_name.to_ascii_lowercase()),
                    BrewSort::Size => b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)),
                });
                subhead_txt = if tab == BrewTab::Outdated {
                    format!("{} · {}", l.t("可更新", "Outdated"), list.len())
                } else {
                    format!("{} · {}", l.t("软件包", "Packages"), list.len())
                };
                keys.extend(list.iter().map(|p| pkg_key(p.kind, &p.name)));
                let sel_key = self.resolve_selected_key(&keys);
                self.build_master_package_rows(
                    &scroll,
                    rw,
                    scroll_h,
                    &list,
                    tab == BrewTab::Outdated,
                    sel_key.as_deref(),
                    &mut rows_ui,
                    l,
                )
            }
            BrewTab::Discover => {
                let filter = v.brew_discover_filter.get();
                let results: Vec<BrewCatalogItem> = v
                    .brew_discover_results
                    .borrow()
                    .iter()
                    .filter(|it| match filter {
                        BrewDiscoverFilter::All => true,
                        BrewDiscoverFilter::Formula => it.kind == BrewKind::Formula,
                        BrewDiscoverFilter::Cask => it.kind == BrewKind::Cask,
                        BrewDiscoverFilter::NotInstalled => !it.install_state.is_any_installed(),
                    })
                    .cloned()
                    .collect();
                let searched = v.brew_discover_searched.get();
                subhead_txt = if searched {
                    format!("{} · {}", l.t("搜索结果", "Results"), results.len())
                } else if snap.catalog_count > 0 {
                    if l == Lang::Zh {
                        format!("本地索引 · {} 项", snap.catalog_count)
                    } else {
                        format!("Local Index · {}", snap.catalog_count)
                    }
                } else {
                    l.t("发现安装", "Discover").into()
                };
                keys.extend(results.iter().map(|it| pkg_key(it.kind, &it.name)));
                let sel_key = self.resolve_selected_key(&keys);
                self.build_master_discover_rows(
                    &scroll,
                    rw,
                    scroll_h,
                    &results,
                    searched,
                    sel_key.as_deref(),
                    &mut rows_ui,
                    l,
                )
            }
            BrewTab::Services => {
                let filter = v.brew_service_filter.get();
                let list: Vec<&BrewService> = snap
                    .services
                    .iter()
                    .filter(|s| svc_matches_query(s, &query))
                    .filter(|s| match filter {
                        BrewServiceFilter::All => true,
                        BrewServiceFilter::Running => s.status == BrewServiceStatus::Running,
                        BrewServiceFilter::Stopped => s.status != BrewServiceStatus::Running,
                    })
                    .collect();
                subhead_txt = format!("{} · {}", l.t("后台服务", "Services"), list.len());
                keys.extend(list.iter().map(|s| svc_key(&s.name)));
                let sel_key = self.resolve_selected_key(&keys);
                self.build_master_service_rows(
                    &scroll,
                    rw,
                    scroll_h,
                    &list,
                    sel_key.as_deref(),
                    &mut rows_ui,
                    l,
                )
            }
        };

        // Left card subheader strip
        let sh_lbl = make_mono_digit_label(&subhead_txt, 11.5, true, true, m);
        sh_lbl.setFrame(rect(14.0, 9.0, left_w - 28.0, 16.0));
        left_card.addSubview(&sh_lbl);
        add_hairline(&left_card, rect(1.0, BREW_SUBHEAD_H, left_w - 2.0, 0.5));

        v.brew_list_keys.replace(keys);
        {
            let mut bv = v.body.borrow_mut();
            bv.brew_list_rows = rows_ui;
            bv.brew_clip = Some(scroll.contentView());
        }

        let clip = scroll.contentView();
        let saved_y = v
            .brew_scroll_y
            .get()
            .clamp(0.0, (doc_h - scroll_h).max(0.0));
        if saved_y > 0.5 {
            clip.scrollToPoint(CGPoint::new(0.0, saved_y));
            scroll.reflectScrolledClipView(&clip);
        }

        self.render_brew_detail_only();
    }

    fn resolve_selected_key(&self, keys: &[String]) -> Option<String> {
        let cur = self.ivars().brew_selected_key.borrow().clone();
        if let Some(k) = cur
            && keys.iter().any(|cand| cand == &k)
        {
            return Some(k);
        }
        let first = keys.first().cloned();
        self.ivars().brew_selected_key.replace(first.clone());
        first
    }

    #[allow(clippy::too_many_arguments)]
    fn build_master_package_rows(
        &self,
        scroll: &NSScrollView,
        rw: f64,
        list_h: f64,
        items: &[&BrewPackage],
        outdated_tab: bool,
        sel_key: Option<&str>,
        rows_ui: &mut Vec<(String, Retained<GlassModuleView>)>,
        l: Lang,
    ) -> f64 {
        let m = self.mtm();
        let doc_h = (items.len() as f64 * BREW_ROW_H + 10.0).max(list_h);
        let doc = MistFlippedView::new(rect(0.0, 0.0, rw, doc_h), m);
        doc.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        scroll.setDocumentView(Some(&doc));

        if items.is_empty() {
            let msg = if outdated_tab {
                l.t("全部已为最新", "All up to date")
            } else {
                l.t("无匹配软件包", "No matching packages")
            };
            let lbl = make_colored_label(msg, 12.5, false, &NSColor::secondaryLabelColor(), m);
            lbl.setAlignment(NSTextAlignment::Center);
            lbl.setFrame(rect(16.0, list_h * 0.42, rw - 32.0, 20.0));
            doc.addSubview(&lbl);
            return doc_h;
        }

        let row_w = (rw - 8.0).max(200.0);
        for (i, pkg) in items.iter().enumerate() {
            let key = pkg_key(pkg.kind, &pkg.name);
            let selected = sel_key == Some(key.as_str());
            let y = 4.0 + i as f64 * BREW_ROW_H;
            let row =
                TidoInteractiveRow::new(rect(4.0, y, row_w, BREW_ROW_H), false, 10.0, false, m);
            doc.addSubview(&row);

            let sel_bg = GlassModuleView::new(
                rect(0.0, 1.0, row_w, BREW_ROW_H - 2.0),
                10.0,
                ModuleTone::AccentPill,
                m,
            );
            sel_bg.setHidden(!selected);
            row.addSubview(&sel_bg);
            rows_ui.push((key, sel_bg));

            if i > 0 {
                line(&row, 12.0, 0.0, row_w - 24.0);
            }

            let (sym, tint) = match pkg.kind {
                BrewKind::Formula => ("terminal", NSColor::secondaryLabelColor()),
                BrewKind::Cask => ("shippingbox", NSColor::controlAccentColor()),
            };
            self.place_brew_icon(
                &row,
                rect(10.0, 14.0, 28.0, 28.0),
                pkg.app_path.as_deref(),
                sym,
                12.5,
                &tint,
            );

            // Right badge / size
            let right_w = if pkg.outdated {
                let (pill, pw) = make_glass_pill(
                    l.t("可更新", "Update"),
                    ModuleTone::Alert,
                    &NSColor::systemOrangeColor(),
                    CGPoint::new(0.0, 18.0),
                    m,
                );
                pill.setFrameOrigin(CGPoint::new(row_w - pw - 10.0, 18.0));
                row.addSubview(&pill);
                pw + 12.0
            } else {
                let sz_txt = size(pkg.bytes);
                let sz_lbl = make_mono_digit_label(&sz_txt, 11.2, false, true, m);
                sz_lbl.sizeToFit();
                let sw = sz_lbl.frame().size.width.ceil().min(72.0);
                sz_lbl.setAlignment(NSTextAlignment::Right);
                sz_lbl.setFrame(rect(row_w - sw - 12.0, 20.0, sw + 2.0, 16.0));
                row.addSubview(&sz_lbl);
                let mut used = sw + 14.0;
                if pkg.pinned {
                    symbol_in(
                        &row,
                        "pin.fill",
                        rect(row_w - used - 16.0, 20.0, 14.0, 14.0),
                        9.5,
                        false,
                        &NSColor::systemBlueColor(),
                    );
                    used += 18.0;
                }
                used
            };

            let tx = 46.0;
            let text_w = (row_w - tx - right_w - 8.0).max(90.0);
            let name_lbl = make_label(&pkg.display_name, 13.0, true, false, m);
            name_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            name_lbl.setFrame(rect(tx, 9.5, text_w, 18.0));
            row.addSubview(&name_lbl);

            let sub = if pkg.outdated {
                format!("{} → {}", pkg.installed_version, pkg.latest_version)
            } else {
                format!("{} · {}", pkg.installed_version, pkg.kind.label())
            };
            let sub_lbl = make_mono_digit_label(&sub, 11.0, false, true, m);
            sub_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            sub_lbl.setFrame(rect(tx, 30.0, text_w, 15.0));
            row.addSubview(&sub_lbl);

            let hit = make_transparent_hit_button(rect(0.0, 0.0, row_w, BREW_ROW_H), i as isize, m);
            unsafe {
                hit.setTitle(&ns(&pkg.display_name));
                hit.setTarget(Some(self));
                hit.setAction(Some(sel!(tidoBrewSelect:)));
            }
            row.addSubview(&hit);
        }
        doc_h
    }

    #[allow(clippy::too_many_arguments)]
    fn build_master_discover_rows(
        &self,
        scroll: &NSScrollView,
        rw: f64,
        list_h: f64,
        items: &[BrewCatalogItem],
        searched: bool,
        sel_key: Option<&str>,
        rows_ui: &mut Vec<(String, Retained<GlassModuleView>)>,
        l: Lang,
    ) -> f64 {
        let m = self.mtm();
        let doc_h = (items.len() as f64 * BREW_ROW_H + 10.0).max(list_h);
        let doc = MistFlippedView::new(rect(0.0, 0.0, rw, doc_h), m);
        doc.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        scroll.setDocumentView(Some(&doc));

        if !searched {
            let lbl = make_colored_label(
                l.t("输入关键词并按回车检索", "Enter keyword & press Return"),
                12.5,
                false,
                &NSColor::secondaryLabelColor(),
                m,
            );
            lbl.setAlignment(NSTextAlignment::Center);
            lbl.setFrame(rect(16.0, list_h * 0.42, rw - 32.0, 20.0));
            doc.addSubview(&lbl);
            return doc_h;
        }
        if items.is_empty() {
            let lbl = make_colored_label(
                l.t("未找到匹配软件包", "No matching packages"),
                12.5,
                false,
                &NSColor::secondaryLabelColor(),
                m,
            );
            lbl.setAlignment(NSTextAlignment::Center);
            lbl.setFrame(rect(16.0, list_h * 0.42, rw - 32.0, 20.0));
            doc.addSubview(&lbl);
            return doc_h;
        }

        let row_w = (rw - 8.0).max(200.0);
        for (i, item) in items.iter().enumerate() {
            let key = pkg_key(item.kind, &item.name);
            let selected = sel_key == Some(key.as_str());
            let y = 4.0 + i as f64 * BREW_ROW_H;
            let row =
                TidoInteractiveRow::new(rect(4.0, y, row_w, BREW_ROW_H), false, 10.0, false, m);
            doc.addSubview(&row);

            let sel_bg = GlassModuleView::new(
                rect(0.0, 1.0, row_w, BREW_ROW_H - 2.0),
                10.0,
                ModuleTone::AccentPill,
                m,
            );
            sel_bg.setHidden(!selected);
            row.addSubview(&sel_bg);
            rows_ui.push((key, sel_bg));

            if i > 0 {
                line(&row, 12.0, 0.0, row_w - 24.0);
            }

            let (sym, tint) = match item.kind {
                BrewKind::Formula => ("terminal", NSColor::secondaryLabelColor()),
                BrewKind::Cask => ("shippingbox", NSColor::controlAccentColor()),
            };
            self.place_brew_icon(
                &row,
                rect(10.0, 14.0, 28.0, 28.0),
                item.app_path.as_deref(),
                sym,
                12.5,
                &tint,
            );

            let (badge_txt, badge_tone, badge_fg) = match &item.install_state {
                BrewInstallState::BrewInstalled { outdated: true, .. } => (
                    l.t("可更新", "Update"),
                    ModuleTone::Alert,
                    NSColor::systemOrangeColor(),
                ),
                BrewInstallState::BrewInstalled {
                    outdated: false, ..
                } => (
                    l.t("已安装", "Installed"),
                    ModuleTone::SuccessPill,
                    NSColor::systemGreenColor(),
                ),
                BrewInstallState::LocalApp(_) => (
                    l.t("本机已装", "Local"),
                    ModuleTone::AccentPill,
                    NSColor::controlAccentColor(),
                ),
                BrewInstallState::NotInstalled => (
                    item.kind.label(),
                    ModuleTone::SoftPill,
                    NSColor::secondaryLabelColor(),
                ),
            };
            let (pill, pw) =
                make_glass_pill(badge_txt, badge_tone, &badge_fg, CGPoint::new(0.0, 18.0), m);
            pill.setFrameOrigin(CGPoint::new(row_w - pw - 10.0, 18.0));
            row.addSubview(&pill);

            let tx = 46.0;
            let text_w = (row_w - tx - pw - 20.0).max(90.0);
            let name_lbl = make_label(&item.display_name, 13.0, true, false, m);
            name_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            name_lbl.setFrame(rect(tx, 9.5, text_w, 18.0));
            row.addSubview(&name_lbl);

            let sub = if item.version.is_empty() {
                item.name.clone()
            } else {
                format!("{} · {}", item.name, item.version)
            };
            let sub_lbl = make_mono_digit_label(&sub, 11.0, false, true, m);
            sub_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            sub_lbl.setFrame(rect(tx, 30.0, text_w, 15.0));
            row.addSubview(&sub_lbl);

            let hit = make_transparent_hit_button(rect(0.0, 0.0, row_w, BREW_ROW_H), i as isize, m);
            unsafe {
                hit.setTitle(&ns(&item.display_name));
                hit.setTarget(Some(self));
                hit.setAction(Some(sel!(tidoBrewSelect:)));
            }
            row.addSubview(&hit);
        }
        doc_h
    }

    #[allow(clippy::too_many_arguments)]
    fn build_master_service_rows(
        &self,
        scroll: &NSScrollView,
        rw: f64,
        list_h: f64,
        items: &[&BrewService],
        sel_key: Option<&str>,
        rows_ui: &mut Vec<(String, Retained<GlassModuleView>)>,
        l: Lang,
    ) -> f64 {
        let m = self.mtm();
        let doc_h = (items.len() as f64 * BREW_ROW_H + 10.0).max(list_h);
        let doc = MistFlippedView::new(rect(0.0, 0.0, rw, doc_h), m);
        doc.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        scroll.setDocumentView(Some(&doc));

        if items.is_empty() {
            let lbl = make_colored_label(
                l.t("没有检测到 brew services", "No brew services found"),
                12.5,
                false,
                &NSColor::secondaryLabelColor(),
                m,
            );
            lbl.setAlignment(NSTextAlignment::Center);
            lbl.setFrame(rect(16.0, list_h * 0.42, rw - 32.0, 20.0));
            doc.addSubview(&lbl);
            return doc_h;
        }

        let row_w = (rw - 8.0).max(200.0);
        for (i, svc) in items.iter().enumerate() {
            let key = svc_key(&svc.name);
            let selected = sel_key == Some(key.as_str());
            let y = 4.0 + i as f64 * BREW_ROW_H;
            let row =
                TidoInteractiveRow::new(rect(4.0, y, row_w, BREW_ROW_H), false, 10.0, false, m);
            doc.addSubview(&row);

            let sel_bg = GlassModuleView::new(
                rect(0.0, 1.0, row_w, BREW_ROW_H - 2.0),
                10.0,
                ModuleTone::AccentPill,
                m,
            );
            sel_bg.setHidden(!selected);
            row.addSubview(&sel_bg);
            rows_ui.push((key, sel_bg));

            if i > 0 {
                line(&row, 12.0, 0.0, row_w - 24.0);
            }

            let (tone, fg, badge_txt) = match svc.status {
                BrewServiceStatus::Running => (
                    ModuleTone::SuccessPill,
                    NSColor::systemGreenColor(),
                    l.t("运行中", "Running"),
                ),
                BrewServiceStatus::Error => (
                    ModuleTone::Alert,
                    NSColor::systemOrangeColor(),
                    l.t("异常", "Error"),
                ),
                BrewServiceStatus::Stopped | BrewServiceStatus::None => (
                    ModuleTone::SoftPill,
                    NSColor::secondaryLabelColor(),
                    l.t("已停止", "Stopped"),
                ),
            };
            make_glass_icon_well(
                &row,
                rect(10.0, 14.0, 28.0, 28.0),
                "bolt.horizontal.circle",
                12.5,
                false,
                &fg,
            );

            let (pill, pw) = make_glass_pill(badge_txt, tone, &fg, CGPoint::new(0.0, 18.0), m);
            pill.setFrameOrigin(CGPoint::new(row_w - pw - 10.0, 18.0));
            row.addSubview(&pill);

            let tx = 46.0;
            let text_w = (row_w - tx - pw - 20.0).max(90.0);
            let name_lbl = make_label(&svc.name, 13.0, true, false, m);
            name_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            name_lbl.setFrame(rect(tx, 9.5, text_w, 18.0));
            row.addSubview(&name_lbl);

            let sub_lbl = make_mono_digit_label(&svc.service_name, 11.0, false, true, m);
            sub_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            sub_lbl.setFrame(rect(tx, 30.0, text_w, 15.0));
            row.addSubview(&sub_lbl);

            let hit = make_transparent_hit_button(rect(0.0, 0.0, row_w, BREW_ROW_H), i as isize, m);
            unsafe {
                hit.setTitle(&ns(&svc.name));
                hit.setTarget(Some(self));
                hit.setAction(Some(sel!(tidoBrewSelect:)));
            }
            row.addSubview(&hit);
        }
        doc_h
    }

    pub(in crate::ui::app) fn render_brew_detail_only(&self) {
        let v = self.ivars();
        let m = self.mtm();
        let l = language();
        let Some(host) = v.body.borrow().brew_detail_host.clone() else {
            return;
        };
        let Some(snap) = v.brew_snapshot.borrow().clone() else {
            return;
        };
        clear_subviews(&host);
        v.brew_row_actions.borrow_mut().clear();
        v.brew_detail_homepage.borrow_mut().clear();
        v.brew_detail_reveal_path.replace(None);
        v.brew_detail_copy_cmd.borrow_mut().clear();
        v.body.borrow_mut().brew_quick_queries.clear();

        let w = host.bounds().size.width;
        let h = host.bounds().size.height;
        let tab = v.brew_tab.get();
        let busy = self.current_busy();
        let sel_key = v.brew_selected_key.borrow().clone();

        if tab == BrewTab::Discover && !v.brew_discover_searched.get() {
            self.render_discover_welcome(&host, w, h, &snap, busy, l);
            return;
        }

        let discover_results = v.brew_discover_results.borrow().clone();
        let target = sel_key.as_deref().and_then(|key| match tab {
            BrewTab::Installed | BrewTab::Outdated => snap
                .packages
                .iter()
                .find(|p| pkg_key(p.kind, &p.name) == key)
                .map(|pkg| DetailTarget::Package { pkg }),
            BrewTab::Discover => discover_results
                .iter()
                .find(|it| pkg_key(it.kind, &it.name) == key)
                .map(|item| {
                    let installed_pkg = snap.packages.iter().find(|p| {
                        p.kind == item.kind
                            && (p.name.eq_ignore_ascii_case(&item.name)
                                || p.full_name.eq_ignore_ascii_case(&item.full_name))
                    });
                    DetailTarget::Catalog {
                        item,
                        installed_pkg,
                    }
                }),
            BrewTab::Services => snap
                .services
                .iter()
                .find(|s| svc_key(&s.name) == key)
                .map(DetailTarget::Service),
        });

        let Some(target) = target else {
            self.render_detail_empty(&host, w, h, tab, busy, l);
            return;
        };

        let scroll =
            NSScrollView::initWithFrame(NSScrollView::alloc(m), rect(1.0, 1.0, w - 2.0, h - 2.0));
        scroll.setDrawsBackground(false);
        scroll.setHasHorizontalScroller(false);
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        host.addSubview(&scroll);

        let rw = scroll.contentSize().width.max(320.0);
        let px = 24.0;
        let cw = (rw - px * 2.0).max(240.0);

        let doc = MistFlippedView::new(rect(0.0, 0.0, rw, h), m);
        doc.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        scroll.setDocumentView(Some(&doc));

        let end_y = match target {
            DetailTarget::Package { pkg } => {
                self.build_package_detail(&doc, rw, px, cw, &snap, pkg, None, busy, l)
            }
            DetailTarget::Catalog {
                item,
                installed_pkg,
            } => {
                if let Some(pkg) = installed_pkg {
                    self.build_package_detail(&doc, rw, px, cw, &snap, pkg, Some(item), busy, l)
                } else {
                    self.build_catalog_detail(&doc, rw, px, cw, item, busy, l)
                }
            }
            DetailTarget::Service(svc) => self.build_service_detail(&doc, rw, px, cw, svc, busy, l),
        };

        let final_h = (end_y + 24.0).max(h - 2.0);
        doc.setFrame(rect(0.0, 0.0, rw, final_h));
    }

    #[allow(clippy::too_many_arguments)]
    fn build_package_detail(
        &self,
        doc: &NSView,
        _rw: f64,
        px: f64,
        cw: f64,
        snap: &BrewSnapshot,
        pkg: &BrewPackage,
        catalog_item: Option<&BrewCatalogItem>,
        busy: bool,
        l: Lang,
    ) -> f64 {
        let m = self.mtm();
        let display_name = &pkg.display_name;
        let full_name = &pkg.full_name;
        let desc = if !pkg.desc.is_empty() {
            &pkg.desc
        } else {
            catalog_item.map_or("", |c| c.desc.as_str())
        };
        let homepage = if !pkg.homepage.is_empty() {
            &pkg.homepage
        } else {
            catalog_item.map_or("", |c| c.homepage.as_str())
        };
        let caveats = if !pkg.caveats.is_empty() {
            &pkg.caveats
        } else {
            catalog_item.map_or("", |c| c.caveats.as_str())
        };
        let app_path = pkg
            .app_path
            .as_deref()
            .or_else(|| catalog_item.and_then(|c| c.app_path.as_deref()));

        let reveal_target = app_path
            .map(Path::to_path_buf)
            .unwrap_or_else(|| match pkg.kind {
                BrewKind::Formula => snap.env.cellar.join(&pkg.name),
                BrewKind::Cask => snap.env.caskroom.join(&pkg.name),
            });
        let copy_cmd = if pkg.outdated {
            brew::terminal_command_for(&brew::BrewOp::Upgrade {
                name: pkg.name.clone(),
                kind: pkg.kind,
            })
        } else {
            brew::terminal_command_for(&brew::BrewOp::Uninstall {
                name: pkg.name.clone(),
                kind: pkg.kind,
            })
        };
        self.ivars()
            .brew_detail_homepage
            .replace(homepage.to_owned());
        self.ivars()
            .brew_detail_reveal_path
            .replace(Some(reveal_target.clone()));
        self.ivars().brew_detail_copy_cmd.replace(copy_cmd);

        let mut badges: Vec<(&str, ModuleTone, Retained<NSColor>)> = Vec::new();
        if pkg.outdated {
            badges.push((
                l.t("可更新", "Outdated"),
                ModuleTone::Alert,
                NSColor::systemOrangeColor(),
            ));
        } else {
            badges.push((
                l.t("已安装", "Installed"),
                ModuleTone::SuccessPill,
                NSColor::systemGreenColor(),
            ));
        }
        badges.push((
            pkg.kind.label(),
            if pkg.kind == BrewKind::Cask {
                ModuleTone::AccentPill
            } else {
                ModuleTone::SoftPill
            },
            if pkg.kind == BrewKind::Cask {
                NSColor::controlAccentColor()
            } else {
                NSColor::secondaryLabelColor()
            },
        ));
        if pkg.pinned {
            badges.push((
                l.t("已锁定", "Pinned"),
                ModuleTone::AccentPill,
                NSColor::systemBlueColor(),
            ));
        }
        if pkg.is_orphan {
            badges.push((
                l.t("孤儿依赖", "Unused"),
                ModuleTone::SoftPill,
                NSColor::secondaryLabelColor(),
            ));
        }
        if pkg.deprecated {
            badges.push((
                l.t("已弃用", "Deprecated"),
                ModuleTone::Alert,
                NSColor::systemOrangeColor(),
            ));
        }

        let sub = if pkg.tap.is_empty() {
            full_name.clone()
        } else {
            format!("{full_name} · {}", pkg.tap)
        };
        let (sym, tint) = match pkg.kind {
            BrewKind::Formula => ("terminal", NSColor::secondaryLabelColor()),
            BrewKind::Cask => ("shippingbox", NSColor::controlAccentColor()),
        };
        let mut y = self.render_detail_hero(
            doc,
            px,
            cw,
            app_path,
            sym,
            &tint,
            display_name,
            &badges,
            &sub,
        );

        if !desc.is_empty() {
            let (dl, dh) =
                measure_wrapped_label(desc, 13.0, false, false, cw, &NSColor::labelColor(), m);
            dl.setFrame(rect(px, y, cw, dh));
            doc.addSubview(&dl);
            y += dh + 16.0;
        }

        // Actions
        let mut actions = Vec::new();
        if pkg.outdated {
            let idx = self.push_brew_action(BrewRowAction::Upgrade {
                name: pkg.name.clone(),
                kind: pkg.kind,
            });
            actions.push(ActionSpec {
                title: l.t("升级", "Upgrade").into(),
                tone: CapsuleTone::PrimaryAccent,
                tag: idx as isize,
                action: sel!(tidoBrewRowAction:),
                enabled: !busy,
            });
        }
        actions.push(ActionSpec {
            title: l.t("在访达中显示", "Reveal in Finder").into(),
            tone: CapsuleTone::SoftNeutral,
            tag: 0,
            action: sel!(tidoBrewRevealPath:),
            enabled: true,
        });
        if pkg.kind == BrewKind::Formula {
            let idx = self.push_brew_action(if pkg.pinned {
                BrewRowAction::Unpin {
                    name: pkg.name.clone(),
                }
            } else {
                BrewRowAction::Pin {
                    name: pkg.name.clone(),
                }
            });
            actions.push(ActionSpec {
                title: if pkg.pinned {
                    l.t("解除锁定", "Unpin")
                } else {
                    l.t("锁定版本", "Pin")
                }
                .into(),
                tone: CapsuleTone::SoftNeutral,
                tag: idx as isize,
                action: sel!(tidoBrewRowAction:),
                enabled: !busy,
            });
        }
        if !homepage.is_empty() {
            actions.push(ActionSpec {
                title: l.t("打开官网 ↗", "Website ↗").into(),
                tone: CapsuleTone::SoftNeutral,
                tag: 0,
                action: sel!(tidoBrewOpenHomepage:),
                enabled: true,
            });
        }
        actions.push(ActionSpec {
            title: l.t("复制命令", "Copy Cmd").into(),
            tone: CapsuleTone::SoftNeutral,
            tag: 0,
            action: sel!(tidoBrewCopyCmd:),
            enabled: true,
        });
        let un_idx = self.push_brew_action(BrewRowAction::Uninstall {
            name: pkg.name.clone(),
            kind: pkg.kind,
            used_by: pkg.used_by.clone(),
        });
        actions.push(ActionSpec {
            title: l.t("卸载", "Uninstall").into(),
            tone: CapsuleTone::DestructiveRed,
            tag: un_idx as isize,
            action: sel!(tidoBrewRowAction:),
            enabled: !busy,
        });
        y = self.render_action_bar(doc, px, y, cw, &actions);

        // Spec rows
        let version_val = if pkg.outdated {
            format!("{} → {}", pkg.installed_version, pkg.latest_version)
        } else {
            pkg.installed_version.clone()
        };
        let type_val = match (pkg.kind, pkg.auto_updates) {
            (BrewKind::Cask, true) => {
                l.t("Cask · 桌面应用（自动更新）", "Cask · App (auto-updates)")
            }
            (BrewKind::Cask, false) => l.t("Cask · 桌面应用", "Cask · App"),
            (BrewKind::Formula, _) => l.t("Formula · 命令行工具", "Formula · CLI"),
        };
        let mut specs: Vec<(&str, String)> = vec![
            (l.t("版本", "Version"), version_val),
            (l.t("类型", "Type"), type_val.into()),
        ];
        if !pkg.tap.is_empty() {
            specs.push((l.t("来源仓库", "Tap"), pkg.tap.clone()));
        }
        if pkg.bytes > 0 {
            specs.push((l.t("磁盘占用", "Disk Size"), size(pkg.bytes)));
        }
        specs.push((
            l.t("安装路径", "Location"),
            reveal_target.display().to_string(),
        ));
        if pkg.kind == BrewKind::Formula {
            let origin = if pkg.is_orphan {
                l.t("孤儿依赖（可安全移除）", "Unused dependency")
            } else if pkg.installed_on_request {
                l.t("用户主动安装 (Leaf)", "Installed on request (Leaf)")
            } else {
                l.t("作为依赖安装", "Installed as dependency")
            };
            specs.push((l.t("安装来源", "Origin"), origin.into()));
        }
        if !pkg.dependencies.is_empty() {
            specs.push((l.t("依赖项", "Dependencies"), pkg.dependencies.join(", ")));
        }
        if !pkg.used_by.is_empty() {
            specs.push((l.t("被以下包依赖", "Required By"), pkg.used_by.join(", ")));
        }
        if !homepage.is_empty() {
            specs.push((l.t("官方网站", "Website"), homepage.to_owned()));
        }
        y = self.render_spec_tile(doc, px, y, cw, &specs);

        if !caveats.is_empty() {
            y = self.render_caveats_card(doc, px, y + 14.0, cw, caveats, l);
        }
        y
    }

    #[allow(clippy::too_many_arguments)]
    fn build_catalog_detail(
        &self,
        doc: &NSView,
        _rw: f64,
        px: f64,
        cw: f64,
        item: &BrewCatalogItem,
        busy: bool,
        l: Lang,
    ) -> f64 {
        let m = self.mtm();
        let copy_cmd = brew::terminal_command_for(&brew::BrewOp::Install {
            name: item.name.clone(),
            kind: item.kind,
        });
        self.ivars()
            .brew_detail_homepage
            .replace(item.homepage.clone());
        self.ivars()
            .brew_detail_reveal_path
            .replace(item.app_path.clone());
        self.ivars().brew_detail_copy_cmd.replace(copy_cmd);

        let local_app = match &item.install_state {
            BrewInstallState::LocalApp(p) => Some(p.clone()),
            _ => None,
        };

        let mut badges: Vec<(&str, ModuleTone, Retained<NSColor>)> = Vec::new();
        if local_app.is_some() {
            badges.push((
                l.t("本机已安装", "Installed Locally"),
                ModuleTone::AccentPill,
                NSColor::controlAccentColor(),
            ));
        } else {
            badges.push((
                l.t("未安装", "Not Installed"),
                ModuleTone::SoftPill,
                NSColor::secondaryLabelColor(),
            ));
        }
        badges.push((
            item.kind.label(),
            if item.kind == BrewKind::Cask {
                ModuleTone::AccentPill
            } else {
                ModuleTone::SoftPill
            },
            if item.kind == BrewKind::Cask {
                NSColor::controlAccentColor()
            } else {
                NSColor::secondaryLabelColor()
            },
        ));
        if item.deprecated {
            badges.push((
                l.t("已弃用", "Deprecated"),
                ModuleTone::Alert,
                NSColor::systemOrangeColor(),
            ));
        }

        let sub = if item.tap.is_empty() {
            item.full_name.clone()
        } else {
            format!("{} · {}", item.full_name, item.tap)
        };
        let (sym, tint) = match item.kind {
            BrewKind::Formula => ("terminal", NSColor::secondaryLabelColor()),
            BrewKind::Cask => ("shippingbox", NSColor::controlAccentColor()),
        };
        let mut y = self.render_detail_hero(
            doc,
            px,
            cw,
            item.app_path.as_deref(),
            sym,
            &tint,
            &item.display_name,
            &badges,
            &sub,
        );

        if !item.desc.is_empty() {
            let (dl, dh) = measure_wrapped_label(
                &item.desc,
                13.0,
                false,
                false,
                cw,
                &NSColor::labelColor(),
                m,
            );
            dl.setFrame(rect(px, y, cw, dh));
            doc.addSubview(&dl);
            y += dh + 16.0;
        }

        let mut actions = Vec::new();
        if let Some(path) = local_app.clone() {
            actions.push(ActionSpec {
                title: l.t("在访达中显示", "Reveal in Finder").into(),
                tone: CapsuleTone::SoftAccent,
                tag: 0,
                action: sel!(tidoBrewRevealPath:),
                enabled: true,
            });
            let idx = self.push_brew_action(BrewRowAction::Install {
                name: item.name.clone(),
                kind: item.kind,
                local_app_path: Some(path),
            });
            actions.push(ActionSpec {
                title: l.t("由 Homebrew 安装", "Install via Brew").into(),
                tone: CapsuleTone::SoftNeutral,
                tag: idx as isize,
                action: sel!(tidoBrewRowAction:),
                enabled: !busy,
            });
        } else {
            let idx = self.push_brew_action(BrewRowAction::Install {
                name: item.name.clone(),
                kind: item.kind,
                local_app_path: None,
            });
            actions.push(ActionSpec {
                title: l.t("安装", "Install").into(),
                tone: CapsuleTone::PrimaryAccent,
                tag: idx as isize,
                action: sel!(tidoBrewRowAction:),
                enabled: !busy,
            });
        }
        if !item.homepage.is_empty() {
            actions.push(ActionSpec {
                title: l.t("打开官网 ↗", "Website ↗").into(),
                tone: CapsuleTone::SoftNeutral,
                tag: 0,
                action: sel!(tidoBrewOpenHomepage:),
                enabled: true,
            });
        }
        actions.push(ActionSpec {
            title: l.t("复制命令", "Copy Cmd").into(),
            tone: CapsuleTone::SoftNeutral,
            tag: 0,
            action: sel!(tidoBrewCopyCmd:),
            enabled: true,
        });
        y = self.render_action_bar(doc, px, y, cw, &actions);

        let type_val = match (item.kind, item.auto_updates) {
            (BrewKind::Cask, true) => {
                l.t("Cask · 桌面应用（自动更新）", "Cask · App (auto-updates)")
            }
            (BrewKind::Cask, false) => l.t("Cask · 桌面应用", "Cask · App"),
            (BrewKind::Formula, _) => l.t("Formula · 命令行工具", "Formula · CLI"),
        };
        let mut specs: Vec<(&str, String)> = Vec::new();
        if !item.version.is_empty() {
            specs.push((l.t("版本", "Version"), item.version.clone()));
        }
        specs.push((l.t("类型", "Type"), type_val.into()));
        if !item.tap.is_empty() {
            specs.push((l.t("来源仓库", "Tap"), item.tap.clone()));
        }
        if let Some(path) = local_app {
            specs.push((
                l.t("安装状态", "Status"),
                l.t(
                    "本机已安装（非 Homebrew 管理）",
                    "Installed outside Homebrew",
                )
                .into(),
            ));
            specs.push((l.t("应用路径", "App Path"), path.display().to_string()));
        }
        if !item.dependencies.is_empty() {
            specs.push((l.t("依赖项", "Dependencies"), item.dependencies.join(", ")));
        }
        if !item.homepage.is_empty() {
            specs.push((l.t("官方网站", "Website"), item.homepage.clone()));
        }
        y = self.render_spec_tile(doc, px, y, cw, &specs);

        if !item.caveats.is_empty() {
            y = self.render_caveats_card(doc, px, y + 14.0, cw, &item.caveats, l);
        }
        y
    }

    #[allow(clippy::too_many_arguments)]
    fn build_service_detail(
        &self,
        doc: &NSView,
        _rw: f64,
        px: f64,
        cw: f64,
        svc: &BrewService,
        busy: bool,
        l: Lang,
    ) -> f64 {
        let (tone, fg, status_txt) = match svc.status {
            BrewServiceStatus::Running => (
                ModuleTone::SuccessPill,
                NSColor::systemGreenColor(),
                if let Some(pid) = svc.pid {
                    if l == Lang::Zh {
                        format!("运行中 · PID {pid}")
                    } else {
                        format!("Running · PID {pid}")
                    }
                } else {
                    l.t("运行中", "Running").into()
                },
            ),
            BrewServiceStatus::Error => (
                ModuleTone::Alert,
                NSColor::systemOrangeColor(),
                l.t("异常", "Error").into(),
            ),
            BrewServiceStatus::Stopped | BrewServiceStatus::None => (
                ModuleTone::SoftPill,
                NSColor::secondaryLabelColor(),
                l.t("已停止", "Stopped").into(),
            ),
        };
        let reveal = svc.file.as_ref().map(PathBuf::from);
        let cmd_action = if svc.status == BrewServiceStatus::Running {
            BrewServiceAction::Restart
        } else {
            BrewServiceAction::Start
        };
        self.ivars().brew_detail_reveal_path.replace(reveal.clone());
        self.ivars()
            .brew_detail_copy_cmd
            .replace(brew::terminal_command_for(&brew::BrewOp::Service {
                name: svc.name.clone(),
                action: cmd_action,
            }));

        let badges = vec![(status_txt.as_str(), tone, fg.clone())];
        let mut y = self.render_detail_hero(
            doc,
            px,
            cw,
            None,
            "bolt.horizontal.circle",
            &fg,
            &svc.name,
            &badges,
            &svc.service_name,
        );

        let mut actions = Vec::new();
        if svc.status == BrewServiceStatus::Running {
            let rs_idx = self.push_brew_action(BrewRowAction::Service {
                name: svc.name.clone(),
                action: BrewServiceAction::Restart,
            });
            actions.push(ActionSpec {
                title: l.t("重启", "Restart").into(),
                tone: CapsuleTone::PrimaryAccent,
                tag: rs_idx as isize,
                action: sel!(tidoBrewRowAction:),
                enabled: !busy,
            });
            let stop_idx = self.push_brew_action(BrewRowAction::Service {
                name: svc.name.clone(),
                action: BrewServiceAction::Stop,
            });
            actions.push(ActionSpec {
                title: l.t("停止", "Stop").into(),
                tone: CapsuleTone::SoftNeutral,
                tag: stop_idx as isize,
                action: sel!(tidoBrewRowAction:),
                enabled: !busy,
            });
        } else {
            let st_idx = self.push_brew_action(BrewRowAction::Service {
                name: svc.name.clone(),
                action: BrewServiceAction::Start,
            });
            actions.push(ActionSpec {
                title: l.t("启动", "Start").into(),
                tone: CapsuleTone::PrimaryAccent,
                tag: st_idx as isize,
                action: sel!(tidoBrewRowAction:),
                enabled: !busy,
            });
        }
        if reveal.is_some() {
            actions.push(ActionSpec {
                title: l.t("显示配置", "Reveal plist").into(),
                tone: CapsuleTone::SoftNeutral,
                tag: 0,
                action: sel!(tidoBrewRevealPath:),
                enabled: true,
            });
        }
        actions.push(ActionSpec {
            title: l.t("复制命令", "Copy Cmd").into(),
            tone: CapsuleTone::SoftNeutral,
            tag: 0,
            action: sel!(tidoBrewCopyCmd:),
            enabled: true,
        });
        y = self.render_action_bar(doc, px, y, cw, &actions);

        let mut specs = vec![(l.t("服务标识", "Service Name"), svc.service_name.clone())];
        if let Some(pid) = svc.pid {
            specs.push(("PID", pid.to_string()));
        }
        if let Some(user) = &svc.user {
            specs.push((l.t("运行用户", "User"), user.clone()));
        }
        if let Some(cmd) = &svc.command {
            specs.push((l.t("启动命令", "Command"), cmd.clone()));
        }
        if let Some(file) = &svc.file {
            specs.push((l.t("配置文件", "Plist"), file.clone()));
        }
        if let Some(log) = &svc.log_path {
            specs.push((l.t("日志路径", "Log Path"), log.clone()));
        }
        self.render_spec_tile(doc, px, y, cw, &specs)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_detail_hero(
        &self,
        doc: &NSView,
        px: f64,
        cw: f64,
        app_path: Option<&Path>,
        fallback_symbol: &str,
        tint: &NSColor,
        title: &str,
        badges: &[(&str, ModuleTone, Retained<NSColor>)],
        subtitle: &str,
    ) -> f64 {
        let m = self.mtm();
        let icon_y = 22.0;
        self.place_brew_icon(
            doc,
            rect(px, icon_y, 48.0, 48.0),
            app_path,
            fallback_symbol,
            21.0,
            tint,
        );

        let tx = px + 62.0;
        let max_tw = (cw - 62.0).max(160.0);
        let title_lbl = make_label(title, 20.0, true, false, m);
        title_lbl.sizeToFit();
        let tw = title_lbl.frame().size.width.ceil().min(max_tw * 0.68);
        title_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        title_lbl.setFrame(rect(tx, icon_y - 1.0, tw + 4.0, 26.0));
        doc.addSubview(&title_lbl);

        let mut bx = tx + tw + 10.0;
        let mut by = icon_y + 2.0;
        let max_x = px + cw;
        for (text, tone, fg) in badges {
            let (pill, pw) = make_glass_pill(text, *tone, fg, CGPoint::new(bx, by), m);
            if bx + pw > max_x && bx > tx {
                bx = tx;
                by += 24.0;
                pill.setFrameOrigin(CGPoint::new(bx, by));
            }
            doc.addSubview(&pill);
            bx += pw + 6.0;
        }

        let sub_y = (by + 25.0).max(icon_y + 29.0);
        let sub_lbl = make_mono_digit_label(subtitle, 12.0, false, true, m);
        sub_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
        sub_lbl.setFrame(rect(tx, sub_y, max_tw, 17.0));
        doc.addSubview(&sub_lbl);

        (sub_y + 30.0).max(icon_y + 64.0)
    }

    fn render_action_bar(
        &self,
        doc: &NSView,
        px: f64,
        start_y: f64,
        cw: f64,
        actions: &[ActionSpec],
    ) -> f64 {
        let m = self.mtm();
        let mut ax = px;
        let mut ay = start_y;
        let btn_h = 30.0;
        let max_x = px + cw;
        for spec in actions {
            let bw = measure_capsule_w(&spec.title, 12.0, m);
            if ax + bw > max_x && ax > px {
                ax = px;
                ay += btn_h + 8.0;
            }
            let btn = MistCapsuleButton::new(
                &spec.title,
                rect(ax, ay, bw, btn_h),
                spec.tone,
                12.0,
                spec.tag,
                self,
                spec.action,
                m,
            );
            btn.set_enabled(spec.enabled);
            doc.addSubview(&btn);
            ax += bw + 8.0;
        }
        ay + btn_h + 18.0
    }

    fn render_spec_tile(
        &self,
        doc: &NSView,
        px: f64,
        start_y: f64,
        cw: f64,
        rows: &[(&str, String)],
    ) -> f64 {
        if rows.is_empty() {
            return start_y;
        }
        let m = self.mtm();
        let tile = GlassModuleView::new(rect(px, start_y, cw, 60.0), 14.0, ModuleTone::Tile, m);
        doc.addSubview(&tile);

        let key_w = 104.0;
        let val_x = 16.0 + key_w + 10.0;
        let val_w = (cw - val_x - 16.0).max(120.0);
        let mut ry = 0.0;

        for (i, (k, val)) in rows.iter().enumerate() {
            let (vl, vh) =
                measure_wrapped_label(val, 12.0, false, true, val_w, &NSColor::labelColor(), m);
            let clamped_h = vh.min(72.0);
            let row_h = (clamped_h + 20.0).max(38.0);
            if i > 0 {
                add_hairline(&tile, rect(16.0, ry, cw - 32.0, 0.5));
            }
            let kl = make_colored_label(k, 12.0, false, &NSColor::secondaryLabelColor(), m);
            kl.setFrame(rect(16.0, ry + 10.0, key_w, 18.0));
            tile.addSubview(&kl);

            vl.setLineBreakMode(if vh > 72.0 {
                NSLineBreakMode::ByTruncatingTail
            } else {
                NSLineBreakMode::ByWordWrapping
            });
            vl.setAlignment(NSTextAlignment::Right);
            vl.setFrame(rect(val_x, ry + 10.0, val_w, clamped_h));
            vl.setToolTip(Some(&ns(val)));
            tile.addSubview(&vl);

            ry += row_h;
        }
        tile.setFrame(rect(px, start_y, cw, ry));
        start_y + ry
    }

    fn render_caveats_card(
        &self,
        doc: &NSView,
        px: f64,
        start_y: f64,
        cw: f64,
        caveats: &str,
        l: Lang,
    ) -> f64 {
        let m = self.mtm();
        let text_w = (cw - 32.0).max(160.0);
        let (body_lbl, bh) = measure_wrapped_label(
            caveats,
            11.8,
            false,
            true,
            text_w,
            &NSColor::labelColor(),
            m,
        );
        let card_h = 38.0 + bh + 14.0;
        let card = GlassModuleView::new(rect(px, start_y, cw, card_h), 12.0, ModuleTone::Alert, m);
        doc.addSubview(&card);

        symbol_in(
            &card,
            "info.circle",
            rect(14.0, 12.0, 16.0, 16.0),
            12.5,
            true,
            &NSColor::systemOrangeColor(),
        );
        let title = make_colored_label(
            l.t("安装说明", "Caveats"),
            12.0,
            true,
            &NSColor::systemOrangeColor(),
            m,
        );
        title.setFrame(rect(34.0, 11.0, cw - 48.0, 17.0));
        card.addSubview(&title);

        body_lbl.setFrame(rect(16.0, 34.0, text_w, bh));
        card.addSubview(&body_lbl);
        start_y + card_h
    }

    fn render_discover_welcome(
        &self,
        host: &NSView,
        w: f64,
        h: f64,
        snap: &BrewSnapshot,
        busy: bool,
        l: Lang,
    ) {
        let m = self.mtm();
        let cx = (w * 0.5).round();
        let mut y = (h * 0.28).round().max(48.0);

        let well = GlassModuleView::new(
            rect(cx - 24.0, y, 48.0, 48.0),
            14.0,
            ModuleTone::IconWell,
            m,
        );
        host.addSubview(&well);
        symbol_in(
            &well,
            "magnifyingglass",
            rect(0.0, 0.0, 48.0, 48.0),
            20.0,
            false,
            &NSColor::controlAccentColor(),
        );
        y += 62.0;

        let title = make_label(
            l.t("探索 Homebrew 软件包", "Discover Homebrew Packages"),
            17.0,
            true,
            false,
            m,
        );
        title.setAlignment(NSTextAlignment::Center);
        title.setFrame(rect(24.0, y, w - 48.0, 24.0));
        host.addSubview(&title);
        y += 28.0;

        let sub = if snap.catalog_count > 0 {
            if l == Lang::Zh {
                format!(
                    "已就绪 {} 个本地索引词条，支持识别 Homebrew 与本机已装应用",
                    snap.catalog_count
                )
            } else {
                format!(
                    "{} cached entries ready · detects both Homebrew & local .app installs",
                    snap.catalog_count
                )
            }
        } else {
            l.t(
                "支持搜索 Formula 与 Cask，自动识别本机已装应用",
                "Search formulae & casks with automatic local .app detection",
            )
            .into()
        };
        let sub_lbl = make_colored_label(&sub, 12.2, false, &NSColor::secondaryLabelColor(), m);
        sub_lbl.setAlignment(NSTextAlignment::Center);
        sub_lbl.setFrame(rect(32.0, y, w - 64.0, 20.0));
        host.addSubview(&sub_lbl);
        y += 34.0;

        let gap = 8.0;
        let widths: Vec<f64> = QUICK_QUERIES
            .iter()
            .map(|q| measure_capsule_w(q, 11.8, m).max(74.0))
            .collect();
        let row_count = 3usize;
        for row_idx in 0..2 {
            let slice = &QUICK_QUERIES[row_idx * row_count..(row_idx + 1) * row_count];
            let w_slice = &widths[row_idx * row_count..(row_idx + 1) * row_count];
            let total_w: f64 =
                w_slice.iter().sum::<f64>() + gap * (slice.len().saturating_sub(1) as f64);
            let mut qx = ((w - total_w) * 0.5).round();
            for (j, (q, bw)) in slice.iter().zip(w_slice.iter()).enumerate() {
                let idx = row_idx * row_count + j;
                let btn = MistCapsuleButton::new(
                    q,
                    rect(qx, y, *bw, 28.0),
                    CapsuleTone::SoftNeutral,
                    11.8,
                    idx as isize,
                    self,
                    sel!(tidoBrewQuickSearch:),
                    m,
                );
                btn.set_enabled(!busy);
                host.addSubview(&btn);
                qx += bw + gap;
            }
            y += 36.0;
        }
        self.ivars().body.borrow_mut().brew_quick_queries =
            QUICK_QUERIES.iter().map(|s| (*s).to_owned()).collect();
    }

    fn render_detail_empty(
        &self,
        host: &NSView,
        w: f64,
        h: f64,
        tab: BrewTab,
        busy: bool,
        l: Lang,
    ) {
        let m = self.mtm();
        let cx = (w * 0.5).round();
        let cy = (h * 0.36).round();
        if tab == BrewTab::Outdated {
            let well = GlassModuleView::new(
                rect(cx - 24.0, cy, 48.0, 48.0),
                14.0,
                ModuleTone::SuccessPill,
                m,
            );
            host.addSubview(&well);
            symbol_in(
                &well,
                "checkmark.circle",
                rect(0.0, 0.0, 48.0, 48.0),
                20.0,
                false,
                &NSColor::systemGreenColor(),
            );
            let title = make_label(
                l.t("所有软件包均为最新版本", "All packages are up to date"),
                15.0,
                true,
                false,
                m,
            );
            title.setAlignment(NSTextAlignment::Center);
            title.setFrame(rect(24.0, cy + 60.0, w - 48.0, 22.0));
            host.addSubview(&title);

            let bw = if l == Lang::Zh { 98.0 } else { 112.0 };
            let btn = MistCapsuleButton::new(
                l.t("更新索引", "Update Index"),
                rect((cx - bw * 0.5).round(), cy + 94.0, bw, 30.0),
                CapsuleTone::SoftNeutral,
                12.0,
                0,
                self,
                sel!(tidoBrewUpdate:),
                m,
            );
            btn.set_enabled(!busy);
            host.addSubview(&btn);
            return;
        }
        let msg = match tab {
            BrewTab::Services => l.t("选择左侧服务查看详情", "Select a service to inspect"),
            BrewTab::Discover => l.t(
                "没有找到匹配的 Formula 或 Cask",
                "No matching formulae or casks found",
            ),
            _ => l.t("选择左侧软件包查看详情", "Select a package to inspect"),
        };
        let lbl = make_colored_label(msg, 13.0, false, &NSColor::secondaryLabelColor(), m);
        lbl.setAlignment(NSTextAlignment::Center);
        lbl.setFrame(rect(24.0, h * 0.44, w - 48.0, 22.0));
        host.addSubview(&lbl);
    }

    fn push_brew_action(&self, action: BrewRowAction) -> usize {
        let mut list = self.ivars().brew_row_actions.borrow_mut();
        let idx = list.len();
        list.push(action);
        idx
    }

    fn render_brew_missing(&self, body: &NSView, w: f64, h: f64, l: Lang) {
        let m = self.mtm();
        let cx = (w * 0.5).round();
        let y = (h * 0.30).round();

        make_glass_icon_well(
            body,
            rect(cx - 28.0, y, 56.0, 56.0),
            "shippingbox.and.arrow.backward",
            22.0,
            false,
            &NSColor::secondaryLabelColor(),
        );
        let title = make_label(
            l.t("未检测到 Homebrew", "Homebrew Not Installed"),
            22.0,
            true,
            false,
            m,
        );
        title.setAlignment(NSTextAlignment::Center);
        title.setFrame(rect(40.0, y + 72.0, w - 80.0, 28.0));
        body.addSubview(&title);

        let sub = make_colored_label(
            l.t(
                "检测到标准路径（/opt/homebrew 或 /usr/local）下未安装 Homebrew，可复制官方命令到终端安装。",
                "Homebrew was not found in /opt/homebrew or /usr/local. Copy the official command to install in Terminal.",
            ),
            13.0,
            false,
            &NSColor::secondaryLabelColor(),
            m,
        );
        sub.setAlignment(NSTextAlignment::Center);
        sub.setFrame(rect(80.0, y + 108.0, w - 160.0, 22.0));
        body.addSubview(&sub);

        let bw = if l == Lang::Zh { 176.0 } else { 200.0 };
        let btn = MistCapsuleButton::new(
            l.t("复制官方安装命令", "Copy Install Command"),
            rect((cx - bw * 0.5).round(), y + 148.0, bw, 36.0),
            CapsuleTone::PrimaryAccent,
            13.0,
            0,
            self,
            sel!(tidoBrewCopyInstall:),
            m,
        );
        body.addSubview(&btn);
    }

    fn render_brew_empty_or_loading(
        &self,
        body: &NSView,
        w: f64,
        h: f64,
        env: &brew::BrewEnv,
        l: Lang,
        busy: bool,
    ) {
        let m = self.mtm();
        let card_w = 400.0;
        let card_h = if busy { 188.0 } else { 172.0 };
        let card_x = ((w - card_w) * 0.5).round();
        let card_y = ((h - card_h) * 0.44).round();
        let card = GlassModuleView::new(
            rect(card_x, card_y, card_w, card_h),
            18.0,
            ModuleTone::Card,
            m,
        );
        body.addSubview(&card);

        let cx = card_w * 0.5;
        let well = GlassModuleView::new(
            rect(cx - 18.0, 22.0, 36.0, 36.0),
            10.0,
            ModuleTone::IconWell,
            m,
        );
        card.addSubview(&well);
        symbol_in(
            &well,
            "shippingbox",
            rect(0.0, 0.0, 36.0, 36.0),
            16.0,
            false,
            &NSColor::controlAccentColor(),
        );

        if busy {
            let title = make_label(
                l.t("正在读取 Homebrew…", "Loading Homebrew…"),
                15.0,
                true,
                false,
                m,
            );
            title.setAlignment(NSTextAlignment::Center);
            title.setFrame(rect(20.0, 68.0, card_w - 40.0, 22.0));
            card.addSubview(&title);

            let status = make_colored_label(
                l.t("检测已安装软件包…", "Checking installed packages…"),
                12.0,
                false,
                &NSColor::secondaryLabelColor(),
                m,
            );
            status.setAlignment(NSTextAlignment::Center);
            status.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
            status.setFrame(rect(24.0, 94.0, card_w - 48.0, 18.0));
            card.addSubview(&status);

            let bar = NSProgressIndicator::initWithFrame(
                NSProgressIndicator::alloc(m),
                rect(40.0, 118.0, card_w - 80.0, 12.0),
            );
            bar.setIndeterminate(true);
            unsafe { bar.startAnimation(None) };
            card.addSubview(&bar);

            let cancel_btn = MistCapsuleButton::new(
                l.t("取消", "Cancel"),
                rect((cx - 46.0).round(), 142.0, 92.0, 28.0),
                CapsuleTone::SoftNeutral,
                12.0,
                TAG_CANCEL,
                self,
                sel!(tidoClick:),
                m,
            );
            card.addSubview(&cancel_btn);

            self.ivars().body.borrow_mut().controls = Some(Controls {
                status,
                bar,
                cancel_btn,
                status_w_full: card_w - 48.0,
                status_w_bar: card_w - 48.0,
                last_status: RefCell::new(String::new()),
                last_bar_step: Cell::new(-1),
            });
            return;
        }

        let title = make_label(
            l.t("尚未读取 Homebrew 数据", "Homebrew Data Not Loaded"),
            15.0,
            true,
            false,
            m,
        );
        title.setAlignment(NSTextAlignment::Center);
        title.setFrame(rect(20.0, 68.0, card_w - 40.0, 22.0));
        card.addSubview(&title);

        let sub = make_colored_label(
            &format!(
                "{} · {}",
                env.prefix.display(),
                l.t(
                    "按需读取，零后台常驻开销",
                    "On-demand, zero background cost"
                )
            ),
            11.8,
            false,
            &NSColor::secondaryLabelColor(),
            m,
        );
        sub.setAlignment(NSTextAlignment::Center);
        sub.setFrame(rect(20.0, 94.0, card_w - 40.0, 18.0));
        card.addSubview(&sub);

        let bw = if l == Lang::Zh { 112.0 } else { 126.0 };
        let upd_w = if l == Lang::Zh { 132.0 } else { 142.0 };
        let gap = 10.0;
        let gx = ((card_w - bw - upd_w - gap) * 0.5).round();
        let load_btn = MistCapsuleButton::new(
            l.t("重新读取", "Load Installed"),
            rect(gx, 124.0, bw, 32.0),
            CapsuleTone::PrimaryAccent,
            12.2,
            0,
            self,
            sel!(tidoBrewLoad:),
            m,
        );
        card.addSubview(&load_btn);

        let upd_btn = MistCapsuleButton::new(
            l.t("更新索引并读取", "Update & Load"),
            rect(gx + bw + gap, 124.0, upd_w, 32.0),
            CapsuleTone::SoftNeutral,
            12.2,
            0,
            self,
            sel!(tidoBrewUpdate:),
            m,
        );
        card.addSubview(&upd_btn);
    }
}
