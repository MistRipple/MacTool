//! Direction A borderless Tahoe Live Monitor (`Mode::Monitor`) page:
//! full-width smooth timeline chart, dimension chips, software-aggregated process tree
//! (expandable child PIDs), listening ports switcher, and zero-`sudo` safe stop actions.
use super::*;
use crate::core::telemetry::{
    AppProcessGroup, GroupMatch, MonitorSnapshot, MonitorSort, MonitorTab, MonitorViewMode,
    PortEntry, ProcessLockReason, format_gb_compact, format_gib_compact, format_gib_one_decimal,
    format_rate, format_rate_short, group_matches_query, port_matches_query,
};
use crate::ui::glass::{
    FloatingPillView, GlassModuleView, ModuleTone, TimelineChartView, add_color_dot,
};

const ROW_H: f64 = 50.0;
const CHILD_H: f64 = 38.0;
const HEADER_BAND_H: f64 = 56.0;
const CHIP_BAND_H: f64 = 34.0;
const CHART_BAND_H: f64 = 136.0;
const SWITCH_BAND_H: f64 = 36.0;
const COL_ICON_W: f64 = 32.0;

fn make_mon_dot(
    parent: &NSView,
    frame: CGRect,
    radius: f64,
    color: &NSColor,
    mtm: MainThreadMarker,
) -> Retained<NSView> {
    let dot = NSView::initWithFrame(NSView::alloc(mtm), frame);
    dot.setWantsLayer(true);
    if let Some(layer) = dot.layer() {
        layer.setCornerRadius(radius);
        layer.setBackgroundColor(Some(&color.CGColor()));
    }
    parent.addSubview(&dot);
    dot
}

#[derive(PartialEq, Eq)]
struct MonitorChromeSig {
    w: i32,
    h: i32,
    tab: MonitorTab,
    view_mode: MonitorViewMode,
    sort: MonitorSort,
    sort_desc: bool,
    query: String,
    lang: Lang,
    dark: bool,
    has_snap: bool,
    has_gpu_series: bool,
    power_chart_mode: bool,
}

type ChildKey = (i32, u64, bool, bool);
type AppRowKey = (
    String,
    i32,
    u64,
    usize,
    Vec<u16>,
    Option<ProcessLockReason>,
    bool,
    Vec<ChildKey>,
);
type PortRowKey = (
    u16,
    String,
    String,
    String,
    i32,
    u64,
    Option<ProcessLockReason>,
    bool,
);

struct MonitorChildLive {
    title_lbl: Retained<NSTextField>,
    io_lbl: Retained<NSTextField>,
    mem_lbl: Retained<NSTextField>,
    cpu_lbl: Retained<NSTextField>,
}

struct MonitorAppRowLive {
    sub_lbl: Retained<NSTextField>,
    io_lbl: Retained<NSTextField>,
    mem_lbl: Retained<NSTextField>,
    cpu_lbl: Retained<NSTextField>,
    children: Vec<MonitorChildLive>,
}

struct MonitorAppRowSlot {
    row: Retained<TidoInteractiveRow>,
    divider: Retained<NSView>,
    chev_btn: Retained<NSButton>,
    icon_iv: Retained<NSImageView>,
    fallback_well: Retained<GlassModuleView>,
    fallback_iv: Retained<NSImageView>,
    name_lbl: Retained<NSTextField>,
    badges_host: Retained<MistFlippedView>,
    sub_lbl: Retained<NSTextField>,
    io_lbl: Retained<NSTextField>,
    mem_lbl: Retained<NSTextField>,
    cpu_lbl: Retained<NSTextField>,
    stop_pill: Retained<FloatingPillView>,
    stop_btn: Retained<NSButton>,
    exp_hit: Retained<NSButton>,
    populated: bool,
    last_y: f64,
    last_divider_hidden: bool,
    last_expandable: bool,
    last_tag: isize,
    last_icon_key: Option<String>,
    last_fallback_sys: bool,
    last_name: String,
    last_name_w: f64,
    last_bundle: Option<String>,
    last_badges: (Vec<u16>, Option<ProcessLockReason>),
    last_badges_x: f64,
    last_sub: String,
    last_io: String,
    last_mem: String,
    last_cpu: String,
    last_cpu_hot: bool,
    last_locked: bool,
    last_busy: bool,
}

struct TimelineLiveRefs {
    chart: Retained<TimelineChartView>,
    legend_prim: Option<Retained<NSTextField>>,
    legend_sec_dot: Option<Retained<NSView>>,
    legend_sec: Option<Retained<NSTextField>>,
    legend_right: Option<Retained<NSTextField>>,
    card_w: f64,
}

pub(in crate::ui::app) struct MonitorLiveState {
    chrome_sig: MonitorChromeSig,
    chips_host: Retained<MistFlippedView>,
    last_port_chip_count: usize,
    switcher_host: Retained<MistFlippedView>,
    last_switcher_counts: (usize, usize),
    timeline: TimelineLiveRefs,
    scroll: Retained<NSScrollView>,
    scroll_w: f64,
    scroll_h: f64,
    pooled_doc: Option<Retained<MistFlippedView>>,
    pooled_slots: Vec<MonitorAppRowSlot>,
    pooled_toggle: Option<Retained<MistCapsuleButton>>,
    pooled_toggle_sig: Option<(bool, bool, usize, i32)>,
    pooled_doc_h: f64,
    apps_sig: Option<(bool, bool, usize, Vec<AppRowKey>)>,
    apps_rows: Vec<MonitorAppRowLive>,
    ports_sig: Option<Vec<PortRowKey>>,
}

fn app_sub_meta(g: &AppProcessGroup, l: Lang) -> String {
    if g.process_count > 1 {
        format!(
            "{} {} · PID {} · {} {}",
            g.process_count,
            l.t("个进程", "procs"),
            g.primary_pid,
            g.thread_count,
            l.t("线程", "threads")
        )
    } else {
        format!(
            "PID {} · {} {}",
            g.primary_pid,
            g.thread_count,
            l.t("线程", "threads")
        )
    }
}

fn io_rate_str(read_bps: u64, write_bps: u64) -> String {
    let io_total = read_bps.saturating_add(write_bps);
    if io_total >= 1024 {
        format!(
            "↓{} ↑{}",
            format_rate_short(read_bps),
            format_rate_short(write_bps)
        )
    } else {
        "—".into()
    }
}

fn app_io_str(g: &AppProcessGroup) -> String {
    io_rate_str(g.disk_read_bps, g.disk_write_bps)
}

fn child_title_str(child: &crate::core::telemetry::ProcessDetail, l: Lang) -> String {
    format!(
        "{}  ·  PID {}  ·  {} {}",
        child.name,
        child.pid,
        child.thread_count,
        l.t("线程", "threads")
    )
}

fn nice_rate_ceiling(max_val: f64) -> f64 {
    let min_floor = 100_000.0; // 100 KB/s
    let target = (max_val * 1.18).max(min_floor);
    let exp = target.log10().floor();
    let base = 10f64.powf(exp);
    let frac = target / base;
    let nice = if frac <= 1.0 {
        1.0
    } else if frac <= 2.0 {
        2.0
    } else if frac <= 5.0 {
        5.0
    } else {
        10.0
    };
    nice * base
}

fn nice_watt_ceiling(max_val: f64) -> f64 {
    let target = (max_val * 1.2).max(15.0);
    (target / 10.0).ceil() * 10.0
}

fn series_stats(data: &[f64]) -> (f64, f64, f64) {
    if data.is_empty() {
        return (0.0, 0.0, 0.0);
    }
    let cur = *data.last().unwrap_or(&0.0);
    let peak = data.iter().copied().fold(0.0f64, f64::max);
    let avg = data.iter().sum::<f64>() / data.len() as f64;
    (cur, peak, avg)
}

#[allow(clippy::too_many_arguments)]
fn make_chip(
    parent: &NSView,
    x: f64,
    y: f64,
    label: &str,
    dot_rgba: Option<(f64, f64, f64, f64)>,
    active: bool,
    tag: isize,
    target: &Controller,
    action: objc2::runtime::Sel,
) -> f64 {
    let m = parent.mtm();
    let lbl = make_mono_digit_label(label, 11.8, active, !active, m);
    lbl.setTextColor(Some(&*if active {
        NSColor::labelColor()
    } else {
        NSColor::secondaryLabelColor()
    }));
    lbl.sizeToFit();
    let tw = lbl.frame().size.width.ceil();
    let dot_w = if dot_rgba.is_some() { 13.0 } else { 0.0 };
    let pad_x = if active { 11.0 } else { 7.0 };
    let chip_w = (tw + dot_w + pad_x * 2.0).ceil();
    let chip_h = 25.0;

    if active {
        let pill = GlassModuleView::new(
            rect(x, y, chip_w, chip_h),
            chip_h * 0.5,
            ModuleTone::SoftPill,
            m,
        );
        parent.addSubview(&pill);
    }
    if let Some((cr, cg, cb, ca)) = dot_rgba {
        add_color_dot(
            parent,
            rect(x + pad_x, y + 9.0, 7.0, 7.0),
            3.5,
            &NSColor::colorWithSRGBRed_green_blue_alpha(cr, cg, cb, ca),
        );
    }
    lbl.setFrame(rect(x + pad_x + dot_w, y + 5.0, tw + 2.0, 15.0));
    parent.addSubview(&lbl);

    let hit = make_transparent_hit_button(rect(x, y, chip_w, chip_h), tag, m);
    unsafe {
        hit.setTarget(Some(target));
        hit.setAction(Some(action));
    }
    hit.setTitle(&ns(label));
    parent.addSubview(&hit);

    chip_w + 8.0
}

fn add_port_badge(parent: &NSView, x: f64, y: f64, port: u16, proto: Option<&str>) -> f64 {
    let m = parent.mtm();
    let txt = format!(":{port}");
    let is_udp = proto.is_some_and(|p| p.eq_ignore_ascii_case("UDP"));
    let col = if is_udp {
        NSColor::systemTealColor()
    } else {
        NSColor::systemBlueColor()
    };
    let tone = if is_udp {
        ModuleTone::SuccessPill
    } else {
        ModuleTone::AccentPill
    };
    let (pill, pw) = make_glass_pill(&txt, tone, &col, CGPoint::new(x, y), m);
    parent.addSubview(&pill);
    pw + 6.0
}

fn add_lock_badge(parent: &NSView, x: f64, y: f64, reason: ProcessLockReason, l: Lang) -> f64 {
    let m = parent.mtm();
    let (pill, pw) = make_glass_pill(
        reason.label(l),
        ModuleTone::SoftPill,
        &NSColor::secondaryLabelColor(),
        CGPoint::new(x, y),
        m,
    );
    parent.addSubview(&pill);
    pw + 6.0
}

fn make_hover_stop_button(
    ctrl: &Controller,
    target_idx: usize,
    row_w: f64,
    row_h: f64,
    l: Lang,
    busy: bool,
) -> Retained<FloatingPillView> {
    let m = ctrl.mtm();
    let sz = 28.0;
    let px = (row_w - sz - 10.0).max(100.0);
    let py = ((row_h - sz) * 0.5).round();
    let container = FloatingPillView::new(rect(px, py, sz, sz), sz * 0.5, m);
    let surface = container.surface();

    let tint = if busy {
        NSColor::tertiaryLabelColor()
    } else {
        NSColor::systemRedColor()
    };
    let tooltip = l.t(
        "强制终止进程（按住 ⌥ 点击可优雅退出）",
        "Force stop process (Option-click to quit gracefully)",
    );
    let btn = make_symbol_button_sized(
        "stop.fill",
        10.0,
        false,
        tooltip,
        rect(0.0, 0.0, sz, sz),
        target_idx as isize,
        Some(&tint),
        ctrl,
        sel!(tidoMonStop:),
        m,
    );
    btn.setEnabled(!busy);
    surface.addSubview(&btn);

    container
}

