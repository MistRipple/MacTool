//! Single-view minimalist Tahoe Liquid Glass menu-bar status window.
//! Pure-data header (no app icon or product name), zero tabs, zero large filled buttons,
//! zero heavy alert banners — complete real-time hardware & process view at one glance.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSEvent, NSFont, NSFontWeightBold, NSFontWeightMedium,
    NSFontWeightRegular, NSFontWeightSemibold, NSImageScaling, NSImageView, NSLineBreakMode,
    NSPanel, NSTextAlignment, NSTextField, NSView, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSObject, NSObjectProtocol, NSString};

use crate::core::i18n::Lang;
use crate::core::telemetry::{
    MemoryPressure, MonitorTab, ProcessEntry, ProcessSort, ReclaimableSummary, SystemSnapshot,
    format_gb_compact, format_gib_compact, format_gib_one_decimal, format_rate, format_rate_short,
    format_uptime,
};
use crate::core::{Mode, size};
use crate::ui::glass::{
    GlassModuleView, ModuleTone, SegmentBarView, SparklineView, SpecularRimView, add_hairline,
    create_popover_backdrop, is_native_glass_view, set_glass_content_view,
    update_popover_backdrop_size,
};
use crate::ui::widgets::{
    MistFlippedView, is_dark_appearance, make_transparent_hit_button, sf_symbol,
};

pub const POPOVER_WIDTH: f64 = 356.0;
const OUTER_RADIUS: f64 = 26.0;
const PAD: f64 = 12.0;
const GAP: f64 = 7.0;
const INNER_W: f64 = POPOVER_WIDTH - PAD * 2.0;
const HALF_W: f64 = (INNER_W - GAP) * 0.5;
const TILE_H: f64 = 68.0;

#[derive(Clone, Debug)]
pub enum PopoverAction {
    OpenMainWindow { mode: Option<Mode>, auto_scan: bool },
    OpenMonitor(MonitorTab),
    ToggleKeepAwake,
    SortProcesses(ProcessSort),
    OpenSettings,
    QuitApp,
}

type ActionCallback = Rc<dyn Fn(PopoverAction)>;
type CloseCallback = Rc<dyn Fn()>;

pub struct PopoverPanelIvars {
    on_escape: RefCell<Option<CloseCallback>>,
}

define_class!(
    #[unsafe(super(NSPanel))]
    #[thread_kind = MainThreadOnly]
    #[ivars = PopoverPanelIvars]
    pub struct PopoverPanel;

    unsafe impl NSObjectProtocol for PopoverPanel {}

    impl PopoverPanel {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            true
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            if event.keyCode() == 53
                && let Some(cb) = self.ivars().on_escape.borrow().as_ref()
            {
                cb();
                return;
            }
            let _: () = unsafe { msg_send![super(self), keyDown: event] };
        }

        #[unsafe(method(cancelOperation:))]
        fn cancel_operation(&self, _sender: Option<&AnyObject>) {
            if let Some(cb) = self.ivars().on_escape.borrow().as_ref() {
                cb();
            }
        }
    }
);

impl PopoverPanel {
    fn new(frame: CGRect, on_escape: CloseCallback, mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(PopoverPanelIvars {
            on_escape: RefCell::new(Some(on_escape)),
        });
        let mask = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
        let panel: Retained<Self> = unsafe {
            msg_send![
                super(this),
                initWithContentRect: frame,
                styleMask: mask,
                backing: NSBackingStoreType::Buffered,
                defer: true
            ]
        };
        panel.setOpaque(false);
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setHasShadow(true);
        unsafe { panel.setReleasedWhenClosed(false) };
        panel.setLevel(25);
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );
        panel
    }
}

const ACT_OPEN_MAIN: isize = 1;
const ACT_OPEN_CLEAN: isize = 2;
const ACT_SETTINGS: isize = 3;
const ACT_QUIT: isize = 4;
const ACT_KEEP_AWAKE: isize = 5;
const ACT_SORT_CPU: isize = 6;
const ACT_SORT_MEM: isize = 7;
const ACT_MON_CPU: isize = 8;
const ACT_MON_MEM: isize = 9;
const ACT_MON_NET: isize = 10;
const ACT_MON_POWER: isize = 11;

pub struct PopoverTargetIvars {
    on_action: RefCell<Option<ActionCallback>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = PopoverTargetIvars]
    pub struct PopoverTarget;

    unsafe impl NSObjectProtocol for PopoverTarget {}

    impl PopoverTarget {
        #[unsafe(method(tidoPopoverAct:))]
        fn handle_action(&self, sender: &AnyObject) {
            let tag: isize = unsafe { msg_send![sender, tag] };
            let action = match tag {
                ACT_OPEN_MAIN => Some(PopoverAction::OpenMainWindow {
                    mode: None,
                    auto_scan: false,
                }),
                ACT_OPEN_CLEAN => Some(PopoverAction::OpenMainWindow {
                    mode: Some(Mode::Smart),
                    auto_scan: true,
                }),
                ACT_SETTINGS => Some(PopoverAction::OpenSettings),
                ACT_QUIT => Some(PopoverAction::QuitApp),
                ACT_KEEP_AWAKE => Some(PopoverAction::ToggleKeepAwake),
                ACT_SORT_CPU => Some(PopoverAction::SortProcesses(ProcessSort::Cpu)),
                ACT_SORT_MEM => Some(PopoverAction::SortProcesses(ProcessSort::Memory)),
                ACT_MON_CPU => Some(PopoverAction::OpenMonitor(MonitorTab::Cpu)),
                ACT_MON_MEM => Some(PopoverAction::OpenMonitor(MonitorTab::Memory)),
                ACT_MON_NET => Some(PopoverAction::OpenMonitor(MonitorTab::Network)),
                ACT_MON_POWER => Some(PopoverAction::OpenMonitor(MonitorTab::PowerDisk)),
                _ => None,
            };
            if let (Some(act), Some(cb)) = (action, self.ivars().on_action.borrow().as_ref()) {
                cb(act);
            }
        }
    }
);

impl PopoverTarget {
    fn new(on_action: ActionCallback, mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(PopoverTargetIvars {
            on_action: RefCell::new(Some(on_action)),
        });
        unsafe { msg_send![super(this), init] }
    }
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> CGRect {
    CGRect::new(CGPoint::new(x, y), CGSize::new(w, h))
}

fn clear_subviews(v: &NSView) {
    let subs = v.subviews();
    for i in (0..subs.count()).rev() {
        subs.objectAtIndex(i).removeFromSuperview();
    }
}

#[allow(clippy::too_many_arguments)]
fn make_text(
    text: &str,
    frame: CGRect,
    size: f64,
    weight: f64,
    mono: bool,
    color: &NSColor,
    align: NSTextAlignment,
    mtm: MainThreadMarker,
) -> Retained<NSTextField> {
    let label = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    let font = if mono {
        NSFont::monospacedDigitSystemFontOfSize_weight(size, weight)
    } else {
        NSFont::systemFontOfSize_weight(size, weight)
    };
    label.setFont(Some(&font));
    label.setTextColor(Some(color));
    label.setAlignment(align);
    label.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    label.setFrame(frame);
    label
}

fn add_symbol(
    parent: &NSView,
    name: &str,
    frame: CGRect,
    pt: f64,
    semibold: bool,
    color: &NSColor,
    mtm: MainThreadMarker,
) {
    let view = NSImageView::initWithFrame(NSImageView::alloc(mtm), frame);
    view.setImageScaling(NSImageScaling::ScaleNone);
    if let Some(img) = sf_symbol(name, pt, semibold) {
        view.setImage(Some(&img));
    }
    view.setContentTintColor(Some(color));
    parent.addSubview(&view);
}

fn add_action_hit(
    parent: &NSView,
    frame: CGRect,
    tag: isize,
    tip: Option<&str>,
    target: &PopoverTarget,
    mtm: MainThreadMarker,
) {
    let btn = make_transparent_hit_button(frame, tag, mtm);
    unsafe {
        btn.setTarget(Some(target));
        btn.setAction(Some(sel!(tidoPopoverAct:)));
    }
    if let Some(t) = tip {
        btn.setToolTip(Some(&NSString::from_str(t)));
    }
    parent.addSubview(&btn);
}

fn status_accent(score: u8, alert: bool) -> Retained<NSColor> {
    if alert || score < 70 {
        NSColor::systemOrangeColor()
    } else if score < 88 {
        NSColor::systemYellowColor()
    } else {
        NSColor::systemGreenColor()
    }
}

fn bar_color_for_ratio(ratio: f64) -> (f64, f64, f64, f64) {
    if ratio >= 0.88 {
        (0.95, 0.36, 0.25, 0.90)
    } else if ratio >= 0.72 {
        (0.96, 0.62, 0.16, 0.88)
    } else {
        (0.24, 0.56, 0.96, 0.85)
    }
}

fn format_mins_hm(mins: u32, lang: Lang) -> String {
    let h = mins / 60;
    let m = mins % 60;
    if h > 0 {
        if lang == Lang::Zh {
            format!("{h}时{m}分")
        } else {
            format!("{h}h {m}m")
        }
    } else if lang == Lang::Zh {
        format!("{m}分")
    } else {
        format!("{m}m")
    }
}

fn make_dot(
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

fn update_dot_color(dot: &NSView, color: &NSColor) {
    if let Some(layer) = dot.layer() {
        layer.setBackgroundColor(Some(&color.CGColor()));
    }
}

type PopoverLiveSig = (bool, bool, bool, usize, Lang, ProcessSort, bool, bool);

struct TileRefs {
    right_lbl: Retained<NSTextField>,
    val_lbl: Retained<NSTextField>,
    foot_lbl: Retained<NSTextField>,
    spark: Option<Retained<SparklineView>>,
    bar: Option<Retained<SegmentBarView>>,
}

struct BatteryRefs {
    icon_view: Retained<NSImageView>,
    pct_lbl: Retained<NSTextField>,
    st_lbl: Retained<NSTextField>,
    rt_lbl: Retained<NSTextField>,
    h_lbl: Retained<NSTextField>,
    p_lbl: Retained<NSTextField>,
}

struct ProcRowRefs {
    name_lbl: Retained<NSTextField>,
    mem_lbl: Retained<NSTextField>,
    cpu_lbl: Retained<NSTextField>,
}

struct PopoverLiveRefs {
    sig: PopoverLiveSig,
    dot_view: Retained<NSView>,
    head_lbl: Retained<NSTextField>,
    hint_lbl: Retained<NSTextField>,
    meta_lbl: Retained<NSTextField>,
    cpu: TileRefs,
    gpu: TileRefs,
    mem: TileRefs,
    disk: TileRefs,
    net: TileRefs,
    therm: TileRefs,
    bat: Option<BatteryRefs>,
    procs: Vec<ProcRowRefs>,
    clean_lbl: Retained<NSTextField>,
    last_h: Cell<f64>,
}

struct HeaderStrings {
    head_txt: String,
    dot_col: Retained<NSColor>,
    hint_txt: String,
    meta: String,
}

fn compute_header(snapshot: Option<&SystemSnapshot>, lang: Lang) -> HeaderStrings {
    if let Some(s) = snapshot {
        let status_txt = if s.health.score >= 88 && !s.health.alert {
            lang.t("状态良好", "Healthy")
        } else if s.health.score >= 70 {
            lang.t("轻度留意", "Fair")
        } else {
            lang.t("需要关注", "Attention")
        };
        let hint_txt = s
            .bottleneck_hint(lang)
            .map_or_else(String::new, |h| format!("· {h}"));
        let mut parts: Vec<String> = Vec::with_capacity(4);
        if !s.chip_name.is_empty() {
            parts.push(s.chip_name.clone());
        }
        parts.push(format_gib_compact(s.mem_total_bytes));
        parts.push(format_uptime(s.uptime_secs, lang));
        if let Some(proxy) = s.proxy_label.as_deref() {
            parts.push(proxy.to_owned());
        }
        HeaderStrings {
            head_txt: format!("{} · {status_txt}", s.health.score),
            dot_col: status_accent(s.health.score, s.health.alert),
            hint_txt,
            meta: parts.join(" · "),
        }
    } else {
        HeaderStrings {
            head_txt: format!("— · {}", lang.t("正在采样", "Sampling…")),
            dot_col: NSColor::tertiaryLabelColor(),
            hint_txt: String::new(),
            meta: lang
                .t("读取实时硬件状态…", "Reading live telemetry…")
                .into(),
        }
    }
}

fn sorted_top_procs(snapshot: Option<&SystemSnapshot>, sort: ProcessSort) -> Vec<ProcessEntry> {
    let mut procs: Vec<ProcessEntry> = snapshot.map_or_else(Vec::new, |s| s.top_processes.clone());
    match sort {
        ProcessSort::Cpu => procs.sort_by(|a, b| {
            b.cpu_percent
                .total_cmp(&a.cpu_percent)
                .then_with(|| b.resident_bytes.cmp(&a.resident_bytes))
        }),
        ProcessSort::Memory => procs.sort_by(|a, b| {
            b.resident_bytes
                .cmp(&a.resident_bytes)
                .then_with(|| b.cpu_percent.total_cmp(&a.cpu_percent))
        }),
    }
    procs.truncate(5);
    procs
}

fn clean_footer_text(reclaimable: &ReclaimableSummary, lang: Lang) -> String {
    if reclaimable.sampled && reclaimable.total_bytes() > 0 {
        format!(
            "{} {} ›",
            lang.t("可清理", "Clean"),
            size(reclaimable.total_bytes())
        )
    } else {
        format!("{} ›", lang.t("清理垃圾", "Clean Junk"))
    }
}

pub struct PopoverController {
    panel: Retained<PopoverPanel>,
    backdrop: Retained<NSView>,
    content: Retained<MistFlippedView>,
    rim: Retained<SpecularRimView>,
    target: Retained<PopoverTarget>,
    process_sort: Cell<ProcessSort>,
    last_anchor: Cell<Option<(CGRect, CGRect)>>,
    live: RefCell<Option<PopoverLiveRefs>>,
    mtm: MainThreadMarker,
}

impl PopoverController {
    pub fn new(on_action: ActionCallback, on_escape: CloseCallback, mtm: MainThreadMarker) -> Self {
        let initial = rect(0.0, 0.0, POPOVER_WIDTH, 470.0);
        let panel = PopoverPanel::new(initial, on_escape, mtm);
        let target = PopoverTarget::new(on_action, mtm);
        let content = MistFlippedView::new(initial, mtm);
        let dark = is_dark_appearance(&content);
        let backdrop = create_popover_backdrop(initial, OUTER_RADIUS, dark, mtm);
        let rim = SpecularRimView::new(initial, OUTER_RADIUS, mtm);
        let native_glass = is_native_glass_view(&backdrop);
        rim.setHidden(native_glass);
        content.addSubview(&rim);
        set_glass_content_view(&backdrop, &content);
        panel.setContentView(Some(&backdrop));

        Self {
            panel,
            backdrop,
            content,
            rim,
            target,
            process_sort: Cell::new(ProcessSort::Cpu),
            last_anchor: Cell::new(None),
            live: RefCell::new(None),
            mtm,
        }
    }

    pub fn panel(&self) -> &NSPanel {
        &self.panel
    }

    pub fn is_visible(&self) -> bool {
        self.panel.isVisible()
    }

    pub fn set_process_sort(&self, sort: ProcessSort) {
        self.process_sort.set(sort);
    }

    pub fn show(
        &self,
        anchor_screen: CGRect,
        visible_screen: CGRect,
        snapshot: Option<&SystemSnapshot>,
        reclaimable: &ReclaimableSummary,
        keep_awake: bool,
        lang: Lang,
    ) {
        self.last_anchor.set(Some((anchor_screen, visible_screen)));
        self.render(
            snapshot,
            reclaimable,
            keep_awake,
            lang,
            Some((anchor_screen, visible_screen)),
        );
        self.panel.orderFrontRegardless();
    }

    pub fn close(&self) {
        self.panel.orderOut(None);
        self.live.replace(None);
        clear_subviews(&self.content);
    }

    fn position_panel(&self, total_h: f64, anchor_override: Option<(CGRect, CGRect)>) {
        let size = CGSize::new(POPOVER_WIDTH, total_h);
        let anchor = anchor_override.or_else(|| self.last_anchor.get());
        if let Some((anchor_rect, visible)) = anchor {
            let mut px = anchor_rect.origin.x + anchor_rect.size.width * 0.5 - POPOVER_WIDTH * 0.5;
            let min_x = visible.origin.x + 8.0;
            let max_x = (visible.origin.x + visible.size.width - POPOVER_WIDTH - 8.0).max(min_x);
            px = px.clamp(min_x, max_x);
            let py = (anchor_rect.origin.y - total_h - 6.0).max(visible.origin.y + 8.0);
            self.panel.setFrame_display(
                CGRect::new(CGPoint::new(px.round(), py.round()), size),
                true,
            );
        } else {
            self.panel.setContentSize(size);
        }
    }

    pub fn render(
        &self,
        snapshot: Option<&SystemSnapshot>,
        reclaimable: &ReclaimableSummary,
        keep_awake: bool,
        lang: Lang,
        anchor_override: Option<(CGRect, CGRect)>,
    ) {
        let dark = is_dark_appearance(&self.content);
        let sort = self.process_sort.get();
        let has_snap = snapshot.is_some();
        let has_bat = snapshot.is_some_and(|s| s.battery.is_some());
        let has_temp_spark = snapshot.is_some_and(|s| s.temp_history.len() >= 2);
        let procs = sorted_top_procs(snapshot, sort);
        let sig: PopoverLiveSig = (
            has_snap,
            has_bat,
            has_temp_spark,
            procs.len(),
            lang,
            sort,
            keep_awake,
            dark,
        );

        if let Some(live) = self.live.borrow().as_ref()
            && live.sig == sig
        {
            self.update_in_place(live, snapshot, &procs, reclaimable, lang);
            if anchor_override.is_some() {
                self.position_panel(live.last_h.get(), anchor_override);
            }
            return;
        }

        self.live.replace(None);
        clear_subviews(&self.content);
        let mut y = 11.0;

        // 1. Pure-data header strip (NO app icon, NO product name, NO thick pill background)
        let (dot_view, head_lbl, hint_lbl, meta_lbl) = self.build_header(snapshot, lang, y);
        y += 42.0;

        // 2. Compact 2×3 Hardware Telemetry Grid
        let (grid_h, cpu, gpu, mem, disk, net, therm) = self.build_metrics_grid(snapshot, lang, y);
        y += grid_h;

        // 3. Full-width Battery & Power Card (auto-hidden on desktop Macs without battery)
        let bat = if let Some(bat_info) = snapshot.and_then(|s| s.battery.as_ref()) {
            y += GAP;
            let peripherals = snapshot.map_or(&[][..], |s| s.peripherals.as_slice());
            let refs = self.build_battery_card(bat_info, peripherals, lang, y);
            y += 48.0;
            Some(refs)
        } else {
            None
        };

        // 4. Clean Top 5 Processes Card (sortable by Memory or CPU%, zero thick bars)
        y += GAP;
        let (proc_h, proc_refs) = self.build_processes_card(&procs, lang, y);
        y += proc_h;

        // 5. Minimal text-only footer strip (ZERO big filled buttons or slogans)
        y += 8.0;
        add_hairline(&self.content, rect(PAD, y, INNER_W, 0.5));
        let clean_lbl = self.build_footer(reclaimable, keep_awake, lang, y + 1.0);
        y += 33.0;

        let total_h = (y + 5.0).round();
        let size = CGSize::new(POPOVER_WIDTH, total_h);
        let frame = rect(0.0, 0.0, size.width, size.height);
        self.content.setFrame(frame);
        self.rim.setFrame(frame);
        self.rim.setHidden(is_native_glass_view(&self.backdrop));
        self.content.addSubview(&self.rim);
        update_popover_backdrop_size(&self.backdrop, size, OUTER_RADIUS, dark);
        self.position_panel(total_h, anchor_override);

        self.live.replace(Some(PopoverLiveRefs {
            sig,
            dot_view,
            head_lbl,
            hint_lbl,
            meta_lbl,
            cpu,
            gpu,
            mem,
            disk,
            net,
            therm,
            bat,
            procs: proc_refs,
            clean_lbl,
            last_h: Cell::new(total_h),
        }));
    }

    fn update_in_place(
        &self,
        live: &PopoverLiveRefs,
        snapshot: Option<&SystemSnapshot>,
        procs: &[ProcessEntry],
        reclaimable: &ReclaimableSummary,
        lang: Lang,
    ) {
        let lbl = NSColor::labelColor();
        let sec = NSColor::secondaryLabelColor();
        let tert = NSColor::tertiaryLabelColor();
        let amber = NSColor::systemOrangeColor();
        let sort = live.sig.5;

        // Header
        let h = compute_header(snapshot, lang);
        update_dot_color(&live.dot_view, &h.dot_col);
        live.head_lbl
            .setStringValue(&NSString::from_str(&h.head_txt));
        live.head_lbl.sizeToFit();
        let hw = live.head_lbl.frame().size.width.ceil();
        let hy = live.head_lbl.frame().origin.y;
        live.head_lbl.setFrame(rect(PAD + 15.0, hy, hw + 4.0, 18.0));
        let hx = PAD + 15.0 + hw + 6.0;
        live.hint_lbl.setFrame(rect(
            hx,
            hy + 1.5,
            (POPOVER_WIDTH - 46.0 - hx).max(40.0),
            16.0,
        ));
        live.hint_lbl
            .setStringValue(&NSString::from_str(&h.hint_txt));
        live.meta_lbl.setStringValue(&NSString::from_str(&h.meta));

        // CPU tile
        let (cpu_temp, cpu_val, cpu_foot, cpu_alert) = if let Some(s) = snapshot {
            (
                s.cpu_temp_c
                    .map_or_else(String::new, |t| format!("{t:.0}°C")),
                format!("{:.0}%", s.cpu_percent.clamp(0.0, 100.0)),
                format!("{} {:.2}", lang.t("负载", "Load"), s.load_avg_1m),
                s.cpu_percent >= 80.0,
            )
        } else {
            (String::new(), "—".into(), "—".into(), false)
        };
        live.cpu
            .right_lbl
            .setStringValue(&NSString::from_str(&cpu_temp));
        live.cpu
            .val_lbl
            .setStringValue(&NSString::from_str(&cpu_val));
        live.cpu
            .val_lbl
            .setTextColor(Some(if cpu_alert { &amber } else { &lbl }));
        live.cpu
            .foot_lbl
            .setStringValue(&NSString::from_str(&cpu_foot));
        if let (Some(spark), Some(s)) = (live.cpu.spark.as_ref(), snapshot) {
            spark.update(&s.cpu_history, cpu_alert);
        }

        // GPU tile
        let (gpu_meta, gpu_val, gpu_foot) = if let Some(gpu) = snapshot.and_then(|s| s.gpu.as_ref())
        {
            let meta = gpu.core_count.map_or_else(String::new, |c| {
                if lang == Lang::Zh {
                    format!("{c} 核")
                } else {
                    format!("{c}c")
                }
            });
            let val = gpu
                .utilization_percent
                .map_or_else(|| "—".into(), |u| format!("{u:.0}%"));
            let foot = if let Some(mem) = gpu.alloc_memory_bytes {
                format!("{} {}", lang.t("显存", "VRAM"), format_gib_one_decimal(mem))
            } else if !gpu.model.is_empty() {
                gpu.model.clone()
            } else {
                "—".into()
            };
            (meta, val, foot)
        } else {
            (String::new(), "—".into(), lang.t("无读数", "N/A").into())
        };
        live.gpu
            .right_lbl
            .setStringValue(&NSString::from_str(&gpu_meta));
        live.gpu
            .val_lbl
            .setStringValue(&NSString::from_str(&gpu_val));
        live.gpu
            .foot_lbl
            .setStringValue(&NSString::from_str(&gpu_foot));
        if let (Some(spark), Some(s)) = (live.gpu.spark.as_ref(), snapshot) {
            spark.update_series(
                &s.gpu_history,
                None,
                (0.46, 0.44, 0.94, 0.95),
                None,
                Some(100.0),
            );
        }

        // Memory tile
        let (mem_meta, mem_meta_col, mem_val, mem_ratio, mem_foot) = if let Some(s) = snapshot {
            let pct = s.mem_percent();
            let p_col = match s.memory.pressure {
                MemoryPressure::Normal => tert.clone(),
                MemoryPressure::Warning | MemoryPressure::Critical => amber.clone(),
            };
            let base = format!(
                "{}/{}",
                format_gib_one_decimal(s.mem_used_bytes),
                format_gib_compact(s.mem_total_bytes).replace(" GB", "G")
            );
            let foot = if s.memory.swap_used_bytes >= 64 * 1024 * 1024 {
                format!(
                    "{base} · {} {}",
                    lang.t("交换", "Sw"),
                    format_gib_one_decimal(s.memory.swap_used_bytes).replace(" GB", "G")
                )
            } else {
                base
            };
            (
                s.memory.pressure.label(lang).to_owned(),
                p_col,
                format!("{pct:.0}%"),
                (pct / 100.0).clamp(0.0, 1.0),
                foot,
            )
        } else {
            (String::new(), tert.clone(), "—".into(), 0.0, "—".into())
        };
        live.mem
            .right_lbl
            .setStringValue(&NSString::from_str(&mem_meta));
        live.mem.right_lbl.setTextColor(Some(&mem_meta_col));
        live.mem
            .val_lbl
            .setStringValue(&NSString::from_str(&mem_val));
        live.mem
            .val_lbl
            .setTextColor(Some(if mem_ratio >= 0.88 { &amber } else { &lbl }));
        live.mem
            .foot_lbl
            .setStringValue(&NSString::from_str(&mem_foot));
        if let (Some(spark), Some(s)) = (live.mem.spark.as_ref(), snapshot) {
            let mem_col = if mem_ratio >= 0.88 {
                (0.95, 0.36, 0.25, 0.95)
            } else if mem_ratio >= 0.72 {
                (0.96, 0.62, 0.16, 0.95)
            } else {
                (0.24, 0.56, 0.96, 0.95)
            };
            spark.update_series(&s.mem_history, None, mem_col, None, Some(100.0));
        }

        // Disk tile
        let (disk_meta, disk_val, disk_val_col, disk_ratio, disk_foot) = if let Some(st) =
            snapshot.and_then(|s| s.storage.as_ref())
        {
            let used = st.total.saturating_sub(st.available);
            let ratio = if st.total > 0 {
                (used as f64 / st.total as f64).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let low = st.total > 0
                && (st.available < 25_000_000_000
                    || (st.available as f64 / st.total as f64) < 0.12);
            let io = snapshot.map_or_else(Default::default, |s| s.disk_io);
            let foot = if io.read_bytes_per_sec >= 100_000 || io.write_bytes_per_sec >= 100_000 {
                format!(
                    "↓ {} ↑ {}",
                    format_rate_short(io.read_bytes_per_sec),
                    format_rate_short(io.write_bytes_per_sec)
                )
            } else if st.purgeable >= 1_000_000_000 {
                format!(
                    "{} {}",
                    lang.t("可清除", "Purge"),
                    format_gb_compact(st.purgeable)
                )
            } else {
                format!("{} {:.0}%", lang.t("已用", "Used"), ratio * 100.0)
            };
            (
                format!("{} {}", lang.t("共", "of"), format_gb_compact(st.total)),
                format_gb_compact(st.available),
                if low { amber.clone() } else { lbl.clone() },
                ratio,
                foot,
            )
        } else {
            (String::new(), "—".into(), lbl.clone(), 0.0, "—".into())
        };
        live.disk
            .right_lbl
            .setStringValue(&NSString::from_str(&disk_meta));
        live.disk
            .val_lbl
            .setStringValue(&NSString::from_str(&disk_val));
        live.disk.val_lbl.setTextColor(Some(&disk_val_col));
        live.disk
            .foot_lbl
            .setStringValue(&NSString::from_str(&disk_foot));
        if let Some(bar) = live.disk.bar.as_ref() {
            if disk_ratio > 0.0 {
                bar.set_segments(vec![(disk_ratio, bar_color_for_ratio(disk_ratio))]);
            } else {
                bar.set_segments(Vec::new());
            }
        }

        // Network tile
        let (net_meta, net_val, net_foot) = if let Some(s) = snapshot {
            (
                s.network.interface.clone(),
                format!("↓ {}", format_rate(s.network.rx_bytes_per_sec)),
                format!("↑ {}", format_rate(s.network.tx_bytes_per_sec)),
            )
        } else {
            (String::new(), "—".into(), "—".into())
        };
        live.net
            .right_lbl
            .setStringValue(&NSString::from_str(&net_meta));
        live.net
            .val_lbl
            .setStringValue(&NSString::from_str(&net_val));
        live.net
            .foot_lbl
            .setStringValue(&NSString::from_str(&net_foot));
        if let (Some(spark), Some(s)) = (live.net.spark.as_ref(), snapshot) {
            spark.update_series(
                &s.net_rx_history,
                Some(&s.net_tx_history),
                (0.16, 0.72, 0.56, 0.95),
                Some((0.24, 0.56, 0.96, 0.85)),
                None,
            );
        }

        // Thermal tile
        let (th_meta, th_val, th_ratio, th_foot) = if let Some(s) = snapshot {
            if s.fan_count > 0 {
                let rpm_val = match s.fan_rpm {
                    Some(0) => lang.t("静音", "Silent").to_owned(),
                    Some(rpm) => format!("{rpm} RPM"),
                    None => s.thermal.label(lang).to_owned(),
                };
                let ratio = s
                    .fan_rpm
                    .map_or(0.0, |r| (r as f64 / 5800.0).clamp(0.0, 1.0));
                let temp = s
                    .cpu_temp_c
                    .map_or_else(|| "—".into(), |t| format!("{t:.0}°C"));
                let foot = match s.fan_rpm {
                    Some(0) => format!("{temp} · 0 RPM"),
                    _ => format!("{temp} · {} {}", s.fan_count, lang.t("风扇", "fan")),
                };
                (s.thermal.label(lang).to_owned(), rpm_val, ratio, foot)
            } else {
                let val = s
                    .cpu_temp_c
                    .map_or_else(|| s.thermal.label(lang).to_owned(), |t| format!("{t:.0}°C"));
                let ratio = s
                    .cpu_temp_c
                    .map_or(0.0, |t| ((t - 30.0) / 70.0).clamp(0.0, 1.0));
                (
                    lang.t("无风扇", "Fanless").to_owned(),
                    val,
                    ratio,
                    format!(
                        "{} · {}",
                        lang.t("热状态", "Thermal"),
                        s.thermal.label(lang)
                    ),
                )
            }
        } else {
            (String::new(), "—".into(), 0.0, "—".into())
        };
        live.therm
            .right_lbl
            .setStringValue(&NSString::from_str(&th_meta));
        live.therm
            .val_lbl
            .setStringValue(&NSString::from_str(&th_val));
        live.therm
            .foot_lbl
            .setStringValue(&NSString::from_str(&th_foot));
        if let (Some(spark), Some(s)) = (live.therm.spark.as_ref(), snapshot) {
            let col = if th_ratio >= 0.78 {
                (0.95, 0.42, 0.22, 0.95)
            } else {
                (0.96, 0.62, 0.16, 0.90)
            };
            spark.update_series(&s.temp_history, None, col, None, Some(105.0));
        } else if let Some(bar) = live.therm.bar.as_ref() {
            if th_ratio > 0.01 {
                bar.set_segments(vec![(th_ratio, bar_color_for_ratio(th_ratio))]);
            } else {
                bar.set_segments(Vec::new());
            }
        }

        // Battery card
        if let (Some(bref), Some(bat)) =
            (live.bat.as_ref(), snapshot.and_then(|s| s.battery.as_ref()))
        {
            let sym = if bat.charging || bat.external_power {
                "battery.100percent.bolt"
            } else if bat.percent <= 20 {
                "battery.25percent"
            } else {
                "battery.75percent"
            };
            let icon_col = if bat.percent <= 15 && !bat.external_power {
                amber.clone()
            } else if bat.charging || bat.external_power {
                NSColor::systemGreenColor()
            } else {
                sec.clone()
            };
            if let Some(img) = sf_symbol(sym, 12.5, false) {
                bref.icon_view.setImage(Some(&img));
            }
            bref.icon_view.setContentTintColor(Some(&icon_col));

            let status_txt = if bat.charging {
                if let Some(w) = bat.watts {
                    format!("{} · +{w:.1}W", lang.t("充电中", "Charging"))
                } else {
                    lang.t("充电中", "Charging").to_owned()
                }
            } else if bat.external_power {
                if let Some(aw) = bat.adapter_watts {
                    if lang == Lang::Zh {
                        format!("已接 {aw}W 电源")
                    } else {
                        format!("{aw}W Adapter")
                    }
                } else {
                    lang.t("已接电源", "Plugged In").to_owned()
                }
            } else if let Some(w) = bat.watts {
                format!("{} · -{w:.1}W", lang.t("电池供电", "Battery"))
            } else {
                lang.t("电池供电", "Battery").to_owned()
            };
            let left_main = format!("{}%", bat.percent);
            bref.pct_lbl.setStringValue(&NSString::from_str(&left_main));
            bref.pct_lbl.sizeToFit();
            let pw = bref.pct_lbl.frame().size.width.ceil();
            bref.pct_lbl.setFrame(rect(32.0, 7.5, pw + 2.0, 17.0));
            bref.st_lbl
                .setFrame(rect(32.0 + pw + 7.0, 9.0, 136.0, 15.0));
            bref.st_lbl.setStringValue(&NSString::from_str(&status_txt));

            let right_top = if let Some(mins) = bat.minutes_to_full {
                format!(
                    "{} {}",
                    lang.t("充满约", "Full in"),
                    format_mins_hm(mins, lang)
                )
            } else if let Some(mins) = bat.minutes_remaining {
                format!("{} {}", lang.t("剩余", "Est."), format_mins_hm(mins, lang))
            } else if bat.external_power
                && let Some(sw) = bat.system_power_watts
            {
                format!("{} {sw:.1}W", lang.t("供电", "Power"))
            } else {
                String::new()
            };
            bref.rt_lbl.setStringValue(&NSString::from_str(&right_top));

            let mut health_parts: Vec<String> = Vec::with_capacity(2);
            if let Some(hp) = bat.health_percent {
                health_parts.push(format!("{} {hp}%", lang.t("健康度", "Health")));
            }
            if let Some(cc) = bat.cycle_count {
                health_parts.push(if lang == Lang::Zh {
                    format!("{cc} 次循环")
                } else {
                    format!("{cc} cycles")
                });
            }
            bref.h_lbl
                .setStringValue(&NSString::from_str(&health_parts.join(" · ")));

            let peripherals = snapshot.map_or(&[][..], |s| s.peripherals.as_slice());
            let p_txt = peripherals
                .iter()
                .take(2)
                .map(|p| format!("{} {}%", p.name, p.percent))
                .collect::<Vec<_>>()
                .join(" · ");
            bref.p_lbl.setStringValue(&NSString::from_str(&p_txt));
        }

        // Top processes
        for (row_ref, proc_entry) in live.procs.iter().zip(procs.iter()) {
            row_ref
                .name_lbl
                .setStringValue(&NSString::from_str(&proc_entry.name));
            row_ref
                .mem_lbl
                .setStringValue(&NSString::from_str(&size(proc_entry.resident_bytes)));
            let cpu_col = if proc_entry.cpu_percent >= 80.0 {
                amber.clone()
            } else if sort == ProcessSort::Cpu {
                lbl.clone()
            } else {
                sec.clone()
            };
            row_ref.cpu_lbl.setStringValue(&NSString::from_str(&format!(
                "{:.1}%",
                proc_entry.cpu_percent
            )));
            row_ref.cpu_lbl.setTextColor(Some(&cpu_col));
        }

        // Footer clean label
        live.clean_lbl
            .setStringValue(&NSString::from_str(&clean_footer_text(reclaimable, lang)));
    }

    fn build_header(
        &self,
        snapshot: Option<&SystemSnapshot>,
        lang: Lang,
        y: f64,
    ) -> (
        Retained<NSView>,
        Retained<NSTextField>,
        Retained<NSTextField>,
        Retained<NSTextField>,
    ) {
        let m = self.mtm;
        let lbl = NSColor::labelColor();
        let sec = NSColor::secondaryLabelColor();
        let tert = NSColor::tertiaryLabelColor();
        let h = compute_header(snapshot, lang);

        let dot_view = make_dot(
            &self.content,
            rect(PAD + 3.0, y + 6.0, 7.0, 7.0),
            3.5,
            &h.dot_col,
            m,
        );
        let head_lbl = make_text(
            &h.head_txt,
            rect(PAD + 15.0, y + 0.5, 130.0, 18.0),
            13.5,
            unsafe { NSFontWeightSemibold },
            true,
            &lbl,
            NSTextAlignment::Left,
            m,
        );
        head_lbl.sizeToFit();
        let hw = head_lbl.frame().size.width.ceil();
        head_lbl.setFrame(rect(PAD + 15.0, y + 0.5, hw + 4.0, 18.0));
        self.content.addSubview(&head_lbl);

        let hx = PAD + 15.0 + hw + 6.0;
        let hint_lbl = make_text(
            &h.hint_txt,
            rect(hx, y + 2.0, (POPOVER_WIDTH - 46.0 - hx).max(40.0), 16.0),
            11.0,
            unsafe { NSFontWeightMedium },
            true,
            &NSColor::systemOrangeColor(),
            NSTextAlignment::Left,
            m,
        );
        self.content.addSubview(&hint_lbl);

        let meta_lbl = make_text(
            &h.meta,
            rect(PAD + 15.0, y + 20.5, INNER_W - 44.0, 15.0),
            10.5,
            unsafe { NSFontWeightRegular },
            true,
            &tert,
            NSTextAlignment::Left,
            m,
        );
        self.content.addSubview(&meta_lbl);

        // Subtle borderless open-main-window icon button
        let open_rect = rect(POPOVER_WIDTH - PAD - 24.0, y + 5.0, 24.0, 24.0);
        add_symbol(&self.content, "macwindow", open_rect, 13.0, false, &sec, m);
        add_action_hit(
            &self.content,
            open_rect,
            ACT_OPEN_MAIN,
            Some(lang.t("打开主窗口", "Open Tido")),
            &self.target,
            m,
        );
        (dot_view, head_lbl, hint_lbl, meta_lbl)
    }

    fn tile_shell(&self, x: f64, y: f64) -> Retained<GlassModuleView> {
        let tile =
            GlassModuleView::new(rect(x, y, HALF_W, TILE_H), 14.0, ModuleTone::Tile, self.mtm);
        self.content.addSubview(&tile);
        tile
    }

    #[allow(clippy::too_many_arguments)]
    fn build_tile_chrome(
        &self,
        tile: &NSView,
        title: &str,
        right_meta: &str,
        right_color: &NSColor,
        value: &str,
        value_color: &NSColor,
        footer: &str,
    ) -> (
        Retained<NSTextField>,
        Retained<NSTextField>,
        Retained<NSTextField>,
    ) {
        let m = self.mtm;
        let sec = NSColor::secondaryLabelColor();
        let tert = NSColor::tertiaryLabelColor();
        let t_lbl = make_text(
            title,
            rect(10.0, 7.0, 62.0, 14.0),
            10.5,
            unsafe { NSFontWeightSemibold },
            false,
            &sec,
            NSTextAlignment::Left,
            m,
        );
        tile.addSubview(&t_lbl);

        let r_lbl = make_text(
            right_meta,
            rect(68.0, 7.5, HALF_W - 86.0, 13.0),
            10.0,
            unsafe { NSFontWeightRegular },
            true,
            right_color,
            NSTextAlignment::Right,
            m,
        );
        tile.addSubview(&r_lbl);

        let chev = make_text(
            "›",
            rect(HALF_W - 15.0, 5.5, 9.0, 15.0),
            12.0,
            unsafe { NSFontWeightMedium },
            false,
            &tert,
            NSTextAlignment::Right,
            m,
        );
        tile.addSubview(&chev);

        let v_lbl = make_text(
            value,
            rect(10.0, 21.0, HALF_W - 20.0, 20.0),
            16.5,
            unsafe { NSFontWeightBold },
            true,
            value_color,
            NSTextAlignment::Left,
            m,
        );
        tile.addSubview(&v_lbl);

        let f_lbl = make_text(
            footer,
            rect(10.0, 52.0, HALF_W - 20.0, 13.0),
            9.6,
            unsafe { NSFontWeightRegular },
            true,
            &tert,
            NSTextAlignment::Left,
            m,
        );
        tile.addSubview(&f_lbl);
        (r_lbl, v_lbl, f_lbl)
    }

    fn build_metrics_grid(
        &self,
        snapshot: Option<&SystemSnapshot>,
        lang: Lang,
        y0: f64,
    ) -> (
        f64,
        TileRefs,
        TileRefs,
        TileRefs,
        TileRefs,
        TileRefs,
        TileRefs,
    ) {
        let m = self.mtm;
        let lbl = NSColor::labelColor();
        let tert = NSColor::tertiaryLabelColor();
        let amber = NSColor::systemOrangeColor();
        let rx = PAD + HALF_W + GAP;

        // Row 1: CPU & GPU
        let cpu_tile = self.tile_shell(PAD, y0);
        let (cpu_temp, cpu_val, cpu_foot, cpu_alert) = if let Some(s) = snapshot {
            (
                s.cpu_temp_c
                    .map_or_else(String::new, |t| format!("{t:.0}°C")),
                format!("{:.0}%", s.cpu_percent.clamp(0.0, 100.0)),
                format!("{} {:.2}", lang.t("负载", "Load"), s.load_avg_1m),
                s.cpu_percent >= 80.0,
            )
        } else {
            (String::new(), "—".into(), "—".into(), false)
        };
        let (cpu_r, cpu_v, cpu_f) = self.build_tile_chrome(
            &cpu_tile,
            "CPU",
            &cpu_temp,
            &tert,
            &cpu_val,
            if cpu_alert { &amber } else { &lbl },
            &cpu_foot,
        );
        let spark = SparklineView::new(rect(10.0, 40.0, HALF_W - 20.0, 10.5), m);
        if let Some(s) = snapshot {
            spark.update(&s.cpu_history, cpu_alert);
        }
        cpu_tile.addSubview(&spark);
        add_action_hit(
            &cpu_tile,
            cpu_tile.bounds(),
            ACT_MON_CPU,
            Some(lang.t(
                "点击查看 CPU & GPU 时间轴与进程详情",
                "Open CPU & GPU timeline and processes",
            )),
            &self.target,
            m,
        );
        let cpu_refs = TileRefs {
            right_lbl: cpu_r,
            val_lbl: cpu_v,
            foot_lbl: cpu_f,
            spark: Some(spark),
            bar: None,
        };

        let gpu_tile = self.tile_shell(rx, y0);
        let (gpu_meta, gpu_val, gpu_foot) = if let Some(gpu) = snapshot.and_then(|s| s.gpu.as_ref())
        {
            let meta = gpu.core_count.map_or_else(String::new, |c| {
                if lang == Lang::Zh {
                    format!("{c} 核")
                } else {
                    format!("{c}c")
                }
            });
            let val = gpu
                .utilization_percent
                .map_or_else(|| "—".into(), |u| format!("{u:.0}%"));
            let foot = if let Some(mem) = gpu.alloc_memory_bytes {
                format!("{} {}", lang.t("显存", "VRAM"), format_gib_one_decimal(mem))
            } else if !gpu.model.is_empty() {
                gpu.model.clone()
            } else {
                "—".into()
            };
            (meta, val, foot)
        } else {
            (String::new(), "—".into(), lang.t("无读数", "N/A").into())
        };
        let (gpu_r, gpu_v, gpu_f) = self.build_tile_chrome(
            &gpu_tile, "GPU", &gpu_meta, &tert, &gpu_val, &lbl, &gpu_foot,
        );
        let gpu_spark = SparklineView::new(rect(10.0, 40.0, HALF_W - 20.0, 10.5), m);
        if let Some(s) = snapshot {
            gpu_spark.update_series(
                &s.gpu_history,
                None,
                (0.46, 0.44, 0.94, 0.95),
                None,
                Some(100.0),
            );
        }
        gpu_tile.addSubview(&gpu_spark);
        add_action_hit(
            &gpu_tile,
            gpu_tile.bounds(),
            ACT_MON_CPU,
            Some(lang.t(
                "点击查看 CPU & GPU 时间轴与进程详情",
                "Open CPU & GPU timeline and processes",
            )),
            &self.target,
            m,
        );
        let gpu_refs = TileRefs {
            right_lbl: gpu_r,
            val_lbl: gpu_v,
            foot_lbl: gpu_f,
            spark: Some(gpu_spark),
            bar: None,
        };

        // Row 2: Memory & Disk
        let y1 = y0 + TILE_H + GAP;
        let mem_tile = self.tile_shell(PAD, y1);
        let (mem_meta, mem_meta_col, mem_val, mem_ratio, mem_foot) = if let Some(s) = snapshot {
            let pct = s.mem_percent();
            let p_col = match s.memory.pressure {
                MemoryPressure::Normal => tert.clone(),
                MemoryPressure::Warning | MemoryPressure::Critical => amber.clone(),
            };
            let base = format!(
                "{}/{}",
                format_gib_one_decimal(s.mem_used_bytes),
                format_gib_compact(s.mem_total_bytes).replace(" GB", "G")
            );
            let foot = if s.memory.swap_used_bytes >= 64 * 1024 * 1024 {
                format!(
                    "{base} · {} {}",
                    lang.t("交换", "Sw"),
                    format_gib_one_decimal(s.memory.swap_used_bytes).replace(" GB", "G")
                )
            } else {
                base
            };
            (
                s.memory.pressure.label(lang).to_owned(),
                p_col,
                format!("{pct:.0}%"),
                (pct / 100.0).clamp(0.0, 1.0),
                foot,
            )
        } else {
            (String::new(), tert.clone(), "—".into(), 0.0, "—".into())
        };
        let (mem_r, mem_v, mem_f) = self.build_tile_chrome(
            &mem_tile,
            lang.t("内存", "Memory"),
            &mem_meta,
            &mem_meta_col,
            &mem_val,
            if mem_ratio >= 0.88 { &amber } else { &lbl },
            &mem_foot,
        );
        let mem_spark = SparklineView::new(rect(10.0, 40.0, HALF_W - 20.0, 10.5), m);
        if let Some(s) = snapshot {
            let mem_col = if mem_ratio >= 0.88 {
                (0.95, 0.36, 0.25, 0.95)
            } else if mem_ratio >= 0.72 {
                (0.96, 0.62, 0.16, 0.95)
            } else {
                (0.24, 0.56, 0.96, 0.95)
            };
            mem_spark.update_series(&s.mem_history, None, mem_col, None, Some(100.0));
        }
        mem_tile.addSubview(&mem_spark);
        add_action_hit(
            &mem_tile,
            mem_tile.bounds(),
            ACT_MON_MEM,
            Some(lang.t(
                "点击查看内存时间轴与高占用软件",
                "Open memory timeline and top apps",
            )),
            &self.target,
            m,
        );
        let mem_refs = TileRefs {
            right_lbl: mem_r,
            val_lbl: mem_v,
            foot_lbl: mem_f,
            spark: Some(mem_spark),
            bar: None,
        };

        let disk_tile = self.tile_shell(rx, y1);
        let (disk_meta, disk_val, disk_val_col, disk_ratio, disk_foot) = if let Some(st) =
            snapshot.and_then(|s| s.storage.as_ref())
        {
            let used = st.total.saturating_sub(st.available);
            let ratio = if st.total > 0 {
                (used as f64 / st.total as f64).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let low = st.total > 0
                && (st.available < 25_000_000_000
                    || (st.available as f64 / st.total as f64) < 0.12);
            let io = snapshot.map_or_else(Default::default, |s| s.disk_io);
            let foot = if io.read_bytes_per_sec >= 100_000 || io.write_bytes_per_sec >= 100_000 {
                format!(
                    "↓ {} ↑ {}",
                    format_rate_short(io.read_bytes_per_sec),
                    format_rate_short(io.write_bytes_per_sec)
                )
            } else if st.purgeable >= 1_000_000_000 {
                format!(
                    "{} {}",
                    lang.t("可清除", "Purge"),
                    format_gb_compact(st.purgeable)
                )
            } else {
                format!("{} {:.0}%", lang.t("已用", "Used"), ratio * 100.0)
            };
            (
                format!("{} {}", lang.t("共", "of"), format_gb_compact(st.total)),
                format_gb_compact(st.available),
                if low { amber.clone() } else { lbl.clone() },
                ratio,
                foot,
            )
        } else {
            (String::new(), "—".into(), lbl.clone(), 0.0, "—".into())
        };
        let (disk_r, disk_v, disk_f) = self.build_tile_chrome(
            &disk_tile,
            lang.t("磁盘", "Disk"),
            &disk_meta,
            &tert,
            &disk_val,
            &disk_val_col,
            &disk_foot,
        );
        let disk_bar = SegmentBarView::new(rect(10.0, 43.5, HALF_W - 20.0, 4.0), m);
        if disk_ratio > 0.0 {
            disk_bar.set_segments(vec![(disk_ratio, bar_color_for_ratio(disk_ratio))]);
        }
        disk_tile.addSubview(&disk_bar);
        add_action_hit(
            &disk_tile,
            disk_tile.bounds(),
            ACT_MON_POWER,
            Some(lang.t(
                "点击查看磁盘 I/O 与电源时间轴",
                "Open disk I/O and power timeline",
            )),
            &self.target,
            m,
        );
        let disk_refs = TileRefs {
            right_lbl: disk_r,
            val_lbl: disk_v,
            foot_lbl: disk_f,
            spark: None,
            bar: Some(disk_bar),
        };

        // Row 3: Network & Thermal/Fan
        let y2 = y1 + TILE_H + GAP;
        let net_tile = self.tile_shell(PAD, y2);
        let (net_meta, net_val, net_foot) = if let Some(s) = snapshot {
            let rx_r = s.network.rx_bytes_per_sec;
            let tx_r = s.network.tx_bytes_per_sec;
            (
                s.network.interface.clone(),
                format!("↓ {}", format_rate(rx_r)),
                format!("↑ {}", format_rate(tx_r)),
            )
        } else {
            (String::new(), "—".into(), "—".into())
        };
        let (net_r, net_v, net_f) = self.build_tile_chrome(
            &net_tile,
            lang.t("网络", "Network"),
            &net_meta,
            &tert,
            &net_val,
            &lbl,
            &net_foot,
        );
        let net_spark = SparklineView::new(rect(10.0, 40.0, HALF_W - 20.0, 10.5), m);
        if let Some(s) = snapshot {
            net_spark.update_series(
                &s.net_rx_history,
                Some(&s.net_tx_history),
                (0.16, 0.72, 0.56, 0.95),
                Some((0.24, 0.56, 0.96, 0.85)),
                None,
            );
        }
        net_tile.addSubview(&net_spark);
        add_action_hit(
            &net_tile,
            net_tile.bounds(),
            ACT_MON_NET,
            Some(lang.t(
                "点击查看网络流量时间轴与监听端口",
                "Open network timeline and listening ports",
            )),
            &self.target,
            m,
        );
        let net_refs = TileRefs {
            right_lbl: net_r,
            val_lbl: net_v,
            foot_lbl: net_f,
            spark: Some(net_spark),
            bar: None,
        };

        let therm_tile = self.tile_shell(rx, y2);
        let (th_meta, th_val, th_ratio, th_foot) = if let Some(s) = snapshot {
            if s.fan_count > 0 {
                let rpm_val = match s.fan_rpm {
                    Some(0) => lang.t("静音", "Silent").to_owned(),
                    Some(rpm) => format!("{rpm} RPM"),
                    None => s.thermal.label(lang).to_owned(),
                };
                let ratio = s
                    .fan_rpm
                    .map_or(0.0, |r| (r as f64 / 5800.0).clamp(0.0, 1.0));
                let temp = s
                    .cpu_temp_c
                    .map_or_else(|| "—".into(), |t| format!("{t:.0}°C"));
                let foot = match s.fan_rpm {
                    Some(0) => format!("{temp} · 0 RPM"),
                    _ => format!("{temp} · {} {}", s.fan_count, lang.t("风扇", "fan")),
                };
                (s.thermal.label(lang).to_owned(), rpm_val, ratio, foot)
            } else {
                let val = s
                    .cpu_temp_c
                    .map_or_else(|| s.thermal.label(lang).to_owned(), |t| format!("{t:.0}°C"));
                let ratio = s
                    .cpu_temp_c
                    .map_or(0.0, |t| ((t - 30.0) / 70.0).clamp(0.0, 1.0));
                (
                    lang.t("无风扇", "Fanless").to_owned(),
                    val,
                    ratio,
                    format!(
                        "{} · {}",
                        lang.t("热状态", "Thermal"),
                        s.thermal.label(lang)
                    ),
                )
            }
        } else {
            (String::new(), "—".into(), 0.0, "—".into())
        };
        let (th_r, th_v, th_f) = self.build_tile_chrome(
            &therm_tile,
            lang.t("散热", "Thermal"),
            &th_meta,
            &tert,
            &th_val,
            &lbl,
            &th_foot,
        );
        let (th_spark_opt, th_bar_opt) = if let Some(s) = snapshot
            && s.temp_history.len() >= 2
        {
            let th_spark = SparklineView::new(rect(10.0, 40.0, HALF_W - 20.0, 10.5), m);
            let col = if th_ratio >= 0.78 {
                (0.95, 0.42, 0.22, 0.95)
            } else {
                (0.96, 0.62, 0.16, 0.90)
            };
            th_spark.update_series(&s.temp_history, None, col, None, Some(105.0));
            therm_tile.addSubview(&th_spark);
            (Some(th_spark), None)
        } else {
            let th_bar = SegmentBarView::new(rect(10.0, 43.5, HALF_W - 20.0, 4.0), m);
            if th_ratio > 0.01 {
                th_bar.set_segments(vec![(th_ratio, bar_color_for_ratio(th_ratio))]);
            }
            therm_tile.addSubview(&th_bar);
            (None, Some(th_bar))
        };
        add_action_hit(
            &therm_tile,
            therm_tile.bounds(),
            ACT_MON_POWER,
            Some(lang.t(
                "点击查看温度、电源与磁盘时间轴",
                "Open thermal, power and disk timeline",
            )),
            &self.target,
            m,
        );
        let therm_refs = TileRefs {
            right_lbl: th_r,
            val_lbl: th_v,
            foot_lbl: th_f,
            spark: th_spark_opt,
            bar: th_bar_opt,
        };

        (
            TILE_H * 3.0 + GAP * 2.0,
            cpu_refs,
            gpu_refs,
            mem_refs,
            disk_refs,
            net_refs,
            therm_refs,
        )
    }

    fn build_battery_card(
        &self,
        bat: &crate::core::telemetry::BatteryInfo,
        peripherals: &[crate::core::telemetry::PeripheralBattery],
        lang: Lang,
        y: f64,
    ) -> BatteryRefs {
        let m = self.mtm;
        let lbl = NSColor::labelColor();
        let sec = NSColor::secondaryLabelColor();
        let tert = NSColor::tertiaryLabelColor();
        let card = GlassModuleView::new(rect(PAD, y, INNER_W, 48.0), 14.0, ModuleTone::Tile, m);
        self.content.addSubview(&card);

        let sym = if bat.charging || bat.external_power {
            "battery.100percent.bolt"
        } else if bat.percent <= 20 {
            "battery.25percent"
        } else {
            "battery.75percent"
        };
        let icon_col = if bat.percent <= 15 && !bat.external_power {
            NSColor::systemOrangeColor()
        } else if bat.charging || bat.external_power {
            NSColor::systemGreenColor()
        } else {
            sec.clone()
        };
        let icon_view =
            NSImageView::initWithFrame(NSImageView::alloc(m), rect(10.0, 8.0, 20.0, 16.0));
        icon_view.setImageScaling(NSImageScaling::ScaleNone);
        if let Some(img) = sf_symbol(sym, 12.5, false) {
            icon_view.setImage(Some(&img));
        }
        icon_view.setContentTintColor(Some(&icon_col));
        card.addSubview(&icon_view);

        let status_txt = if bat.charging {
            if let Some(w) = bat.watts {
                format!("{} · +{w:.1}W", lang.t("充电中", "Charging"))
            } else {
                lang.t("充电中", "Charging").to_owned()
            }
        } else if bat.external_power {
            if let Some(aw) = bat.adapter_watts {
                if lang == Lang::Zh {
                    format!("已接 {aw}W 电源")
                } else {
                    format!("{aw}W Adapter")
                }
            } else {
                lang.t("已接电源", "Plugged In").to_owned()
            }
        } else if let Some(w) = bat.watts {
            format!("{} · -{w:.1}W", lang.t("电池供电", "Battery"))
        } else {
            lang.t("电池供电", "Battery").to_owned()
        };

        let left_main = format!("{}%", bat.percent);
        let pct_lbl = make_text(
            &left_main,
            rect(32.0, 7.5, 42.0, 17.0),
            13.0,
            unsafe { NSFontWeightBold },
            true,
            &lbl,
            NSTextAlignment::Left,
            m,
        );
        pct_lbl.sizeToFit();
        let pw = pct_lbl.frame().size.width.ceil();
        pct_lbl.setFrame(rect(32.0, 7.5, pw + 2.0, 17.0));
        card.addSubview(&pct_lbl);

        let st_lbl = make_text(
            &status_txt,
            rect(32.0 + pw + 7.0, 9.0, 136.0, 15.0),
            10.8,
            unsafe { NSFontWeightRegular },
            false,
            &sec,
            NSTextAlignment::Left,
            m,
        );
        card.addSubview(&st_lbl);

        let right_top = if let Some(mins) = bat.minutes_to_full {
            format!(
                "{} {}",
                lang.t("充满约", "Full in"),
                format_mins_hm(mins, lang)
            )
        } else if let Some(mins) = bat.minutes_remaining {
            format!("{} {}", lang.t("剩余", "Est."), format_mins_hm(mins, lang))
        } else if bat.external_power
            && let Some(sw) = bat.system_power_watts
        {
            format!("{} {sw:.1}W", lang.t("供电", "Power"))
        } else {
            String::new()
        };
        let rt_lbl = make_text(
            &right_top,
            rect(INNER_W - 118.0, 9.0, 108.0, 15.0),
            10.5,
            unsafe { NSFontWeightMedium },
            true,
            &sec,
            NSTextAlignment::Right,
            m,
        );
        card.addSubview(&rt_lbl);

        let mut health_parts: Vec<String> = Vec::with_capacity(2);
        if let Some(hp) = bat.health_percent {
            health_parts.push(format!("{} {hp}%", lang.t("健康度", "Health")));
        }
        if let Some(cc) = bat.cycle_count {
            health_parts.push(if lang == Lang::Zh {
                format!("{cc} 次循环")
            } else {
                format!("{cc} cycles")
            });
        }
        let health_txt = health_parts.join(" · ");
        let h_lbl = make_text(
            &health_txt,
            rect(11.0, 27.5, 166.0, 14.0),
            9.8,
            unsafe { NSFontWeightRegular },
            true,
            &tert,
            NSTextAlignment::Left,
            m,
        );
        card.addSubview(&h_lbl);

        let p_txt = peripherals
            .iter()
            .take(2)
            .map(|p| format!("{} {}%", p.name, p.percent))
            .collect::<Vec<_>>()
            .join(" · ");
        let p_lbl = make_text(
            &p_txt,
            rect(176.0, 27.5, INNER_W - 186.0, 14.0),
            9.8,
            unsafe { NSFontWeightRegular },
            true,
            &tert,
            NSTextAlignment::Right,
            m,
        );
        card.addSubview(&p_lbl);

        add_action_hit(
            &card,
            card.bounds(),
            ACT_MON_POWER,
            Some(lang.t("点击查看电源与磁盘时间轴", "Open power and disk timeline")),
            &self.target,
            m,
        );
        BatteryRefs {
            icon_view,
            pct_lbl,
            st_lbl,
            rt_lbl,
            h_lbl,
            p_lbl,
        }
    }

    fn build_processes_card(
        &self,
        procs: &[ProcessEntry],
        lang: Lang,
        y: f64,
    ) -> (f64, Vec<ProcRowRefs>) {
        let m = self.mtm;
        let lbl = NSColor::labelColor();
        let sec = NSColor::secondaryLabelColor();
        let tert = NSColor::tertiaryLabelColor();
        let sort = self.process_sort.get();

        let rows = procs.len();
        let card_h = if rows == 0 {
            58.0
        } else {
            27.0 + rows as f64 * 21.0 + 5.0
        };
        let card = GlassModuleView::new(rect(PAD, y, INNER_W, card_h), 14.0, ModuleTone::Tile, m);
        self.content.addSubview(&card);

        let hdr_lbl = make_text(
            &format!("{} ›", lang.t("高占用进程", "Top Processes")),
            rect(11.0, 6.5, 130.0, 15.0),
            10.5,
            unsafe { NSFontWeightSemibold },
            false,
            &sec,
            NSTextAlignment::Left,
            m,
        );
        card.addSubview(&hdr_lbl);
        add_action_hit(
            &card,
            rect(8.0, 4.0, 136.0, 19.0),
            ACT_MON_CPU,
            Some(lang.t(
                "打开监控查看全部进程并支持安全停止",
                "Open Monitor for all processes and safe stop",
            )),
            &self.target,
            m,
        );

        // Sortable column headers: Memory & CPU%
        let mem_title = if sort == ProcessSort::Memory {
            format!("{} ↓", lang.t("内存", "MEM"))
        } else {
            lang.t("内存", "MEM").to_owned()
        };
        let cpu_title = if sort == ProcessSort::Cpu {
            "CPU% ↓".to_owned()
        } else {
            "CPU%".to_owned()
        };
        let mem_rect = rect(INNER_W - 140.0, 5.5, 66.0, 17.0);
        let cpu_rect = rect(INNER_W - 70.0, 5.5, 60.0, 17.0);
        let mem_hdr = make_text(
            &mem_title,
            mem_rect,
            10.0,
            unsafe {
                if sort == ProcessSort::Memory {
                    NSFontWeightSemibold
                } else {
                    NSFontWeightRegular
                }
            },
            false,
            if sort == ProcessSort::Memory {
                &lbl
            } else {
                &tert
            },
            NSTextAlignment::Right,
            m,
        );
        card.addSubview(&mem_hdr);
        add_action_hit(
            &card,
            mem_rect,
            ACT_SORT_MEM,
            Some(lang.t("按内存占用排序", "Sort by memory")),
            &self.target,
            m,
        );

        let cpu_hdr = make_text(
            &cpu_title,
            cpu_rect,
            10.0,
            unsafe {
                if sort == ProcessSort::Cpu {
                    NSFontWeightSemibold
                } else {
                    NSFontWeightRegular
                }
            },
            false,
            if sort == ProcessSort::Cpu {
                &lbl
            } else {
                &tert
            },
            NSTextAlignment::Right,
            m,
        );
        card.addSubview(&cpu_hdr);
        add_action_hit(
            &card,
            cpu_rect,
            ACT_SORT_CPU,
            Some(lang.t("按 CPU 占用排序", "Sort by CPU")),
            &self.target,
            m,
        );

        add_hairline(&card, rect(11.0, 24.0, INNER_W - 22.0, 0.5));

        if rows == 0 {
            let empty = make_text(
                lang.t("正在收集进程信息…", "Collecting processes…"),
                rect(11.0, 32.0, INNER_W - 22.0, 16.0),
                11.0,
                unsafe { NSFontWeightRegular },
                false,
                &tert,
                NSTextAlignment::Center,
                m,
            );
            card.addSubview(&empty);
            return (card_h, Vec::new());
        }

        let mut proc_refs = Vec::with_capacity(rows);
        for (i, proc_entry) in procs.iter().enumerate() {
            let ry = 27.0 + i as f64 * 21.0;
            let name_lbl = make_text(
                &proc_entry.name,
                rect(11.0, ry + 2.5, INNER_W - 156.0, 16.0),
                11.2,
                unsafe { NSFontWeightMedium },
                false,
                &lbl,
                NSTextAlignment::Left,
                m,
            );
            card.addSubview(&name_lbl);

            let mem_lbl = make_text(
                &size(proc_entry.resident_bytes),
                rect(INNER_W - 140.0, ry + 2.5, 66.0, 16.0),
                10.8,
                unsafe { NSFontWeightRegular },
                true,
                if sort == ProcessSort::Memory {
                    &lbl
                } else {
                    &sec
                },
                NSTextAlignment::Right,
                m,
            );
            card.addSubview(&mem_lbl);

            let cpu_col = if proc_entry.cpu_percent >= 80.0 {
                NSColor::systemOrangeColor()
            } else if sort == ProcessSort::Cpu {
                lbl.clone()
            } else {
                sec.clone()
            };
            let cpu_lbl = make_text(
                &format!("{:.1}%", proc_entry.cpu_percent),
                rect(INNER_W - 70.0, ry + 2.5, 60.0, 16.0),
                10.8,
                unsafe { NSFontWeightRegular },
                true,
                &cpu_col,
                NSTextAlignment::Right,
                m,
            );
            card.addSubview(&cpu_lbl);
            proc_refs.push(ProcRowRefs {
                name_lbl,
                mem_lbl,
                cpu_lbl,
            });
        }

        (card_h, proc_refs)
    }

    fn build_footer(
        &self,
        reclaimable: &ReclaimableSummary,
        keep_awake: bool,
        lang: Lang,
        y: f64,
    ) -> Retained<NSTextField> {
        let m = self.mtm;
        let sec = NSColor::secondaryLabelColor();
        let accent = NSColor::controlAccentColor();

        let clean_txt = clean_footer_text(reclaimable, lang);
        let clean_rect = rect(PAD, y + 6.0, 134.0, 20.0);
        let clean_lbl = make_text(
            &clean_txt,
            clean_rect,
            11.2,
            unsafe { NSFontWeightMedium },
            true,
            &accent,
            NSTextAlignment::Left,
            m,
        );
        self.content.addSubview(&clean_lbl);
        add_action_hit(
            &self.content,
            clean_rect,
            ACT_OPEN_CLEAN,
            Some(lang.t("打开主窗口开始清理扫描", "Open Clean scan")),
            &self.target,
            m,
        );

        let quit_w = 34.0;
        let set_w = 34.0;
        let awake_w = if lang == Lang::Zh { 44.0 } else { 48.0 };
        let mut rx = POPOVER_WIDTH - PAD;

        rx -= quit_w;
        let quit_r = rect(rx, y + 6.0, quit_w, 20.0);
        let quit_lbl = make_text(
            lang.t("退出", "Quit"),
            quit_r,
            11.0,
            unsafe { NSFontWeightRegular },
            false,
            &sec,
            NSTextAlignment::Right,
            m,
        );
        self.content.addSubview(&quit_lbl);
        add_action_hit(&self.content, quit_r, ACT_QUIT, None, &self.target, m);

        rx -= set_w + 8.0;
        let set_r = rect(rx, y + 6.0, set_w, 20.0);
        let set_lbl = make_text(
            lang.t("设置", "Prefs"),
            set_r,
            11.0,
            unsafe { NSFontWeightRegular },
            false,
            &sec,
            NSTextAlignment::Right,
            m,
        );
        self.content.addSubview(&set_lbl);
        add_action_hit(&self.content, set_r, ACT_SETTINGS, None, &self.target, m);

        rx -= awake_w + 8.0;
        let awake_r = rect(rx, y + 6.0, awake_w, 20.0);
        let awake_lbl = make_text(
            if keep_awake {
                lang.t("常亮中", "Awake")
            } else {
                lang.t("防休眠", "Awake")
            },
            awake_r,
            11.0,
            unsafe {
                if keep_awake {
                    NSFontWeightSemibold
                } else {
                    NSFontWeightRegular
                }
            },
            false,
            if keep_awake { &accent } else { &sec },
            NSTextAlignment::Right,
            m,
        );
        self.content.addSubview(&awake_lbl);
        add_action_hit(
            &self.content,
            awake_r,
            ACT_KEEP_AWAKE,
            Some(lang.t(
                "零 sudo 阻止屏幕自动休眠",
                "Prevent display sleep (no sudo)",
            )),
            &self.target,
            m,
        );
        clean_lbl
    }
}