fn headline_and_meta(tab: MonitorTab, snap: Option<&MonitorSnapshot>, l: Lang) -> (String, String) {
    let Some(m) = snap else {
        return (
            "—".into(),
            l.t("正在采样实时硬件与进程…", "Sampling live telemetry…")
                .into(),
        );
    };
    let s = &m.system;
    match tab {
        MonitorTab::Cpu => {
            let gpu_part = s
                .gpu
                .as_ref()
                .and_then(|g| g.utilization_percent)
                .map_or_else(String::new, |u| format!("GPU {u:.0}% · "));
            let temp_part = s
                .cpu_temp_c
                .map_or_else(String::new, |t| format!(" · {t:.0}°C"));
            (
                format!("{:.0}%", s.cpu_percent.clamp(0.0, 100.0)),
                format!(
                    "{gpu_part}{} {:.2}{temp_part} · {} {}",
                    l.t("负载", "Load"),
                    s.load_avg_1m,
                    m.total_processes,
                    l.t("个进程", "procs")
                ),
            )
        }
        MonitorTab::Memory => {
            let mem = &s.memory;
            let swap_part = if mem.swap_used_bytes >= 32 * 1024 * 1024 {
                format!(
                    " · {} {}",
                    l.t("交换", "Swap"),
                    format_gib_one_decimal(mem.swap_used_bytes)
                )
            } else {
                String::new()
            };
            (
                format_gib_one_decimal(s.mem_used_bytes),
                format!(
                    "/ {} · {} · {} {} · {} {}{swap_part}",
                    format_gib_compact(s.mem_total_bytes),
                    mem.pressure.label(l),
                    l.t("活跃", "Active"),
                    format_gib_one_decimal(mem.active_bytes),
                    l.t("压缩", "Comp"),
                    format_gib_one_decimal(mem.compressed_bytes),
                ),
            )
        }
        MonitorTab::Network => (
            format!("↓ {}", format_rate(s.network.rx_bytes_per_sec)),
            format!(
                "↑ {} · {} · {} {}",
                format_rate(s.network.tx_bytes_per_sec),
                s.network.interface,
                m.ports.len(),
                l.t("个监听端口", "listening ports")
            ),
        ),
        MonitorTab::PowerDisk => {
            if let Some(bat) = s.battery.as_ref() {
                let w = bat
                    .system_power_watts
                    .or(bat.watts)
                    .map_or_else(|| format!("{}%", bat.percent), |x| format!("{x:.1}W"));
                let io = format!(
                    "{} {} / {} {}",
                    l.t("读", "R"),
                    format_rate_short(s.disk_io.read_bytes_per_sec),
                    l.t("写", "W"),
                    format_rate_short(s.disk_io.write_bytes_per_sec)
                );
                let free = s.storage.as_ref().map_or_else(String::new, |st| {
                    format!(
                        " · {} {}",
                        l.t("可用", "Free"),
                        format_gb_compact(st.available)
                    )
                });
                let state_lbl = if bat.charging {
                    l.t("充电中", "Charging")
                } else if bat.external_power {
                    l.t("外接电源", "AC")
                } else {
                    l.t("电池供电", "Battery")
                };
                (w, format!("{}% {state_lbl} · {io}{free}", bat.percent))
            } else {
                let head = format!(
                    "{} {} / {} {}",
                    l.t("读", "R"),
                    format_rate_short(s.disk_io.read_bytes_per_sec),
                    l.t("写", "W"),
                    format_rate_short(s.disk_io.write_bytes_per_sec)
                );
                let free = s.storage.as_ref().map_or_else(String::new, |st| {
                    format!(
                        "{} {} / {}",
                        l.t("磁盘可用", "Free"),
                        format_gb_compact(st.available),
                        format_gb_compact(st.total)
                    )
                });
                (head, free)
            }
        }
    }
}

impl Controller {
    pub(super) fn render_monitor(&self, body: &NSView, w: f64, h: f64, l: Lang) {
        let m = self.mtm();
        let cw = (w - PAGE_PAD_X * 2.0).max(240.0);
        let tab = self.ivars().monitor_tab.get();
        let snap = self.ivars().monitor_snapshot.borrow().clone();
        let (head, sub) = headline_and_meta(tab, snap.as_ref(), l);

        // Persistent Row 1: live headline + meta + search field + Pause/Resume + Refresh
        let head_lbl = make_mono_digit_label(&head, 32.0, true, false, m);
        head_lbl.setFrame(rect(PAGE_PAD_X, 5.0, 220.0, 40.0));
        body.addSubview(&head_lbl);
        let tw = {
            head_lbl.sizeToFit();
            let w_fit = head_lbl.frame().size.width.ceil().min(260.0);
            head_lbl.setFrame(rect(PAGE_PAD_X, 5.0, w_fit + 8.0, 40.0));
            w_fit
        };

        let mut rx = PAGE_PAD_X + cw;
        let ctrl_y = 14.0;

        let refresh_w = if l == Lang::Zh { 62.0 } else { 70.0 };
        rx -= refresh_w;
        let refresh_btn = MistCapsuleButton::new(
            l.t("刷新", "Refresh"),
            rect(rx, ctrl_y, refresh_w, 28.0),
            CapsuleTone::PrimaryAccent,
            12.0,
            0,
            self,
            sel!(tidoMonRefresh:),
            m,
        );
        body.addSubview(&refresh_btn);
        rx -= 8.0;

        let paused = self.ivars().monitor_paused.get();
        let pause_w = if l == Lang::Zh { 60.0 } else { 68.0 };
        rx -= pause_w;
        let pause_btn = MistCapsuleButton::new(
            if paused {
                l.t("继续", "Resume")
            } else {
                l.t("暂停", "Pause")
            },
            rect(rx, ctrl_y, pause_w, 28.0),
            CapsuleTone::SoftNeutral,
            12.0,
            0,
            self,
            sel!(tidoMonTogglePause:),
            m,
        );
        body.addSubview(&pause_btn);
        rx -= 8.0;

        let search_w = 238.0;
        rx -= search_w;
        let search = NSSearchField::initWithFrame(
            NSSearchField::alloc(m),
            rect(rx, ctrl_y + 1.0, search_w, 26.0),
        );
        search.setPlaceholderString(Some(&ns(
            l.t("搜索端口、进程名或程序名", "Search port, process or app")
        )));
        search.setToolTip(Some(&ns(l.t(
            "支持按端口号（如 8080 或 :8080）、进程名、PID 或程序名即时搜索（⌘F）",
            "Live search by port (8080 or :8080), process, PID or app name (⌘F)",
        ))));
        search.setStringValue(&ns(&self.ivars().monitor_query.borrow()));
        search.setSendsWholeSearchString(false);
        search.setSendsSearchStringImmediately(true);
        unsafe {
            search.setTarget(Some(self));
            search.setAction(Some(sel!(tidoMonitorSearch:)));
        }
        body.addSubview(&search);

        let sub_x = PAGE_PAD_X + tw + 14.0;
        let sub_w = (rx - sub_x - 12.0).max(80.0);
        let sub_lbl = make_mono_digit_label(&sub, 12.2, false, true, m);
        sub_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        sub_lbl.setFrame(rect(sub_x, 20.0, sub_w, 17.0));
        body.addSubview(&sub_lbl);

        let live_host = MistFlippedView::new(
            rect(0.0, HEADER_BAND_H, w, (h - HEADER_BAND_H).max(160.0)),
            m,
        );
        body.addSubview(&live_host);

        {
            let mut bv = self.ivars().body.borrow_mut();
            bv.search_field = Some(search);
            bv.monitor_pause_btn = Some(pause_btn);
            bv.monitor_headline_lbl = Some(head_lbl);
            bv.monitor_sub_lbl = Some(sub_lbl);
            bv.monitor_live_host = Some(live_host);
            bv.monitor_live = None;
        }

        self.refresh_monitor_live_ui();
    }

    pub(in crate::ui::app) fn refresh_monitor_live_ui(&self) {
        let v = self.ivars();
        let (live_host, head_lbl, sub_lbl, prev_clip) = {
            let bv = v.body.borrow();
            (
                bv.monitor_live_host.clone(),
                bv.monitor_headline_lbl.clone(),
                bv.monitor_sub_lbl.clone(),
                bv.monitor_clip.clone(),
            )
        };
        let Some(host) = live_host else {
            return;
        };
        let l = language();
        let m = self.mtm();
        let tab = v.monitor_tab.get();
        let view_mode = v.monitor_view.get();
        let sort = v.monitor_sort.get();
        let sort_desc = v.monitor_sort_desc.get();
        let query = v.monitor_query.borrow().trim().to_owned();
        let snap = v.monitor_snapshot.borrow().clone();

        if let (Some(hl), Some(sl)) = (head_lbl, sub_lbl) {
            let (head, sub) = headline_and_meta(tab, snap.as_ref(), l);
            hl.setStringValue(&ns(&head));
            hl.sizeToFit();
            let hw = hl.frame().size.width.ceil().min(260.0);
            hl.setFrame(rect(PAGE_PAD_X, 5.0, hw + 8.0, 40.0));
            let old_sf = sl.frame();
            let new_x = PAGE_PAD_X + hw + 14.0;
            let right_edge = old_sf.origin.x + old_sf.size.width;
            sl.setFrame(rect(
                new_x,
                old_sf.origin.y,
                (right_edge - new_x).max(60.0),
                old_sf.size.height,
            ));
            sl.setStringValue(&ns(&sub));
        }

        let w = host.bounds().size.width;
        let h = host.bounds().size.height;
        let cw = (w - PAGE_PAD_X * 2.0).max(240.0);
        let dark = is_dark_appearance(&host);

        // Compute live filtered matches upfront so switcher counts stay synced with search.
        let matched_groups: Vec<(&AppProcessGroup, GroupMatch)> = snap
            .as_ref()
            .map(|ms| {
                ms.groups
                    .iter()
                    .filter_map(|g| {
                        let mut gm = group_matches_query(g, &query);
                        if !gm.matched_ports.is_empty() {
                            gm.matched_child_pids = ms
                                .ports
                                .iter()
                                .filter(|p| {
                                    gm.matched_ports.contains(&p.port)
                                        && g.children
                                            .iter()
                                            .any(|c| c.pid == p.pid && c.start_us == p.start_us)
                                })
                                .map(|p| p.pid)
                                .collect();
                            gm.matched_child = !gm.matched_child_pids.is_empty();
                        }
                        gm.matched.then_some((g, gm))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let matched_ports: Vec<&PortEntry> = snap
            .as_ref()
            .map(|ms| {
                ms.ports
                    .iter()
                    .filter(|p| port_matches_query(p, &query))
                    .collect()
            })
            .unwrap_or_default();

        let total_port_count = snap.as_ref().map_or(0, |s| s.ports.len());
        let port_chip_count = if query.is_empty() {
            total_port_count
        } else {
            matched_ports.len()
        };
        let has_gpu_series = snap
            .as_ref()
            .is_some_and(|ms| ms.system.gpu.is_some() && ms.system.gpu_history.len() >= 2);
        let power_chart_mode = snap.as_ref().is_some_and(|ms| {
            ms.system.battery.is_some() && ms.system.power_history.iter().any(|&x| x > 0.1)
        });
        let chrome_sig = MonitorChromeSig {
            w: w.round() as i32,
            h: h.round() as i32,
            tab,
            view_mode,
            sort,
            sort_desc,
            query: query.clone(),
            lang: l,
            dark,
            has_snap: snap.is_some(),
            has_gpu_series,
            power_chart_mode,
        };

        let group_count = matched_groups.len();
        let port_count = matched_ports.len();

        let can_update_in_place = v
            .body
            .borrow()
            .monitor_live
            .as_ref()
            .is_some_and(|st| st.chrome_sig == chrome_sig);
        if can_update_in_place {
            let mut bv = v.body.borrow_mut();
            let Some(st) = bv.monitor_live.as_mut() else {
                return;
            };
            if st.last_port_chip_count != port_chip_count {
                clear_subviews(&st.chips_host);
                self.populate_chips_host(&st.chips_host, tab, port_chip_count, l);
                st.last_port_chip_count = port_chip_count;
            }
            if st.last_switcher_counts != (group_count, port_count) {
                clear_subviews(&st.switcher_host);
                self.populate_switcher_host(
                    &st.switcher_host,
                    view_mode,
                    group_count,
                    port_count,
                    l,
                );
                st.last_switcher_counts = (group_count, port_count);
            }
            self.update_timeline_in_place(&st.timeline, tab, snap.as_ref(), l);
            match view_mode {
                MonitorViewMode::Apps => {
                    let mut sorted = matched_groups;
                    Self::sort_app_matches(&mut sorted, sort, sort_desc);
                    let expanded = v.monitor_expanded.borrow().clone();
                    let collapsed = v.monitor_collapsed.borrow().clone();
                    let stopping = v.monitor_stopping.borrow().clone();
                    let show_all = v.monitor_show_all.get();
                    let total_matching = sorted.len();
                    const DEFAULT_CAP: usize = 45;
                    const SEARCH_CAP: usize = 80;
                    let has_toggle = query.is_empty() && total_matching > DEFAULT_CAP;
                    let render_cap = if !query.is_empty() {
                        SEARCH_CAP
                    } else if show_all {
                        total_matching
                    } else {
                        DEFAULT_CAP
                    };
                    let shown = &sorted[..total_matching.min(render_cap)];
                    let any_expanded = shown.iter().any(|(g, gm)| {
                        !Self::visible_child_indices(g, gm, &expanded, &collapsed, &query)
                            .is_empty()
                    });
                    if snap.is_some() && !shown.is_empty() && !any_expanded {
                        self.sync_pooled_apps_rows(
                            st,
                            shown,
                            &stopping,
                            has_toggle,
                            show_all,
                            total_matching,
                            l,
                        );
                        st.apps_sig = None;
                        st.apps_rows.clear();
                        return;
                    }
                    // Fallback to full apps list when empty or expanded.
                    st.pooled_doc = None;
                    st.pooled_slots.clear();
                    st.pooled_toggle = None;
                    st.pooled_toggle_sig = None;
                    let keys: Vec<AppRowKey> = shown
                        .iter()
                        .map(|(g, gm)| {
                            let child_indices =
                                Self::visible_child_indices(g, gm, &expanded, &collapsed, &query);
                            let mut ordered_ports = gm.matched_ports.clone();
                            for &p in &g.listening_ports {
                                if !ordered_ports.contains(&p) {
                                    ordered_ports.push(p);
                                }
                            }
                            ordered_ports.truncate(3);
                            let children: Vec<ChildKey> = child_indices
                                .into_iter()
                                .map(|ci| {
                                    let c = &g.children[ci];
                                    let hit =
                                        !query.is_empty() && gm.matched_child_pids.contains(&c.pid);
                                    (c.pid, c.start_us, hit, stopping.contains(&c.pid))
                                })
                                .collect();
                            (
                                g.key.clone(),
                                g.primary_pid,
                                g.primary_start_us,
                                g.process_count,
                                ordered_ports,
                                g.lock_reason,
                                stopping.contains(&g.primary_pid),
                                children,
                            )
                        })
                        .collect();
                    let new_sig = (show_all, has_toggle, total_matching, keys);
                    if st.apps_sig.as_ref() == Some(&new_sig) && st.apps_rows.len() == shown.len() {
                        let amber = NSColor::systemOrangeColor();
                        let lbl_col = NSColor::labelColor();
                        let sec_col = NSColor::secondaryLabelColor();
                        for (row_ref, (g, gm)) in st.apps_rows.iter().zip(shown.iter()) {
                            row_ref.sub_lbl.setStringValue(&ns(&app_sub_meta(g, l)));
                            row_ref.io_lbl.setStringValue(&ns(&app_io_str(g)));
                            row_ref.mem_lbl.setStringValue(&ns(&size(g.resident_bytes)));
                            row_ref
                                .cpu_lbl
                                .setStringValue(&ns(&format!("{:.1}%", g.cpu_percent)));
                            row_ref.cpu_lbl.setTextColor(Some(if g.cpu_percent >= 80.0 {
                                &amber
                            } else {
                                &lbl_col
                            }));
                            let child_indices =
                                Self::visible_child_indices(g, gm, &expanded, &collapsed, &query);
                            for (c_ref, ci) in
                                row_ref.children.iter().zip(child_indices.into_iter())
                            {
                                let c = &g.children[ci];
                                c_ref.title_lbl.setStringValue(&ns(&child_title_str(c, l)));
                                c_ref.io_lbl.setStringValue(&ns(&io_rate_str(
                                    c.disk_read_bps,
                                    c.disk_write_bps,
                                )));
                                c_ref.mem_lbl.setStringValue(&ns(&size(c.resident_bytes)));
                                c_ref
                                    .cpu_lbl
                                    .setStringValue(&ns(&format!("{:.1}%", c.cpu_percent)));
                                c_ref.cpu_lbl.setTextColor(Some(if c.cpu_percent >= 5.0 {
                                    &lbl_col
                                } else {
                                    &sec_col
                                }));
                            }
                        }
                    } else {
                        let saved_y = st.scroll.contentView().bounds().origin.y.max(0.0);
                        v.monitor_action_targets.borrow_mut().clear();
                        let scroll_w = st.scroll_w;
                        let scroll_h = st.scroll_h;
                        let (doc_h, rows) = self.build_apps_rows(
                            &st.scroll,
                            scroll_w,
                            scroll_h,
                            snap.as_ref(),
                            sorted,
                            matched_ports.len(),
                            &query,
                            sort,
                            sort_desc,
                            l,
                        );
                        let clip = st.scroll.contentView();
                        let clamped = saved_y.clamp(0.0, (doc_h - scroll_h).max(0.0));
                        if clamped > 0.5 {
                            clip.scrollToPoint(CGPoint::new(0.0, clamped));
                            st.scroll.reflectScrolledClipView(&clip);
                        }
                        v.monitor_scroll_y.set(clamped);
                        st.apps_sig = Some(new_sig);
                        st.apps_rows = rows;
                    }
                }
                MonitorViewMode::Ports => {
                    let mut sorted_ports = matched_ports;
                    Self::sort_port_matches(&mut sorted_ports, sort, sort_desc);
                    let stopping = v.monitor_stopping.borrow().clone();
                    let new_sig: Vec<PortRowKey> = sorted_ports
                        .iter()
                        .map(|p| {
                            (
                                p.port,
                                p.proto.clone(),
                                p.ip_version.clone(),
                                p.bind_addr.clone(),
                                p.pid,
                                p.start_us,
                                p.lock_reason,
                                stopping.contains(&p.pid),
                            )
                        })
                        .collect();
                    if st.ports_sig.as_ref() != Some(&new_sig) {
                        let saved_y = st.scroll.contentView().bounds().origin.y.max(0.0);
                        v.monitor_action_targets.borrow_mut().clear();
                        let scroll_w = st.scroll_w;
                        let scroll_h = st.scroll_h;
                        let doc_h = self.build_ports_rows(
                            &st.scroll,
                            scroll_w,
                            scroll_h,
                            snap.as_ref(),
                            sorted_ports,
                            matched_groups.len(),
                            sort,
                            sort_desc,
                            l,
                        );
                        let clip = st.scroll.contentView();
                        let clamped = saved_y.clamp(0.0, (doc_h - scroll_h).max(0.0));
                        if clamped > 0.5 {
                            clip.scrollToPoint(CGPoint::new(0.0, clamped));
                            st.scroll.reflectScrolledClipView(&clip);
                        }
                        v.monitor_scroll_y.set(clamped);
                        st.ports_sig = Some(new_sig);
                    }
                }
            }
            return;
        }

        if let Some(clip) = prev_clip {
            v.monitor_scroll_y.set(clip.bounds().origin.y.max(0.0));
        }
        v.body.borrow_mut().monitor_live = None;
        clear_subviews(&host);
        v.monitor_action_targets.borrow_mut().clear();

        // 1. Dimension chips row (isolated host so count updates never rebuild the chart or list)
        let chips_host = MistFlippedView::new(rect(PAGE_PAD_X, 2.0, cw, 28.0), m);
        host.addSubview(&chips_host);
        self.populate_chips_host(&chips_host, tab, port_chip_count, l);

        // 2. Full-width elevated timeline card
        let chart_y = CHIP_BAND_H;
        let chart_card = GlassModuleView::new(
            rect(PAGE_PAD_X, chart_y, cw, CHART_BAND_H - 8.0),
            16.0,
            ModuleTone::Card,
            m,
        );
        host.addSubview(&chart_card);
        let timeline = self.populate_timeline_card(&chart_card, tab, snap.as_ref(), l);

        // 3. View switcher (`按软件聚合` | `监听端口`) + Sort pills (switcher isolated)
        let sw_y = chart_y + CHART_BAND_H;
        let sw_w = if l == Lang::Zh { 236.0 } else { 214.0 };
        let switcher_host = MistFlippedView::new(rect(PAGE_PAD_X, sw_y + 2.0, sw_w, 26.0), m);
        host.addSubview(&switcher_host);
        self.populate_switcher_host(&switcher_host, view_mode, group_count, port_count, l);

        let arrow = if sort_desc { " ↓" } else { " ↑" };
        let mut sx = PAGE_PAD_X + cw;
        let sort_items: &[(MonitorSort, &str)] = match view_mode {
            MonitorViewMode::Apps => &[
                (MonitorSort::DiskIo, l.t("磁盘 I/O", "Disk")),
                (MonitorSort::Memory, l.t("内存", "Memory")),
                (MonitorSort::Cpu, "CPU"),
            ],
            MonitorViewMode::Ports => &[
                (MonitorSort::Name, l.t("名称", "Name")),
                (MonitorSort::Port, l.t("端口", "Port")),
            ],
        };
        for &(st, lbl_base) in sort_items {
            let active = sort == st;
            let text_s = if active {
                format!("{lbl_base}{arrow}")
            } else {
                lbl_base.to_owned()
            };
            let lbl = make_mono_digit_label(&text_s, 11.5, active, !active, m);
            lbl.sizeToFit();
            let bw = (lbl.frame().size.width.ceil() + 18.0).max(48.0);
            sx -= bw;
            let tag = match st {
                MonitorSort::Cpu => 0,
                MonitorSort::Memory => 1,
                MonitorSort::DiskIo => 2,
                MonitorSort::Port => 3,
                MonitorSort::Name => 4,
            };
            let _ = make_chip(
                &host,
                sx,
                sw_y + 2.5,
                &text_s,
                None,
                active,
                tag,
                self,
                sel!(tidoMonSort:),
            );
            sx -= 4.0;
        }

        // 4. Elevated content card with column header + scrolling list
        let list_y = sw_y + SWITCH_BAND_H;
        let list_h = (h - list_y - 12.0).max(100.0);
        let list_card = GlassModuleView::new(
            rect(PAGE_PAD_X, list_y, cw, list_h),
            16.0,
            ModuleTone::Card,
            m,
        );
        host.addSubview(&list_card);

        let hdr_col = NSColor::secondaryLabelColor();
        let make_col_hdr = |txt: &str, f: CGRect, align: NSTextAlignment| {
            let lbl = make_colored_label(txt, 11.2, true, &hdr_col, m);
            lbl.setAlignment(align);
            lbl.setFrame(f);
            list_card.addSubview(&lbl);
        };
        let scroll_w = (cw - 2.0).max(220.0);
        let scroll_h = (list_h - 30.0).max(60.0);
        let scroll = NSScrollView::initWithFrame(
            NSScrollView::alloc(m),
            rect(1.0, 29.0, scroll_w, scroll_h),
        );
        scroll.setDrawsBackground(false);
        scroll.setHasHorizontalScroller(false);
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        list_card.addSubview(&scroll);

        let content_w = scroll.contentSize().width.max(240.0);
        match view_mode {
            MonitorViewMode::Apps => {
                make_col_hdr(
                    l.t("应用 / 进程", "App / Process"),
                    rect(63.0, 7.0, 200.0, 15.0),
                    NSTextAlignment::Left,
                );
                make_col_hdr(
                    l.t("磁盘 I/O", "Disk I/O"),
                    rect(1.0 + content_w - 324.0, 7.0, 108.0, 15.0),
                    NSTextAlignment::Right,
                );
                make_col_hdr(
                    l.t("内存", "Memory"),
                    rect(1.0 + content_w - 206.0, 7.0, 76.0, 15.0),
                    NSTextAlignment::Right,
                );
                make_col_hdr(
                    "CPU",
                    rect(1.0 + content_w - 122.0, 7.0, 72.0, 15.0),
                    NSTextAlignment::Right,
                );
            }
            MonitorViewMode::Ports => {
                make_col_hdr(
                    l.t("端口", "Port"),
                    rect(15.0, 7.0, 62.0, 15.0),
                    NSTextAlignment::Left,
                );
                make_col_hdr(
                    l.t("程序 / 进程 · 绑定地址", "App / Process · Bind Address"),
                    rect(117.0, 7.0, 320.0, 15.0),
                    NSTextAlignment::Left,
                );
            }
        }
        line(&list_card, 1.0, 28.0, cw - 2.0);
        let mut live_state = MonitorLiveState {
            chrome_sig,
            chips_host,
            last_port_chip_count: port_chip_count,
            switcher_host,
            last_switcher_counts: (group_count, port_count),
            timeline,
            scroll,
            scroll_w: content_w,
            scroll_h,
            pooled_doc: None,
            pooled_slots: Vec::new(),
            pooled_toggle: None,
            pooled_toggle_sig: None,
            pooled_doc_h: 0.0,
            apps_sig: None,
            apps_rows: Vec::new(),
            ports_sig: None,
        };
        let doc_h = match view_mode {
            MonitorViewMode::Apps => {
                let mut sorted = matched_groups;
                Self::sort_app_matches(&mut sorted, sort, sort_desc);
                let expanded = v.monitor_expanded.borrow().clone();
                let collapsed = v.monitor_collapsed.borrow().clone();
                let stopping = v.monitor_stopping.borrow().clone();
                let show_all = v.monitor_show_all.get();
                let total_matching = sorted.len();
                const DEFAULT_CAP: usize = 45;
                const SEARCH_CAP: usize = 80;
                let has_toggle = query.is_empty() && total_matching > DEFAULT_CAP;
                let render_cap = if !query.is_empty() {
                    SEARCH_CAP
                } else if show_all {
                    total_matching
                } else {
                    DEFAULT_CAP
                };
                let shown = &sorted[..total_matching.min(render_cap)];
                let any_expanded = shown.iter().any(|(g, gm)| {
                    !Self::visible_child_indices(g, gm, &expanded, &collapsed, &query).is_empty()
                });
                if snap.is_some() && !shown.is_empty() && !any_expanded {
                    self.sync_pooled_apps_rows(
                        &mut live_state,
                        shown,
                        &stopping,
                        has_toggle,
                        show_all,
                        total_matching,
                        l,
                    );
                    live_state.pooled_doc_h
                } else {
                    let keys: Vec<AppRowKey> = shown
                        .iter()
                        .map(|(g, gm)| {
                            let child_indices =
                                Self::visible_child_indices(g, gm, &expanded, &collapsed, &query);
                            let mut ordered_ports = gm.matched_ports.clone();
                            for &p in &g.listening_ports {
                                if !ordered_ports.contains(&p) {
                                    ordered_ports.push(p);
                                }
                            }
                            ordered_ports.truncate(3);
                            let children: Vec<ChildKey> = child_indices
                                .into_iter()
                                .map(|ci| {
                                    let c = &g.children[ci];
                                    let hit =
                                        !query.is_empty() && gm.matched_child_pids.contains(&c.pid);
                                    (c.pid, c.start_us, hit, stopping.contains(&c.pid))
                                })
                                .collect();
                            (
                                g.key.clone(),
                                g.primary_pid,
                                g.primary_start_us,
                                g.process_count,
                                ordered_ports,
                                g.lock_reason,
                                stopping.contains(&g.primary_pid),
                                children,
                            )
                        })
                        .collect();
                    let (dh, rows) = self.build_apps_rows(
                        &live_state.scroll,
                        content_w,
                        scroll_h,
                        snap.as_ref(),
                        sorted,
                        matched_ports.len(),
                        &query,
                        sort,
                        sort_desc,
                        l,
                    );
                    live_state.apps_sig = Some((show_all, has_toggle, total_matching, keys));
                    live_state.apps_rows = rows;
                    dh
                }
            }
            MonitorViewMode::Ports => {
                let mut sorted_ports = matched_ports;
                Self::sort_port_matches(&mut sorted_ports, sort, sort_desc);
                let stopping = v.monitor_stopping.borrow().clone();
                live_state.ports_sig = Some(
                    sorted_ports
                        .iter()
                        .map(|p| {
                            (
                                p.port,
                                p.proto.clone(),
                                p.ip_version.clone(),
                                p.bind_addr.clone(),
                                p.pid,
                                p.start_us,
                                p.lock_reason,
                                stopping.contains(&p.pid),
                            )
                        })
                        .collect(),
                );
                self.build_ports_rows(
                    &live_state.scroll,
                    content_w,
                    scroll_h,
                    snap.as_ref(),
                    sorted_ports,
                    matched_groups.len(),
                    sort,
                    sort_desc,
                    l,
                )
            }
        };
        let clip = live_state.scroll.contentView();
        let max_scroll = (doc_h - scroll_h).max(0.0);
        let saved_y = v.monitor_scroll_y.get().clamp(0.0, max_scroll);
        if saved_y > 0.5 {
            clip.scrollToPoint(CGPoint::new(0.0, saved_y));
            live_state.scroll.reflectScrolledClipView(&clip);
        }
        let mut bv = v.body.borrow_mut();
        bv.monitor_clip = Some(clip);
        bv.monitor_live = Some(live_state);
    }

    fn populate_chips_host(
        &self,
        chips_host: &NSView,
        tab: MonitorTab,
        port_chip_count: usize,
        l: Lang,
    ) {
        let net_chip_lbl = if port_chip_count > 0 {
            format!("{} ({port_chip_count})", MonitorTab::Network.label(l))
        } else {
            MonitorTab::Network.label(l).to_owned()
        };
        let mut cx = 0.0;
        cx += make_chip(
            chips_host,
            cx,
            0.0,
            MonitorTab::Cpu.label(l),
            Some((0.18, 0.52, 0.96, 1.0)),
            tab == MonitorTab::Cpu,
            0,
            self,
            sel!(tidoMonTab:),
        );
        cx += make_chip(
            chips_host,
            cx,
            0.0,
            MonitorTab::Memory.label(l),
            Some((0.46, 0.44, 0.94, 1.0)),
            tab == MonitorTab::Memory,
            1,
            self,
            sel!(tidoMonTab:),
        );
        cx += make_chip(
            chips_host,
            cx,
            0.0,
            &net_chip_lbl,
            Some((0.16, 0.72, 0.56, 1.0)),
            tab == MonitorTab::Network,
            2,
            self,
            sel!(tidoMonTab:),
        );
        let _ = make_chip(
            chips_host,
            cx,
            0.0,
            MonitorTab::PowerDisk.label(l),
            Some((0.94, 0.58, 0.16, 1.0)),
            tab == MonitorTab::PowerDisk,
            3,
            self,
            sel!(tidoMonTab:),
        );
    }

    fn populate_switcher_host(
        &self,
        switcher_host: &NSView,
        view_mode: MonitorViewMode,
        group_count: usize,
        port_count: usize,
        l: Lang,
    ) {
        let m = self.mtm();
        let sw_labels = [
            format!("{} ({group_count})", l.t("按软件聚合", "By App")),
            format!("{} ({port_count})", l.t("监听端口", "Ports")),
        ];
        let sw_sel = usize::from(view_mode == MonitorViewMode::Ports);
        let sw_w = switcher_host.bounds().size.width;
        let seg = make_apple_segmented_tabs(
            &[&sw_labels[0], &sw_labels[1]],
            sw_sel,
            rect(0.0, 0.0, sw_w, 26.0),
            self,
            sel!(tidoMonView:),
            m,
        );
        switcher_host.addSubview(&seg);
    }

    fn create_pooled_app_row_slot(
        &self,
        doc: &NSView,
        rw: f64,
        y: f64,
        l: Lang,
    ) -> MonitorAppRowSlot {
        let m = self.mtm();
        let row = TidoInteractiveRow::new(rect(0.0, y, rw, ROW_H), false, 8.0, false, m);
        doc.addSubview(&row);

        let divider = NSView::initWithFrame(NSView::alloc(m), rect(10.0, 0.0, rw - 20.0, 1.0));
        line(&divider, 0.0, 0.0, rw - 20.0);
        row.addSubview(&divider);

        let chev_btn = make_symbol_button_sized(
            "chevron.right",
            10.5,
            true,
            l.t("展开或收起进程详情", "Expand or collapse processes"),
            rect(4.0, 13.0, 22.0, 24.0),
            0,
            Some(&NSColor::secondaryLabelColor()),
            self,
            sel!(tidoMonExpand:),
            m,
        );
        row.addSubview(&chev_btn);

        let icon_x = 28.0;
        let icon_iv =
            NSImageView::initWithFrame(NSImageView::alloc(m), rect(icon_x, 12.0, 26.0, 26.0));
        icon_iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        row.addSubview(&icon_iv);

        let fallback_well =
            GlassModuleView::new(rect(icon_x, 12.0, 26.0, 26.0), 7.0, ModuleTone::IconWell, m);
        let fallback_iv = symbol_in(
            &fallback_well,
            "terminal",
            rect(0.0, 0.0, 26.0, 26.0),
            12.5,
            false,
            &NSColor::secondaryLabelColor(),
        );
        row.addSubview(&fallback_well);

        let tx = icon_x + COL_ICON_W + 2.0;
        let name_lbl = make_label("", 13.0, true, false, m);
        name_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        name_lbl.setFrame(rect(tx, 9.0, 120.0, 18.0));
        row.addSubview(&name_lbl);

        let badges_host = MistFlippedView::new(rect(tx, 8.0, 180.0, 20.0), m);
        row.addSubview(&badges_host);

        let sub_lbl = make_mono_digit_label("", 11.2, false, true, m);
        sub_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        sub_lbl.setFrame(rect(tx, 28.0, (rw - tx - 336.0).max(100.0), 15.0));
        row.addSubview(&sub_lbl);

        let io_lbl = make_mono_digit_label("", 11.5, false, true, m);
        io_lbl.setAlignment(NSTextAlignment::Right);
        io_lbl.setFrame(rect(rw - 324.0, 17.0, 108.0, 16.0));
        row.addSubview(&io_lbl);

        let mem_lbl = make_mono_digit_label("", 12.2, false, false, m);
        mem_lbl.setAlignment(NSTextAlignment::Right);
        mem_lbl.setFrame(rect(rw - 206.0, 16.5, 76.0, 17.0));
        row.addSubview(&mem_lbl);

        let cpu_lbl = make_mono_digit_label("", 12.5, true, false, m);
        cpu_lbl.setAlignment(NSTextAlignment::Right);
        cpu_lbl.setFrame(rect(rw - 122.0, 16.5, 72.0, 17.0));
        row.addSubview(&cpu_lbl);

        let exp_hit =
            make_transparent_hit_button(rect(26.0, 0.0, (rw - 26.0 - 48.0).max(80.0), ROW_H), 0, m);
        unsafe {
            exp_hit.setTarget(Some(self));
            exp_hit.setAction(Some(sel!(tidoMonExpand:)));
        }
        row.addSubview(&exp_hit);

        let sz = 28.0;
        let px = (rw - sz - 10.0).max(100.0);
        let py = ((ROW_H - sz) * 0.5).round();
        let stop_pill = FloatingPillView::new(rect(px, py, sz, sz), sz * 0.5, m);
        let stop_btn = make_symbol_button_sized(
            "stop.fill",
            10.0,
            false,
            l.t(
                "强制终止进程（按住 ⌥ 点击可优雅退出）",
                "Force stop process (Option-click to quit gracefully)",
            ),
            rect(0.0, 0.0, sz, sz),
            0,
            Some(&NSColor::systemRedColor()),
            self,
            sel!(tidoMonStop:),
            m,
        );
        stop_pill.surface().addSubview(&stop_btn);
        row.addSubview(&stop_pill);

        MonitorAppRowSlot {
            row,
            divider,
            chev_btn,
            icon_iv,
            fallback_well,
            fallback_iv,
            name_lbl,
            badges_host,
            sub_lbl,
            io_lbl,
            mem_lbl,
            cpu_lbl,
            stop_pill,
            stop_btn,
            exp_hit,
            populated: false,
            last_y: y,
            last_divider_hidden: false,
            last_expandable: false,
            last_tag: -1,
            last_icon_key: None,
            last_fallback_sys: false,
            last_name: String::new(),
            last_name_w: 0.0,
            last_bundle: None,
            last_badges: (Vec::new(), None),
            last_badges_x: 0.0,
            last_sub: String::new(),
            last_io: String::new(),
            last_mem: String::new(),
            last_cpu: String::new(),
            last_cpu_hot: false,
            last_locked: false,
            last_busy: false,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn sync_pooled_apps_rows(
        &self,
        st: &mut MonitorLiveState,
        shown: &[(&AppProcessGroup, GroupMatch)],
        stopping: &BTreeSet<i32>,
        has_toggle: bool,
        show_all: bool,
        total_matching: usize,
        l: Lang,
    ) {
        let m = self.mtm();
        let rw = st.scroll_w;
        let list_h = st.scroll_h;
        const DEFAULT_CAP: usize = 45;
        let toggle_footer_h = if has_toggle { 44.0 } else { 0.0 };
        let doc_h = (shown.len() as f64 * ROW_H + toggle_footer_h + 16.0).max(list_h);

        let doc = if let Some(existing) = st.pooled_doc.as_ref() {
            if (st.pooled_doc_h - doc_h).abs() > 0.5 {
                existing.setFrameSize(CGSize::new(rw, doc_h));
                st.pooled_doc_h = doc_h;
            }
            existing.clone()
        } else {
            let fresh = MistFlippedView::new(rect(0.0, 0.0, rw, doc_h), m);
            fresh.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
            st.scroll.setDocumentView(Some(&fresh));
            st.pooled_doc = Some(fresh.clone());
            st.pooled_doc_h = doc_h;
            fresh
        };

        let mut targets = self.ivars().monitor_action_targets.borrow_mut();
        targets.clear();
        targets.reserve(shown.len());
        for (g, _) in shown {
            targets.push(MonitorRowTarget::Group {
                key: g.key.clone(),
                name: g.name.clone(),
                primary_pid: g.primary_pid,
                primary_start_us: g.primary_start_us,
                single: g.children.len() == 1 && g.lock_reason.is_none(),
                expanded: false,
            });
        }
        drop(targets);

        while st.pooled_slots.len() < shown.len() {
            let idx = st.pooled_slots.len();
            let slot = self.create_pooled_app_row_slot(&doc, rw, 2.0 + idx as f64 * ROW_H, l);
            st.pooled_slots.push(slot);
        }

        let tx = 28.0 + COL_ICON_W + 2.0;
        let max_name_w = (rw - tx - 336.0).max(110.0);
        let amber = NSColor::systemOrangeColor();
        let lbl_col = NSColor::labelColor();
        let red_col = NSColor::systemRedColor();
        let tert_col = NSColor::tertiaryLabelColor();

        for (gi, (g, gm)) in shown.iter().enumerate() {
            let slot = &mut st.pooled_slots[gi];
            if slot.row.isHidden() {
                slot.row.setHidden(false);
            }
            let y = 2.0 + gi as f64 * ROW_H;
            if !slot.populated || (slot.last_y - y).abs() > 0.5 {
                slot.row.setFrameOrigin(CGPoint::new(0.0, y));
                slot.last_y = y;
            }
            let div_hidden = gi == 0;
            if !slot.populated || slot.last_divider_hidden != div_hidden {
                slot.divider.setHidden(div_hidden);
                slot.last_divider_hidden = div_hidden;
            }
            let tag = gi as isize;
            if !slot.populated || slot.last_tag != tag {
                slot.chev_btn.setTag(tag);
                slot.stop_btn.setTag(tag);
                slot.exp_hit.setTag(tag);
                slot.last_tag = tag;
            }
            let expandable = !g.children.is_empty();
            if !slot.populated || slot.last_expandable != expandable {
                slot.chev_btn.setHidden(!expandable);
                slot.exp_hit.setHidden(!expandable);
                slot.last_expandable = expandable;
            }

            let bp_opt = g.bundle_path.as_deref();
            let fallback_sys = g.lock_reason == Some(ProcessLockReason::SystemProcess);
            if !slot.populated || slot.last_icon_key.as_deref() != bp_opt {
                if let Some(path) = bp_opt {
                    let accepted = self.load_app_icon(&slot.icon_iv, path);
                    slot.icon_iv.setHidden(false);
                    slot.fallback_well.setHidden(true);
                    slot.last_icon_key = accepted.then(|| path.to_owned());
                } else {
                    slot.icon_iv.setTag(0);
                    slot.icon_iv.setImage(None);
                    slot.icon_iv.setHidden(true);
                    slot.fallback_well.setHidden(false);
                    slot.last_icon_key = None;
                    let sym_name = if fallback_sys {
                        "gearshape.2"
                    } else {
                        "terminal"
                    };
                    if let Some(sym) = sf_symbol(sym_name, 12.5, false) {
                        slot.fallback_iv.setImage(Some(&sym));
                    }
                    slot.last_fallback_sys = fallback_sys;
                }
            } else if bp_opt.is_none() && slot.last_fallback_sys != fallback_sys {
                let sym_name = if fallback_sys {
                    "gearshape.2"
                } else {
                    "terminal"
                };
                if let Some(sym) = sf_symbol(sym_name, 12.5, false) {
                    slot.fallback_iv.setImage(Some(&sym));
                }
                slot.last_fallback_sys = fallback_sys;
            }

            let display_name = g.localized_name.as_deref().unwrap_or(&g.name);
            if !slot.populated || slot.last_name != display_name {
                slot.name_lbl.setStringValue(&ns(display_name));
                slot.name_lbl.sizeToFit();
                let nw = slot.name_lbl.frame().size.width.ceil().min(max_name_w);
                slot.name_lbl.setFrame(rect(tx, 9.0, nw + 4.0, 18.0));
                slot.last_name.clear();
                slot.last_name.push_str(display_name);
                slot.last_name_w = nw;
            }
            if !slot.populated || slot.last_bundle.as_deref() != bp_opt {
                let tip = bp_opt.map(ns);
                slot.name_lbl.setToolTip(tip.as_deref());
                slot.exp_hit.setToolTip(tip.as_deref());
                slot.last_bundle = bp_opt.map(ToOwned::to_owned);
            }

            let mut ordered_ports: Vec<u16> = gm.matched_ports.clone();
            for &p in &g.listening_ports {
                if !ordered_ports.contains(&p) {
                    ordered_ports.push(p);
                }
            }
            ordered_ports.truncate(3);
            let badges_key = (ordered_ports, g.lock_reason);
            let badges_x = tx + slot.last_name_w + 8.0;
            if !slot.populated
                || slot.last_badges != badges_key
                || (slot.last_badges_x - badges_x).abs() > 1.0
            {
                let badges_w = (rw - 320.0 - badges_x).max(0.0);
                slot.badges_host
                    .setFrame(rect(badges_x, 8.0, badges_w, 20.0));
                clear_subviews(&slot.badges_host);
                let mut bx = 0.0;
                for &port in &badges_key.0 {
                    if badges_x + bx + 54.0 < rw - 328.0 {
                        bx += add_port_badge(&slot.badges_host, bx, 0.0, port, None);
                    }
                }
                if let Some(reason) = badges_key.1
                    && badges_x + bx + 62.0 < rw - 320.0
                {
                    let _ = add_lock_badge(&slot.badges_host, bx, 0.0, reason, l);
                }
                slot.last_badges = badges_key;
                slot.last_badges_x = badges_x;
            }

            let sub_meta = app_sub_meta(g, l);
            if !slot.populated || slot.last_sub != sub_meta {
                slot.sub_lbl.setStringValue(&ns(&sub_meta));
                slot.last_sub = sub_meta;
            }

            let io_str = app_io_str(g);
            if !slot.populated || slot.last_io != io_str {
                slot.io_lbl.setStringValue(&ns(&io_str));
                slot.last_io = io_str;
            }

            let mem_str = size(g.resident_bytes);
            if !slot.populated || slot.last_mem != mem_str {
                slot.mem_lbl.setStringValue(&ns(&mem_str));
                slot.last_mem = mem_str;
            }

            let cpu_str = format!("{:.1}%", g.cpu_percent);
            if !slot.populated || slot.last_cpu != cpu_str {
                slot.cpu_lbl.setStringValue(&ns(&cpu_str));
                slot.last_cpu = cpu_str;
            }
            let cpu_hot = g.cpu_percent >= 80.0;
            if !slot.populated || slot.last_cpu_hot != cpu_hot {
                slot.cpu_lbl
                    .setTextColor(Some(if cpu_hot { &amber } else { &lbl_col }));
                slot.last_cpu_hot = cpu_hot;
            }

            let locked =
                g.lock_reason.is_some() || g.children.len() != 1 || g.primary_start_us == 0;
            if !slot.populated || slot.last_locked != locked {
                if locked {
                    slot.row.clear_hover_accessory();
                    slot.stop_pill.setHidden(true);
                } else {
                    slot.row.set_hover_accessory(&slot.stop_pill);
                }
                slot.last_locked = locked;
            }
            let busy = stopping.contains(&g.primary_pid);
            if !slot.populated || slot.last_busy != busy {
                slot.stop_btn.setEnabled(!busy);
                slot.stop_btn
                    .setContentTintColor(Some(if busy { &tert_col } else { &red_col }));
                slot.last_busy = busy;
            }
            slot.populated = true;
        }

        for slot in &mut st.pooled_slots[shown.len()..] {
            if !slot.row.isHidden() {
                slot.row.setHidden(true);
            }
        }

        let toggle_y = 2.0 + shown.len() as f64 * ROW_H;
        let toggle_sig = (
            has_toggle,
            show_all,
            total_matching,
            toggle_y.round() as i32,
        );
        if st.pooled_toggle_sig != Some(toggle_sig) {
            if let Some(old) = st.pooled_toggle.take() {
                old.removeFromSuperview();
            }
            if has_toggle {
                let label = if show_all {
                    if l == Lang::Zh {
                        format!("收起至前 {DEFAULT_CAP} 项")
                    } else {
                        format!("Show top {DEFAULT_CAP}")
                    }
                } else if l == Lang::Zh {
                    format!("显示全部 {total_matching} 项")
                } else {
                    format!("Show all {total_matching} apps")
                };
                let btn_w = 176.0;
                let btn = MistCapsuleButton::new(
                    &label,
                    rect(((rw - btn_w) * 0.5).round(), toggle_y + 10.0, btn_w, 28.0),
                    CapsuleTone::SoftNeutral,
                    12.0,
                    0,
                    self,
                    sel!(tidoMonShowAll:),
                    m,
                );
                doc.addSubview(&btn);
                st.pooled_toggle = Some(btn);
            }
            st.pooled_toggle_sig = Some(toggle_sig);
        }
    }

    fn sort_app_matches(
        matched: &mut [(&AppProcessGroup, GroupMatch)],
        sort: MonitorSort,
        sort_desc: bool,
    ) {
        matched.sort_by(|(a, _), (b, _)| {
            let ord = match sort {
                MonitorSort::Memory => a.resident_bytes.cmp(&b.resident_bytes),
                MonitorSort::DiskIo => a
                    .disk_read_bps
                    .saturating_add(a.disk_write_bps)
                    .cmp(&b.disk_read_bps.saturating_add(b.disk_write_bps)),
                MonitorSort::Name => a
                    .localized_name
                    .as_deref()
                    .unwrap_or(&a.name)
                    .to_lowercase()
                    .cmp(
                        &b.localized_name
                            .as_deref()
                            .unwrap_or(&b.name)
                            .to_lowercase(),
                    ),
                MonitorSort::Cpu | MonitorSort::Port => a.cpu_percent.total_cmp(&b.cpu_percent),
            };
            let ord = if sort_desc { ord.reverse() } else { ord };
            ord.then_with(|| b.resident_bytes.cmp(&a.resident_bytes))
        });
    }

    fn sort_port_matches(ports: &mut [&PortEntry], sort: MonitorSort, sort_desc: bool) {
        ports.sort_by(|a, b| {
            let ord = match sort {
                MonitorSort::Name => a
                    .localized_name
                    .as_deref()
                    .unwrap_or(&a.group_name)
                    .to_lowercase()
                    .cmp(
                        &b.localized_name
                            .as_deref()
                            .unwrap_or(&b.group_name)
                            .to_lowercase(),
                    )
                    .then_with(|| a.port.cmp(&b.port)),
                _ => a
                    .port
                    .cmp(&b.port)
                    .then_with(|| a.proto.cmp(&b.proto))
                    .then_with(|| a.pid.cmp(&b.pid)),
            };
            if sort_desc { ord.reverse() } else { ord }
        });
    }

    pub(in crate::ui::app) fn visible_child_indices(
        g: &AppProcessGroup,
        gm: &GroupMatch,
        expanded: &BTreeSet<String>,
        collapsed: &BTreeSet<String>,
        query: &str,
    ) -> Vec<usize> {
        if g.children.is_empty() || collapsed.contains(&g.key) {
            return Vec::new();
        }
        if expanded.contains(&g.key) {
            return (0..g.children.len()).collect();
        }
        let auto_exp = !query.is_empty() && gm.matched_child;
        if auto_exp {
            let hits: Vec<usize> = g
                .children
                .iter()
                .enumerate()
                .filter_map(|(i, c)| gm.matched_child_pids.contains(&c.pid).then_some(i))
                .collect();
            if hits.is_empty() {
                (0..g.children.len()).collect()
            } else {
                hits
            }
        } else {
            Vec::new()
        }
    }

    fn populate_timeline_card(
        &self,
        card: &NSView,
        tab: MonitorTab,
        snap: Option<&MonitorSnapshot>,
        l: Lang,
    ) -> TimelineLiveRefs {
        let m = self.mtm();
        let cw = card.bounds().size.width;
        let ch = card.bounds().size.height;
        let legend_y = 8.0;
        let chart = TimelineChartView::new(rect(14.0, 24.0, (cw - 24.0).max(120.0), ch - 28.0), m);
        card.addSubview(&chart);

        let Some(ms) = snap else {
            let lbl = make_colored_label(
                l.t("正在收集时间轴数据…", "Collecting timeline data…"),
                11.0,
                false,
                &NSColor::tertiaryLabelColor(),
                m,
            );
            lbl.setFrame(rect(14.0, legend_y, cw - 28.0, 15.0));
            card.addSubview(&lbl);
            return TimelineLiveRefs {
                chart,
                legend_prim: None,
                legend_sec_dot: None,
                legend_sec: None,
                legend_right: None,
                card_w: cw,
            };
        };
        let s = &ms.system;
        let now_lbl = l.t("现在", "Now");

        let mut lx = 14.0;
        let add_legend = |x: f64,
                          rgba: (f64, f64, f64, f64),
                          text_s: &str|
         -> (f64, Retained<NSView>, Retained<NSTextField>) {
            let dot = make_mon_dot(
                card,
                rect(x, legend_y + 4.0, 7.0, 7.0),
                3.5,
                &NSColor::colorWithSRGBRed_green_blue_alpha(rgba.0, rgba.1, rgba.2, rgba.3),
                m,
            );
            let lbl = make_mono_digit_label(text_s, 11.0, false, true, m);
            lbl.sizeToFit();
            let lw = lbl.frame().size.width.ceil();
            lbl.setFrame(rect(x + 11.0, legend_y, lw + 4.0, 15.0));
            card.addSubview(&lbl);
            (lw + 26.0, dot, lbl)
        };

        let legend_prim;
        let mut legend_sec_dot = None;
        let mut legend_sec = None;
        let mut legend_right = None;

        match tab {
            MonitorTab::Cpu => {
                let c_prim = (0.18, 0.52, 0.96, 1.0);
                let c_sec = (0.46, 0.44, 0.94, 0.92);
                let (cur, peak, avg) = series_stats(&s.cpu_history);
                let (step, _, p_lbl) = add_legend(
                    lx,
                    c_prim,
                    &format!(
                        "CPU {cur:.0}%  ({} {peak:.0}% · {} {avg:.0}%)",
                        l.t("峰值", "Peak"),
                        l.t("均值", "Avg")
                    ),
                );
                lx += step;
                legend_prim = Some(p_lbl);
                let gpu_sec = if s.gpu.is_some() && s.gpu_history.len() >= 2 {
                    let (gc, gp, _) = series_stats(&s.gpu_history);
                    let (_, s_dot, s_lbl) = add_legend(
                        lx,
                        c_sec,
                        &format!("GPU {gc:.0}%  ({} {gp:.0}%)", l.t("峰值", "Peak")),
                    );
                    legend_sec_dot = Some(s_dot);
                    legend_sec = Some(s_lbl);
                    Some(s.gpu_history.as_slice())
                } else {
                    None
                };
                chart.configure(
                    &s.cpu_history,
                    gpu_sec,
                    c_prim,
                    gpu_sec.map(|_| c_sec),
                    0.0,
                    100.0,
                    ("100%", "50%", "0%"),
                    now_lbl,
                );
            }
            MonitorTab::Memory => {
                let c_prim = (0.46, 0.44, 0.94, 1.0);
                let (_, peak, avg) = series_stats(&s.mem_history);
                let (_, _, p_lbl) = add_legend(
                    lx,
                    c_prim,
                    &format!(
                        "{} {:.0}%  ({} {peak:.0}% · {} {avg:.0}%)",
                        l.t("已用比例", "Used"),
                        s.mem_percent(),
                        l.t("峰值", "Peak"),
                        l.t("均值", "Avg")
                    ),
                );
                legend_prim = Some(p_lbl);
                let breakdown = format!(
                    "{} {} · {} {} · {} {}",
                    l.t("联动", "Wired"),
                    format_gib_one_decimal(s.memory.wired_bytes),
                    l.t("活跃", "Active"),
                    format_gib_one_decimal(s.memory.active_bytes),
                    l.t("压缩", "Comp"),
                    format_gib_one_decimal(s.memory.compressed_bytes),
                );
                let b_lbl = make_mono_digit_label(&breakdown, 10.6, false, true, m);
                b_lbl.sizeToFit();
                let bw = b_lbl.frame().size.width.ceil();
                b_lbl.setFrame(rect(cw - 14.0 - bw, legend_y + 0.5, bw + 2.0, 14.0));
                card.addSubview(&b_lbl);
                legend_right = Some(b_lbl);

                chart.configure(
                    &s.mem_history,
                    None,
                    c_prim,
                    None,
                    0.0,
                    100.0,
                    ("100%", "50%", "0%"),
                    now_lbl,
                );
            }
            MonitorTab::Network => {
                let c_rx = (0.16, 0.72, 0.56, 1.0);
                let c_tx = (0.18, 0.52, 0.96, 0.92);
                let (rc, rp, _) = series_stats(&s.net_rx_history);
                let (tc, tp, _) = series_stats(&s.net_tx_history);
                let (step, _, p_lbl) = add_legend(
                    lx,
                    c_rx,
                    &format!(
                        "{} {} ({} {})",
                        l.t("下行", "Down"),
                        format_rate(rc as u64),
                        l.t("峰值", "Peak"),
                        format_rate(rp as u64)
                    ),
                );
                lx += step;
                legend_prim = Some(p_lbl);
                let (_, s_dot, s_lbl) = add_legend(
                    lx,
                    c_tx,
                    &format!(
                        "{} {} ({} {})",
                        l.t("上行", "Up"),
                        format_rate(tc as u64),
                        l.t("峰值", "Peak"),
                        format_rate(tp as u64)
                    ),
                );
                legend_sec_dot = Some(s_dot);
                legend_sec = Some(s_lbl);
                let ceil = nice_rate_ceiling(rp.max(tp));
                let top_s = format_rate_short(ceil as u64);
                let mid_s = format_rate_short((ceil * 0.5) as u64);
                chart.configure(
                    &s.net_rx_history,
                    Some(&s.net_tx_history),
                    c_rx,
                    Some(c_tx),
                    0.0,
                    ceil,
                    (&top_s, &mid_s, "0"),
                    now_lbl,
                );
            }
            MonitorTab::PowerDisk => {
                let c_read = (0.16, 0.72, 0.56, 1.0);
                let c_write = (0.94, 0.58, 0.16, 0.92);
                if s.battery.is_some() && s.power_history.iter().any(|&v| v > 0.1) {
                    let (pc, pp, pa) = series_stats(&s.power_history);
                    let (_, _, p_lbl) = add_legend(
                        lx,
                        c_write,
                        &format!(
                            "{} {pc:.1}W  ({} {pp:.1}W · {} {pa:.1}W)",
                            l.t("系统功耗", "Power"),
                            l.t("峰值", "Peak"),
                            l.t("均值", "Avg")
                        ),
                    );
                    legend_prim = Some(p_lbl);
                    let io_txt = format!(
                        "{} {} / {} {}",
                        l.t("磁盘读", "Read"),
                        format_rate_short(s.disk_io.read_bytes_per_sec),
                        l.t("写", "Write"),
                        format_rate_short(s.disk_io.write_bytes_per_sec),
                    );
                    let io_lbl = make_mono_digit_label(&io_txt, 10.6, false, true, m);
                    io_lbl.sizeToFit();
                    let iw = io_lbl.frame().size.width.ceil();
                    io_lbl.setFrame(rect(cw - 14.0 - iw, legend_y + 0.5, iw + 2.0, 14.0));
                    card.addSubview(&io_lbl);
                    legend_right = Some(io_lbl);

                    let ceil = nice_watt_ceiling(pp);
                    let top_s = format!("{ceil:.0}W");
                    let mid_s = format!("{:.0}W", ceil * 0.5);
                    chart.configure(
                        &s.power_history,
                        None,
                        c_write,
                        None,
                        0.0,
                        ceil,
                        (&top_s, &mid_s, "0W"),
                        now_lbl,
                    );
                } else {
                    let (rc, rp, _) = series_stats(&s.disk_read_history);
                    let (wc, wp, _) = series_stats(&s.disk_write_history);
                    let (step, _, p_lbl) = add_legend(
                        lx,
                        c_read,
                        &format!(
                            "{} {} ({} {})",
                            l.t("读", "Read"),
                            format_rate(rc as u64),
                            l.t("峰值", "Peak"),
                            format_rate(rp as u64)
                        ),
                    );
                    lx += step;
                    legend_prim = Some(p_lbl);
                    let (_, s_dot, s_lbl) = add_legend(
                        lx,
                        c_write,
                        &format!(
                            "{} {} ({} {})",
                            l.t("写", "Write"),
                            format_rate(wc as u64),
                            l.t("峰值", "Peak"),
                            format_rate(wp as u64)
                        ),
                    );
                    legend_sec_dot = Some(s_dot);
                    legend_sec = Some(s_lbl);
                    let ceil = nice_rate_ceiling(rp.max(wp));
                    let top_s = format_rate_short(ceil as u64);
                    let mid_s = format_rate_short((ceil * 0.5) as u64);
                    chart.configure(
                        &s.disk_read_history,
                        Some(&s.disk_write_history),
                        c_read,
                        Some(c_write),
                        0.0,
                        ceil,
                        (&top_s, &mid_s, "0"),
                        now_lbl,
                    );
                }
            }
        }
        TimelineLiveRefs {
            chart,
            legend_prim,
            legend_sec_dot,
            legend_sec,
            legend_right,
            card_w: cw,
        }
    }

    fn update_timeline_in_place(
        &self,
        tl: &TimelineLiveRefs,
        tab: MonitorTab,
        snap: Option<&MonitorSnapshot>,
        l: Lang,
    ) {
        let Some(ms) = snap else { return };
        let s = &ms.system;
        let now_lbl = l.t("现在", "Now");
        let legend_y = 8.0;

        let update_prim = |text_s: &str| -> f64 {
            if let Some(p_lbl) = tl.legend_prim.as_ref() {
                p_lbl.setStringValue(&ns(text_s));
                p_lbl.sizeToFit();
                let lw = p_lbl.frame().size.width.ceil();
                p_lbl.setFrame(rect(25.0, legend_y, lw + 4.0, 15.0));
                14.0 + lw + 26.0
            } else {
                14.0
            }
        };
        let update_sec = |x: f64, text_s: &str| {
            if let (Some(dot), Some(s_lbl)) = (tl.legend_sec_dot.as_ref(), tl.legend_sec.as_ref()) {
                dot.setFrame(rect(x, legend_y + 4.0, 7.0, 7.0));
                s_lbl.setStringValue(&ns(text_s));
                s_lbl.sizeToFit();
                let lw = s_lbl.frame().size.width.ceil();
                s_lbl.setFrame(rect(x + 11.0, legend_y, lw + 4.0, 15.0));
            }
        };
        let update_right = |text_s: &str| {
            if let Some(r_lbl) = tl.legend_right.as_ref() {
                r_lbl.setStringValue(&ns(text_s));
                r_lbl.sizeToFit();
                let rw = r_lbl.frame().size.width.ceil();
                r_lbl.setFrame(rect(tl.card_w - 14.0 - rw, legend_y + 0.5, rw + 2.0, 14.0));
            }
        };

        match tab {
            MonitorTab::Cpu => {
                let c_prim = (0.18, 0.52, 0.96, 1.0);
                let c_sec = (0.46, 0.44, 0.94, 0.92);
                let (cur, peak, avg) = series_stats(&s.cpu_history);
                let lx = update_prim(&format!(
                    "CPU {cur:.0}%  ({} {peak:.0}% · {} {avg:.0}%)",
                    l.t("峰值", "Peak"),
                    l.t("均值", "Avg")
                ));
                let gpu_sec = if s.gpu.is_some() && s.gpu_history.len() >= 2 {
                    let (gc, gp, _) = series_stats(&s.gpu_history);
                    update_sec(
                        lx,
                        &format!("GPU {gc:.0}%  ({} {gp:.0}%)", l.t("峰值", "Peak")),
                    );
                    Some(s.gpu_history.as_slice())
                } else {
                    None
                };
                tl.chart.configure(
                    &s.cpu_history,
                    gpu_sec,
                    c_prim,
                    gpu_sec.map(|_| c_sec),
                    0.0,
                    100.0,
                    ("100%", "50%", "0%"),
                    now_lbl,
                );
            }
            MonitorTab::Memory => {
                let c_prim = (0.46, 0.44, 0.94, 1.0);
                let (_, peak, avg) = series_stats(&s.mem_history);
                let _ = update_prim(&format!(
                    "{} {:.0}%  ({} {peak:.0}% · {} {avg:.0}%)",
                    l.t("已用比例", "Used"),
                    s.mem_percent(),
                    l.t("峰值", "Peak"),
                    l.t("均值", "Avg")
                ));
                update_right(&format!(
                    "{} {} · {} {} · {} {}",
                    l.t("联动", "Wired"),
                    format_gib_one_decimal(s.memory.wired_bytes),
                    l.t("活跃", "Active"),
                    format_gib_one_decimal(s.memory.active_bytes),
                    l.t("压缩", "Comp"),
                    format_gib_one_decimal(s.memory.compressed_bytes),
                ));
                tl.chart.configure(
                    &s.mem_history,
                    None,
                    c_prim,
                    None,
                    0.0,
                    100.0,
                    ("100%", "50%", "0%"),
                    now_lbl,
                );
            }
            MonitorTab::Network => {
                let c_rx = (0.16, 0.72, 0.56, 1.0);
                let c_tx = (0.18, 0.52, 0.96, 0.92);
                let (rc, rp, _) = series_stats(&s.net_rx_history);
                let (tc, tp, _) = series_stats(&s.net_tx_history);
                let lx = update_prim(&format!(
                    "{} {} ({} {})",
                    l.t("下行", "Down"),
                    format_rate(rc as u64),
                    l.t("峰值", "Peak"),
                    format_rate(rp as u64)
                ));
                update_sec(
                    lx,
                    &format!(
                        "{} {} ({} {})",
                        l.t("上行", "Up"),
                        format_rate(tc as u64),
                        l.t("峰值", "Peak"),
                        format_rate(tp as u64)
                    ),
                );
                let ceil = nice_rate_ceiling(rp.max(tp));
                let top_s = format_rate_short(ceil as u64);
                let mid_s = format_rate_short((ceil * 0.5) as u64);
                tl.chart.configure(
                    &s.net_rx_history,
                    Some(&s.net_tx_history),
                    c_rx,
                    Some(c_tx),
                    0.0,
                    ceil,
                    (&top_s, &mid_s, "0"),
                    now_lbl,
                );
            }
            MonitorTab::PowerDisk => {
                let c_read = (0.16, 0.72, 0.56, 1.0);
                let c_write = (0.94, 0.58, 0.16, 0.92);
                if s.battery.is_some() && s.power_history.iter().any(|&v| v > 0.1) {
                    let (pc, pp, pa) = series_stats(&s.power_history);
                    let _ = update_prim(&format!(
                        "{} {pc:.1}W  ({} {pp:.1}W · {} {pa:.1}W)",
                        l.t("系统功耗", "Power"),
                        l.t("峰值", "Peak"),
                        l.t("均值", "Avg")
                    ));
                    update_right(&format!(
                        "{} {} / {} {}",
                        l.t("磁盘读", "Read"),
                        format_rate_short(s.disk_io.read_bytes_per_sec),
                        l.t("写", "Write"),
                        format_rate_short(s.disk_io.write_bytes_per_sec),
                    ));
                    let ceil = nice_watt_ceiling(pp);
                    let top_s = format!("{ceil:.0}W");
                    let mid_s = format!("{:.0}W", ceil * 0.5);
                    tl.chart.configure(
                        &s.power_history,
                        None,
                        c_write,
                        None,
                        0.0,
                        ceil,
                        (&top_s, &mid_s, "0W"),
                        now_lbl,
                    );
                } else {
                    let (rc, rp, _) = series_stats(&s.disk_read_history);
                    let (wc, wp, _) = series_stats(&s.disk_write_history);
                    let lx = update_prim(&format!(
                        "{} {} ({} {})",
                        l.t("读", "Read"),
                        format_rate(rc as u64),
                        l.t("峰值", "Peak"),
                        format_rate(rp as u64)
                    ));
                    update_sec(
                        lx,
                        &format!(
                            "{} {} ({} {})",
                            l.t("写", "Write"),
                            format_rate(wc as u64),
                            l.t("峰值", "Peak"),
                            format_rate(wp as u64)
                        ),
                    );
                    let ceil = nice_rate_ceiling(rp.max(wp));
                    let top_s = format_rate_short(ceil as u64);
                    let mid_s = format_rate_short((ceil * 0.5) as u64);
                    tl.chart.configure(
                        &s.disk_read_history,
                        Some(&s.disk_write_history),
                        c_read,
                        Some(c_write),
                        0.0,
                        ceil,
                        (&top_s, &mid_s, "0"),
                        now_lbl,
                    );
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn build_apps_rows(
        &self,
        scroll: &NSScrollView,
        rw: f64,
        list_h: f64,
        snap: Option<&MonitorSnapshot>,
        matched: Vec<(&AppProcessGroup, GroupMatch)>,
        other_ports_count: usize,
        query: &str,
        _sort: MonitorSort,
        _sort_desc: bool,
        l: Lang,
    ) -> (f64, Vec<MonitorAppRowLive>) {
        let m = self.mtm();
        if snap.is_none() {
            let doc = MistFlippedView::new(rect(0.0, 0.0, rw, list_h), m);
            let lbl = make_colored_label(
                l.t(
                    "正在收集运行中的应用与进程…",
                    "Collecting running apps and processes…",
                ),
                13.0,
                false,
                &NSColor::secondaryLabelColor(),
                m,
            );
            lbl.setAlignment(NSTextAlignment::Center);
            lbl.setFrame(rect(20.0, list_h * 0.42, rw - 40.0, 22.0));
            doc.addSubview(&lbl);
            scroll.setDocumentView(Some(&doc));
            return (list_h, Vec::new());
        }

        let expanded = self.ivars().monitor_expanded.borrow().clone();
        let collapsed = self.ivars().monitor_collapsed.borrow().clone();
        let stopping = self.ivars().monitor_stopping.borrow().clone();
        let show_all = self.ivars().monitor_show_all.get();
        let total_matching = matched.len();
        const DEFAULT_CAP: usize = 45;
        const SEARCH_CAP: usize = 80;
        let has_toggle = query.is_empty() && total_matching > DEFAULT_CAP;
        let render_cap = if !query.is_empty() {
            SEARCH_CAP
        } else if show_all {
            total_matching
        } else {
            DEFAULT_CAP
        };
        let shown_groups = &matched[..total_matching.min(render_cap)];
        let toggle_footer_h = if has_toggle { 44.0 } else { 0.0 };

        let total_h: f64 = shown_groups
            .iter()
            .map(|(g, gm)| {
                ROW_H
                    + Self::visible_child_indices(g, gm, &expanded, &collapsed, query).len() as f64
                        * CHILD_H
            })
            .sum::<f64>()
            + toggle_footer_h
            + 16.0;
        let doc_h = total_h.max(list_h);
        let doc = MistFlippedView::new(rect(0.0, 0.0, rw, doc_h), m);
        doc.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        scroll.setDocumentView(Some(&doc));

        if shown_groups.is_empty() {
            let lbl = make_colored_label(
                l.t("没有匹配的应用或进程", "No matching apps or processes"),
                13.0,
                false,
                &NSColor::secondaryLabelColor(),
                m,
            );
            lbl.setAlignment(NSTextAlignment::Center);
            lbl.setFrame(rect(20.0, list_h * 0.36, rw - 40.0, 22.0));
            doc.addSubview(&lbl);
            if other_ports_count > 0 {
                let title = if l == Lang::Zh {
                    format!("在「监听端口」中查看 {other_ports_count} 条匹配 →")
                } else {
                    format!("View {other_ports_count} match(es) in Ports →")
                };
                let bw = 240.0;
                let btn = MistCapsuleButton::new(
                    &title,
                    rect(((rw - bw) * 0.5).round(), list_h * 0.36 + 30.0, bw, 28.0),
                    CapsuleTone::SoftAccent,
                    12.0,
                    1,
                    self,
                    sel!(tidoMonView:),
                    m,
                );
                doc.addSubview(&btn);
            }
            return (doc_h, Vec::new());
        }

        let mut live_rows = Vec::with_capacity(shown_groups.len());
        let mut y = 2.0;
        for (gi, (g, gm)) in shown_groups.iter().enumerate() {
            let visible_children = Self::visible_child_indices(g, gm, &expanded, &collapsed, query);
            let is_exp = !visible_children.is_empty();
            let target_idx = {
                let mut targets = self.ivars().monitor_action_targets.borrow_mut();
                let idx = targets.len();
                targets.push(MonitorRowTarget::Group {
                    key: g.key.clone(),
                    name: g.name.clone(),
                    primary_pid: g.primary_pid,
                    primary_start_us: g.primary_start_us,
                    single: g.children.len() == 1 && g.lock_reason.is_none(),
                    expanded: is_exp,
                });
                idx
            };

            let row = TidoInteractiveRow::new(rect(0.0, y, rw, ROW_H), false, 8.0, false, m);
            doc.addSubview(&row);
            if gi > 0 {
                line(&row, 10.0, 0.0, rw - 20.0);
            }

            // Expand chevron
            if !g.children.is_empty() {
                let chev = make_symbol_button_sized(
                    if is_exp {
                        "chevron.down"
                    } else {
                        "chevron.right"
                    },
                    10.5,
                    true,
                    l.t("展开或收起进程详情", "Expand or collapse processes"),
                    rect(4.0, 13.0, 22.0, 24.0),
                    target_idx as isize,
                    Some(&NSColor::secondaryLabelColor()),
                    self,
                    sel!(tidoMonExpand:),
                    m,
                );
                row.addSubview(&chev);
            }

            // Native app icon or subtle SF Symbol fallback
            let icon_x = 28.0;
            if let Some(path) = g.bundle_path.as_deref() {
                let iv = NSImageView::initWithFrame(
                    NSImageView::alloc(m),
                    rect(icon_x, 12.0, 26.0, 26.0),
                );
                self.load_app_icon(&iv, path);
                iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
                row.addSubview(&iv);
            } else {
                let sym_name = if g.lock_reason == Some(ProcessLockReason::SystemProcess) {
                    "gearshape.2"
                } else {
                    "terminal"
                };
                let well = GlassModuleView::new(
                    rect(icon_x, 12.0, 26.0, 26.0),
                    7.0,
                    ModuleTone::IconWell,
                    m,
                );
                symbol_in(
                    &well,
                    sym_name,
                    rect(0.0, 0.0, 26.0, 26.0),
                    12.5,
                    false,
                    &NSColor::secondaryLabelColor(),
                );
                row.addSubview(&well);
            }

            let tx = icon_x + COL_ICON_W + 2.0;
            let display_name = g.localized_name.as_deref().unwrap_or(&g.name);
            let name_lbl = make_label(display_name, 13.0, true, false, m);
            name_lbl.sizeToFit();
            let nw = name_lbl
                .frame()
                .size
                .width
                .ceil()
                .min((rw - tx - 336.0).max(110.0));
            name_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            name_lbl.setFrame(rect(tx, 9.0, nw + 4.0, 18.0));
            if let Some(bp) = g.bundle_path.as_deref() {
                name_lbl.setToolTip(Some(&ns(bp)));
            }
            row.addSubview(&name_lbl);

            // Prioritize ports matching the active search query so searched ports are always visible.
            let mut ordered_ports: Vec<u16> = gm.matched_ports.clone();
            for &p in &g.listening_ports {
                if !ordered_ports.contains(&p) {
                    ordered_ports.push(p);
                }
            }
            let mut bx = tx + nw + 8.0;
            for &port in ordered_ports.iter().take(3) {
                if bx + 54.0 < rw - 328.0 {
                    bx += add_port_badge(&row, bx, 8.0, port, None);
                }
            }
            if let Some(reason) = g.lock_reason
                && bx + 62.0 < rw - 320.0
            {
                let _ = add_lock_badge(&row, bx, 8.0, reason, l);
            }

            let sub_meta = app_sub_meta(g, l);
            let sub_lbl = make_mono_digit_label(&sub_meta, 11.2, false, true, m);
            sub_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            sub_lbl.setFrame(rect(tx, 28.0, (rw - tx - 336.0).max(100.0), 15.0));
            row.addSubview(&sub_lbl);

            // Right numeric columns (leaves a dedicated right gutter for the stop icon button)
            let io_str = app_io_str(g);
            let io_lbl = make_mono_digit_label(&io_str, 11.5, false, true, m);
            io_lbl.setAlignment(NSTextAlignment::Right);
            io_lbl.setFrame(rect(rw - 324.0, 17.0, 108.0, 16.0));
            row.addSubview(&io_lbl);

            let mem_lbl = make_mono_digit_label(&size(g.resident_bytes), 12.2, false, false, m);
            mem_lbl.setAlignment(NSTextAlignment::Right);
            mem_lbl.setFrame(rect(rw - 206.0, 16.5, 76.0, 17.0));
            row.addSubview(&mem_lbl);

            let cpu_col = if g.cpu_percent >= 80.0 {
                NSColor::systemOrangeColor()
            } else {
                NSColor::labelColor()
            };
            let cpu_lbl =
                make_mono_digit_label(&format!("{:.1}%", g.cpu_percent), 12.5, true, false, m);
            cpu_lbl.setTextColor(Some(&cpu_col));
            cpu_lbl.setAlignment(NSTextAlignment::Right);
            cpu_lbl.setFrame(rect(rw - 122.0, 16.5, 72.0, 17.0));
            row.addSubview(&cpu_lbl);

            if !g.children.is_empty() {
                // Allow clicking across the row body (leaving chevron and stop button clear).
                let exp_hit = make_transparent_hit_button(
                    rect(26.0, 0.0, (rw - 26.0 - 48.0).max(80.0), ROW_H),
                    target_idx as isize,
                    m,
                );
                exp_hit.setToolTip(g.bundle_path.as_deref().map(ns).as_deref());
                unsafe {
                    exp_hit.setTarget(Some(self));
                    exp_hit.setAction(Some(sel!(tidoMonExpand:)));
                }
                row.addSubview(&exp_hit);
            }

            if g.lock_reason.is_none() && g.children.len() == 1 && g.primary_start_us != 0 {
                let busy_row = stopping.contains(&g.primary_pid);
                let btn = make_hover_stop_button(self, target_idx, rw, ROW_H, l, busy_row);
                row.addSubview(&btn);
                row.set_hover_accessory(&btn);
            }

            y += ROW_H;

            let mut child_refs = Vec::with_capacity(visible_children.len());
            if is_exp {
                for ci in visible_children {
                    let child = &g.children[ci];
                    let c_idx = {
                        let mut targets = self.ivars().monitor_action_targets.borrow_mut();
                        let idx = targets.len();
                        targets.push(MonitorRowTarget::Process {
                            pid: child.pid,
                            start_us: child.start_us,
                            port: None,
                            name: child.name.clone(),
                        });
                        idx
                    };
                    let is_child_hit =
                        !query.is_empty() && gm.matched_child_pids.contains(&child.pid);
                    let crow = TidoInteractiveRow::new(
                        rect(0.0, y, rw, CHILD_H),
                        is_child_hit,
                        6.0,
                        false,
                        m,
                    );
                    doc.addSubview(&crow);
                    let c_tx = tx + 16.0;
                    let c_title = child_title_str(child, l);
                    let c_lbl =
                        make_mono_digit_label(&c_title, 11.5, is_child_hit, !is_child_hit, m);
                    c_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
                    c_lbl.setFrame(rect(c_tx, 11.0, (rw - c_tx - 336.0).max(80.0), 16.0));
                    if !child.exe_path.is_empty() {
                        c_lbl.setToolTip(Some(&ns(&format!(
                            "{} (PPID {})",
                            child.exe_path, child.ppid
                        ))));
                    }
                    crow.addSubview(&c_lbl);

                    let c_io = make_mono_digit_label(
                        &io_rate_str(child.disk_read_bps, child.disk_write_bps),
                        11.5,
                        false,
                        true,
                        m,
                    );
                    c_io.setAlignment(NSTextAlignment::Right);
                    c_io.setFrame(rect(rw - 324.0, 11.0, 108.0, 16.0));
                    crow.addSubview(&c_io);

                    let c_mem =
                        make_mono_digit_label(&size(child.resident_bytes), 11.5, false, true, m);
                    c_mem.setAlignment(NSTextAlignment::Right);
                    c_mem.setFrame(rect(rw - 206.0, 11.0, 76.0, 16.0));
                    crow.addSubview(&c_mem);

                    let c_cpu = make_mono_digit_label(
                        &format!("{:.1}%", child.cpu_percent),
                        11.5,
                        false,
                        child.cpu_percent < 5.0,
                        m,
                    );
                    c_cpu.setAlignment(NSTextAlignment::Right);
                    c_cpu.setFrame(rect(rw - 122.0, 11.0, 72.0, 16.0));
                    crow.addSubview(&c_cpu);

                    if child.lock_reason.is_none() && child.start_us != 0 {
                        let busy_c = stopping.contains(&child.pid);
                        let btn = make_hover_stop_button(self, c_idx, rw, CHILD_H, l, busy_c);
                        crow.addSubview(&btn);
                        crow.set_hover_accessory(&btn);
                    }
                    child_refs.push(MonitorChildLive {
                        title_lbl: c_lbl,
                        io_lbl: c_io,
                        mem_lbl: c_mem,
                        cpu_lbl: c_cpu,
                    });
                    y += CHILD_H;
                }
            }
            live_rows.push(MonitorAppRowLive {
                sub_lbl,
                io_lbl,
                mem_lbl,
                cpu_lbl,
                children: child_refs,
            });
        }
        if has_toggle {
            let label = if show_all {
                if l == Lang::Zh {
                    format!("收起至前 {DEFAULT_CAP} 项")
                } else {
                    format!("Show top {DEFAULT_CAP}")
                }
            } else if l == Lang::Zh {
                format!("显示全部 {total_matching} 项")
            } else {
                format!("Show all {total_matching} apps")
            };
            let btn_w = 176.0;
            let btn = MistCapsuleButton::new(
                &label,
                rect(((rw - btn_w) * 0.5).round(), y + 10.0, btn_w, 28.0),
                CapsuleTone::SoftNeutral,
                12.0,
                0,
                self,
                sel!(tidoMonShowAll:),
                m,
            );
            doc.addSubview(&btn);
        }
        (doc_h, live_rows)
    }

    #[allow(clippy::too_many_arguments)]
    fn build_ports_rows(
        &self,
        scroll: &NSScrollView,
        rw: f64,
        list_h: f64,
        snap: Option<&MonitorSnapshot>,
        ports: Vec<&PortEntry>,
        other_groups_count: usize,
        _sort: MonitorSort,
        _sort_desc: bool,
        l: Lang,
    ) -> f64 {
        let m = self.mtm();
        let Some(ms) = snap else {
            let doc = MistFlippedView::new(rect(0.0, 0.0, rw, list_h), m);
            let lbl = make_colored_label(
                l.t("正在扫描监听端口…", "Scanning listening ports…"),
                13.0,
                false,
                &NSColor::secondaryLabelColor(),
                m,
            );
            lbl.setAlignment(NSTextAlignment::Center);
            lbl.setFrame(rect(20.0, list_h * 0.42, rw - 40.0, 22.0));
            doc.addSubview(&lbl);
            scroll.setDocumentView(Some(&doc));
            return list_h;
        };

        let doc_h = (ports.len() as f64 * ROW_H + 16.0).max(list_h);
        let doc = MistFlippedView::new(rect(0.0, 0.0, rw, doc_h), m);
        doc.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        scroll.setDocumentView(Some(&doc));

        if ports.is_empty() {
            let msg = if let Some(err) = ms.ports_error.as_deref() {
                format!(
                    "{} ({err})",
                    l.t("端口扫描暂不可用", "Port scan unavailable")
                )
            } else if !ms.ports_loaded {
                l.t("正在扫描监听端口…", "Scanning listening ports…").into()
            } else {
                l.t("没有匹配的监听端口", "No matching listening ports")
                    .into()
            };
            let lbl = make_colored_label(&msg, 13.0, false, &NSColor::secondaryLabelColor(), m);
            lbl.setAlignment(NSTextAlignment::Center);
            lbl.setFrame(rect(20.0, list_h * 0.36, rw - 40.0, 22.0));
            doc.addSubview(&lbl);
            if other_groups_count > 0 {
                let title = if l == Lang::Zh {
                    format!("在「按软件聚合」中查看 {other_groups_count} 条匹配 →")
                } else {
                    format!("View {other_groups_count} match(es) in By App →")
                };
                let bw = 240.0;
                let btn = MistCapsuleButton::new(
                    &title,
                    rect(((rw - bw) * 0.5).round(), list_h * 0.36 + 30.0, bw, 28.0),
                    CapsuleTone::SoftAccent,
                    12.0,
                    0,
                    self,
                    sel!(tidoMonView:),
                    m,
                );
                doc.addSubview(&btn);
            }
            return doc_h;
        }

        let stopping = self.ivars().monitor_stopping.borrow().clone();
        for (i, entry) in ports.iter().enumerate() {
            let y = 2.0 + i as f64 * ROW_H;
            let p_idx = {
                let mut targets = self.ivars().monitor_action_targets.borrow_mut();
                let idx = targets.len();
                targets.push(MonitorRowTarget::Process {
                    pid: entry.pid,
                    start_us: entry.start_us,
                    port: Some((entry.proto.clone(), entry.port)),
                    name: entry.group_name.clone(),
                });
                idx
            };

            let row = TidoInteractiveRow::new(rect(0.0, y, rw, ROW_H), false, 8.0, false, m);
            doc.addSubview(&row);
            if i > 0 {
                line(&row, 10.0, 0.0, rw - 20.0);
            }

            let _ = add_port_badge(&row, 12.0, 15.0, entry.port, Some(&entry.proto));
            let icon_x = 86.0;

            if let Some(path) = entry.bundle_path.as_deref() {
                let iv = NSImageView::initWithFrame(
                    NSImageView::alloc(m),
                    rect(icon_x, 14.0, 22.0, 22.0),
                );
                self.load_app_icon(&iv, path);
                iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
                row.addSubview(&iv);
            } else {
                let sym_name = if entry.lock_reason == Some(ProcessLockReason::SystemProcess) {
                    "gearshape.2"
                } else {
                    "terminal"
                };
                let well = GlassModuleView::new(
                    rect(icon_x, 14.0, 22.0, 22.0),
                    6.0,
                    ModuleTone::IconWell,
                    m,
                );
                symbol_in(
                    &well,
                    sym_name,
                    rect(0.0, 0.0, 22.0, 22.0),
                    11.0,
                    false,
                    &NSColor::secondaryLabelColor(),
                );
                row.addSubview(&well);
            }
            let nx = icon_x + 30.0;
            let disp_group = entry.localized_name.as_deref().unwrap_or(&entry.group_name);
            let title = if entry.group_name != entry.process_name {
                format!("{disp_group} · {}", entry.process_name)
            } else {
                disp_group.to_owned()
            };
            let name_lbl = make_label(&title, 13.0, true, false, m);
            name_lbl.sizeToFit();
            let nw = name_lbl
                .frame()
                .size
                .width
                .ceil()
                .min((rw - nx - 110.0).max(100.0));
            name_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            name_lbl.setFrame(rect(nx, 9.0, nw + 4.0, 18.0));
            row.addSubview(&name_lbl);

            if let Some(reason) = entry.lock_reason {
                let _ = add_lock_badge(&row, nx + nw + 8.0, 8.0, reason, l);
            }

            let sub = format!(
                "{} · {} · {} · PID {}",
                entry.proto, entry.ip_version, entry.bind_addr, entry.pid
            );
            let sub_lbl = make_mono_digit_label(&sub, 11.2, false, true, m);
            sub_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            sub_lbl.setFrame(rect(nx, 28.0, (rw - nx - 64.0).max(100.0), 15.0));
            row.addSubview(&sub_lbl);

            if entry.lock_reason.is_none() {
                let busy_p = stopping.contains(&entry.pid);
                let btn = make_hover_stop_button(self, p_idx, rw, ROW_H, l, busy_p);
                row.addSubview(&btn);
                row.set_hover_accessory(&btn);
            }
        }
        doc_h
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::telemetry::ProcessDetail;

    fn sample_proc(pid: i32, name: &str, group_key: &str) -> ProcessDetail {
        ProcessDetail {
            pid,
            ppid: 1,
            uid: 501,
            start_us: 100,
            name: name.into(),
            exe_path: format!("/Applications/{name}.app/Contents/MacOS/{name}"),
            bundle_path: Some(format!("/Applications/{name}.app")),
            group_key: group_key.into(),
            group_name: group_key.into(),
            localized_name: None,
            cpu_percent: 1.0,
            resident_bytes: 1024 * 1024,
            disk_read_bps: 0,
            disk_write_bps: 0,
            thread_count: 4,
            lock_reason: None,
        }
    }

    fn sample_group(key: &str, children: Vec<ProcessDetail>) -> AppProcessGroup {
        let count = children.len();
        let primary = &children[0];
        AppProcessGroup {
            key: key.into(),
            name: primary.name.clone(),
            localized_name: None,
            bundle_path: primary.bundle_path.clone(),
            primary_pid: primary.pid,
            primary_start_us: primary.start_us,
            process_count: count,
            cpu_percent: 1.0,
            resident_bytes: 1024 * 1024,
            disk_read_bps: 0,
            disk_write_bps: 0,
            thread_count: 4 * count as u32,
            listening_ports: vec![],
            lock_reason: None,
            children,
        }
    }

    #[test]
    fn single_process_group_expands_and_collapses_under_filter() {
        let g = sample_group("Tido", vec![sample_proc(71890, "tido", "Tido")]);
        let gm = group_matches_query(&g, "tido");
        assert!(gm.matched);
        let mut expanded = BTreeSet::new();
        let mut collapsed = BTreeSet::new();

        assert!(
            Controller::visible_child_indices(&g, &gm, &expanded, &collapsed, "tido").is_empty()
        );

        expanded.insert(g.key.clone());
        assert_eq!(
            Controller::visible_child_indices(&g, &gm, &expanded, &collapsed, "tido"),
            vec![0]
        );

        expanded.remove(&g.key);
        collapsed.insert(g.key.clone());
        assert!(
            Controller::visible_child_indices(&g, &gm, &expanded, &collapsed, "tido").is_empty()
        );
    }

    #[test]
    fn multi_process_group_filtered_by_app_name_toggles_cleanly() {
        let g = sample_group(
            "App",
            vec![
                sample_proc(10, "App", "App"),
                sample_proc(11, "App Helper", "App"),
            ],
        );
        let gm = group_matches_query(&g, "app");
        assert!(gm.matched && !gm.matched_child);
        let mut expanded = BTreeSet::new();
        let collapsed = BTreeSet::new();

        assert!(
            Controller::visible_child_indices(&g, &gm, &expanded, &collapsed, "app").is_empty()
        );

        expanded.insert(g.key.clone());
        assert_eq!(
            Controller::visible_child_indices(&g, &gm, &expanded, &collapsed, "app"),
            vec![0, 1]
        );

        expanded.remove(&g.key);
        assert!(
            Controller::visible_child_indices(&g, &gm, &expanded, &collapsed, "app").is_empty()
        );
    }

    #[test]
    fn multi_process_child_auto_expand_can_be_collapsed_and_reexpanded_all() {
        let g = sample_group(
            "Browser",
            vec![
                sample_proc(100, "Browser", "Browser"),
                sample_proc(101, "GPU Worker", "Browser"),
                sample_proc(102, "Renderer", "Browser"),
            ],
        );
        let gm = group_matches_query(&g, "101");
        assert!(gm.matched && gm.matched_child);
        let mut expanded = BTreeSet::new();
        let mut collapsed = BTreeSet::new();

        // Auto-expands only the matching child PID.
        assert_eq!(
            Controller::visible_child_indices(&g, &gm, &expanded, &collapsed, "101"),
            vec![1]
        );

        // User collapses the auto-expanded group: must stay collapsed.
        collapsed.insert(g.key.clone());
        assert!(
            Controller::visible_child_indices(&g, &gm, &expanded, &collapsed, "101").is_empty()
        );

        // User clicks again to expand: removes collapse override and shows all children.
        collapsed.remove(&g.key);
        expanded.insert(g.key.clone());
        assert_eq!(
            Controller::visible_child_indices(&g, &gm, &expanded, &collapsed, "101"),
            vec![0, 1, 2]
        );
    }
}
