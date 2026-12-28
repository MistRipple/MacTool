//! Platform-agnostic system telemetry types, health scoring, and formatting helpers.

use crate::core::i18n::Lang;

/// Bitmask controlling which metrics appear in the macOS menu bar title.
/// All bits off (`0`) renders icon-only with zero background telemetry wakeups.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MenuBarMetrics(pub u8);

impl MenuBarMetrics {
    pub const NONE: u8 = 0;
    pub const CPU: u8 = 1 << 0;
    pub const GPU: u8 = 1 << 1;
    pub const MEM: u8 = 1 << 2;
    pub const NET: u8 = 1 << 3;
    pub const DISK: u8 = 1 << 4;
    pub const BATTERY: u8 = 1 << 5;
    pub const TEMP: u8 = 1 << 6;
    pub const ALL_MASK: u8 = 0x7F;

    /// Ordered `(bit, zh_label, en_label)` list shared by Settings and menu-bar context menu.
    pub const ITEMS: [(u8, &'static str, &'static str); 7] = [
        (Self::CPU, "CPU", "CPU"),
        (Self::GPU, "GPU", "GPU"),
        (Self::MEM, "内存", "MEM"),
        (Self::NET, "流量", "Net"),
        (Self::DISK, "磁盘", "Disk"),
        (Self::BATTERY, "电池供电", "Battery"),
        (Self::TEMP, "温度", "Temp"),
    ];

    pub const fn from_raw(raw: u8) -> Self {
        Self(raw & Self::ALL_MASK)
    }

    pub const fn from_legacy_style(v: isize) -> Self {
        match v {
            1 => Self(Self::NONE),
            2 => Self(Self::CPU | Self::MEM | Self::DISK),
            _ => Self(Self::DISK),
        }
    }

    pub const fn raw(self) -> u8 {
        self.0
    }

    pub const fn has(self, bit: u8) -> bool {
        (self.0 & bit) != 0
    }

    pub const fn toggle(self, bit: u8) -> Self {
        Self((self.0 ^ bit) & Self::ALL_MASK)
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn needs_live_tick(self) -> bool {
        (self.0 & (Self::CPU | Self::GPU | Self::MEM | Self::NET | Self::BATTERY | Self::TEMP)) != 0
    }

    pub const fn needs_fast_tick(self) -> bool {
        self.has(Self::NET)
    }
}

impl Default for MenuBarMetrics {
    fn default() -> Self {
        Self(Self::DISK)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProcessSort {
    #[default]
    Cpu,
    Memory,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MonitorTab {
    #[default]
    Cpu,
    Memory,
    Network,
    PowerDisk,
}

impl MonitorTab {
    pub fn label(self, lang: Lang) -> &'static str {
        match self {
            Self::Cpu => lang.t("CPU & GPU", "CPU & GPU"),
            Self::Memory => lang.t("内存", "Memory"),
            Self::Network => lang.t("网络与端口", "Network & Ports"),
            Self::PowerDisk => lang.t("电源与磁盘", "Power & Disk"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MonitorViewMode {
    #[default]
    Apps,
    Ports,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MonitorSort {
    #[default]
    Cpu,
    Memory,
    DiskIo,
    Port,
    Name,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessLockReason {
    SelfProcess,
    SystemProcess,
    OtherUser,
}

impl ProcessLockReason {
    pub fn label(self, lang: Lang) -> &'static str {
        match self {
            Self::SelfProcess => lang.t("Tido 自身", "Tido"),
            Self::SystemProcess => lang.t("系统核心", "System"),
            Self::OtherUser => lang.t("其他用户", "Other user"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopMode {
    Graceful,
    Force,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StopOutcome {
    Stopped { pid: i32, method: &'static str },
    AlreadyExited { pid: i32 },
    PidReused { pid: i32 },
    Locked { pid: i32, reason: ProcessLockReason },
    PermissionDenied { pid: i32 },
    Failed { pid: i32, message: String },
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProcessDetail {
    pub pid: i32,
    pub ppid: i32,
    pub uid: u32,
    pub start_us: u64,
    pub name: String,
    pub exe_path: String,
    pub bundle_path: Option<String>,
    pub group_key: String,
    pub group_name: String,
    pub localized_name: Option<String>,
    pub cpu_percent: f64,
    pub resident_bytes: u64,
    pub disk_read_bps: u64,
    pub disk_write_bps: u64,
    pub thread_count: u32,
    pub lock_reason: Option<ProcessLockReason>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AppProcessGroup {
    pub key: String,
    pub name: String,
    pub localized_name: Option<String>,
    pub bundle_path: Option<String>,
    pub primary_pid: i32,
    pub primary_start_us: u64,
    pub process_count: usize,
    pub cpu_percent: f64,
    pub resident_bytes: u64,
    pub disk_read_bps: u64,
    pub disk_write_bps: u64,
    pub thread_count: u32,
    pub listening_ports: Vec<u16>,
    pub lock_reason: Option<ProcessLockReason>,
    pub children: Vec<ProcessDetail>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortEntry {
    pub pid: i32,
    pub start_us: u64,
    pub process_name: String,
    pub group_name: String,
    pub localized_name: Option<String>,
    pub bundle_path: Option<String>,
    pub proto: String,
    pub ip_version: String,
    pub bind_addr: String,
    pub port: u16,
    pub lock_reason: Option<ProcessLockReason>,
}

#[derive(Clone, Debug)]
pub struct MonitorSnapshot {
    pub system: SystemSnapshot,
    pub groups: Vec<AppProcessGroup>,
    pub ports: Vec<PortEntry>,
    pub total_processes: usize,
    pub ports_loaded: bool,
    pub ports_error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MenuBarSample {
    pub cpu_percent: Option<f64>,
    pub gpu_percent: Option<f64>,
    pub mem_percent: Option<f64>,
    pub net_rx_per_sec: Option<u64>,
    pub net_tx_per_sec: Option<u64>,
    pub disk_free_bytes: Option<u64>,
    pub battery: Option<BatteryInfo>,
    pub temp_c: Option<f64>,
    pub alert: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct GpuInfo {
    pub utilization_percent: Option<f64>,
    pub core_count: Option<u32>,
    pub alloc_memory_bytes: Option<u64>,
    pub model: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeripheralBattery {
    pub name: String,
    pub percent: u8,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThermalLevel {
    #[default]
    Nominal,
    Fair,
    Serious,
    Critical,
}

impl ThermalLevel {
    pub fn label(self, lang: Lang) -> &'static str {
        match self {
            Self::Nominal => lang.t("轻负载", "Cool"),
            Self::Fair => lang.t("温热", "Warm"),
            Self::Serious => lang.t("高负载", "Hot"),
            Self::Critical => lang.t("过热", "Critical"),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct BatteryInfo {
    pub percent: u8,
    pub external_power: bool,
    pub charging: bool,
    pub health_percent: Option<u8>,
    pub cycle_count: Option<u32>,
    pub watts: Option<f64>,
    pub adapter_watts: Option<u32>,
    pub system_power_watts: Option<f64>,
    pub minutes_remaining: Option<u32>,
    pub minutes_to_full: Option<u32>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DiskIoInfo {
    pub read_bytes_per_sec: u64,
    pub write_bytes_per_sec: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MemoryPressure {
    #[default]
    Normal,
    Warning,
    Critical,
}

impl MemoryPressure {
    pub fn label(self, lang: Lang) -> &'static str {
        match self {
            Self::Normal => lang.t("正常", "Normal"),
            Self::Warning => lang.t("警告", "Warn"),
            Self::Critical => lang.t("严重", "Critical"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryDetail {
    pub active_bytes: u64,
    pub wired_bytes: u64,
    pub compressed_bytes: u64,
    pub swap_used_bytes: u64,
    pub swap_total_bytes: u64,
    pub pressure: MemoryPressure,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NetworkInfo {
    pub rx_bytes_per_sec: u64,
    pub tx_bytes_per_sec: u64,
    pub interface: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProcessEntry {
    pub pid: i32,
    pub name: String,
    pub cpu_percent: f64,
    pub resident_bytes: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SelfRusage {
    pub phys_footprint_bytes: u64,
    pub cpu_percent: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StorageBreakdown {
    pub total: u64,
    pub available: u64,
    pub immediate: u64,
    pub purgeable: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HealthState {
    pub score: u8,
    pub alert: bool,
    pub alert_summary_zh: String,
    pub alert_summary_en: String,
}

impl HealthState {
    pub fn summary(&self, lang: Lang) -> &str {
        lang.t(&self.alert_summary_zh, &self.alert_summary_en)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReclaimableSummary {
    pub app_ai_cache_bytes: u64,
    pub browser_cache_bytes: u64,
    pub ai_cache_bytes: u64,
    pub app_cache_bytes: u64,
    pub dev_build_bytes: u64,
    pub installer_bytes: u64,
    pub universal_thin_bytes: u64,
    pub universal_app_count: usize,
    pub sampled: bool,
}

impl ReclaimableSummary {
    pub fn total_bytes(&self) -> u64 {
        self.app_ai_cache_bytes
            .saturating_add(self.dev_build_bytes)
            .saturating_add(self.installer_bytes)
            .saturating_add(self.universal_thin_bytes)
    }
}

#[derive(Clone, Debug)]
pub struct SystemSnapshot {
    pub chip_name: String,
    pub proxy_label: Option<String>,
    pub cpu_percent: f64,
    pub cpu_history: Vec<f64>,
    pub gpu_history: Vec<f64>,
    pub mem_history: Vec<f64>,
    pub net_rx_history: Vec<f64>,
    pub net_tx_history: Vec<f64>,
    pub disk_read_history: Vec<f64>,
    pub disk_write_history: Vec<f64>,
    pub power_history: Vec<f64>,
    pub temp_history: Vec<f64>,
    pub gpu: Option<GpuInfo>,
    pub load_avg_1m: f64,
    pub uptime_secs: u64,
    pub cpu_temp_c: Option<f64>,
    pub fan_rpm: Option<u32>,
    pub fan_count: u8,
    pub thermal: ThermalLevel,
    pub mem_used_bytes: u64,
    pub mem_total_bytes: u64,
    pub memory: MemoryDetail,
    pub storage: Option<StorageBreakdown>,
    pub disk_io: DiskIoInfo,
    pub battery: Option<BatteryInfo>,
    pub peripherals: Vec<PeripheralBattery>,
    pub network: NetworkInfo,
    pub top_processes: Vec<ProcessEntry>,
    pub zombie_count: usize,
    pub zombie_parents: Vec<(String, usize)>,
    pub self_rusage: SelfRusage,
    pub local_apfs_snapshots: Option<usize>,
    pub health: HealthState,
}

impl SystemSnapshot {
    pub fn mem_percent(&self) -> f64 {
        if self.mem_total_bytes == 0 {
            return 0.0;
        }
        (self.mem_used_bytes as f64 * 100.0 / self.mem_total_bytes as f64).clamp(0.0, 100.0)
    }

    pub fn menu_bar_sample(&self) -> MenuBarSample {
        MenuBarSample {
            cpu_percent: Some(self.cpu_percent),
            gpu_percent: self.gpu.as_ref().and_then(|g| g.utilization_percent),
            mem_percent: Some(self.mem_percent()),
            net_rx_per_sec: Some(self.network.rx_bytes_per_sec),
            net_tx_per_sec: Some(self.network.tx_bytes_per_sec),
            disk_free_bytes: self.storage.as_ref().map(|s| s.available),
            battery: self.battery.clone(),
            temp_c: self.cpu_temp_c,
            alert: self.health.alert,
        }
    }

    /// One concise root-cause hint for the popover header when the system is under pressure.
    pub fn bottleneck_hint(&self, lang: Lang) -> Option<String> {
        const GB: u64 = 1_000_000_000;
        if let Some(st) = self.storage.as_ref()
            && st.total > 0
            && (st.available < 25 * GB || (st.available as f64 / st.total as f64) < 0.08)
        {
            return Some(format!(
                "{} {}",
                lang.t("余量", "Free"),
                format_gb_compact(st.available)
            ));
        }
        if self.memory.pressure != MemoryPressure::Normal
            || self.memory.swap_used_bytes >= 1_073_741_824
        {
            let sw = format_gib_one_decimal(self.memory.swap_used_bytes);
            return Some(if lang == Lang::Zh {
                format!("交换 {sw}")
            } else {
                format!("Swap {sw}")
            });
        }
        if self.cpu_percent >= 80.0 {
            return Some(format!("CPU {:.0}%", self.cpu_percent));
        }
        if matches!(self.thermal, ThermalLevel::Serious | ThermalLevel::Critical) {
            return Some(self.thermal.label(lang).to_string());
        }
        None
    }
}

/// Deterministic `0..=100` system health score and alert summary.
pub fn compute_health(
    disk_avail: u64,
    disk_total: u64,
    cpu_pct: f64,
    mem_pct: f64,
    thermal: ThermalLevel,
    top_proc: Option<&ProcessEntry>,
) -> HealthState {
    let mut score: i32 = 100;
    let mut reasons_zh: Vec<String> = Vec::new();
    let mut reasons_en: Vec<String> = Vec::new();
    let mut alert = false;

    const GB: u64 = 1_000_000_000;
    if disk_total > 0 {
        let free_ratio = disk_avail as f64 / disk_total as f64;
        if disk_avail < 15 * GB || free_ratio < 0.05 {
            score -= 26;
            alert = true;
            let free = format_gb_compact(disk_avail);
            reasons_zh.push(format!("余量 {free}"));
            reasons_en.push(format!("Free {free}"));
        } else if disk_avail < 25 * GB || free_ratio < 0.08 {
            score -= 14;
            alert = true;
            let free = format_gb_compact(disk_avail);
            reasons_zh.push(format!("余量 {free}"));
            reasons_en.push(format!("Free {free}"));
        } else if free_ratio < 0.15 {
            score -= 5;
        }
    }

    if cpu_pct >= 80.0 {
        score -= 14;
        alert = true;
        if let Some(p) = top_proc.filter(|p| p.cpu_percent >= 50.0) {
            reasons_zh.push(format!("{} {:.0}%", p.name, p.cpu_percent));
            reasons_en.push(format!("{} {:.0}%", p.name, p.cpu_percent));
        } else {
            reasons_zh.push(format!("CPU {:.0}%", cpu_pct));
            reasons_en.push(format!("CPU {:.0}%", cpu_pct));
        }
    } else if cpu_pct >= 55.0 {
        score -= 6;
    }

    if let Some(p) = top_proc
        && p.cpu_percent >= 85.0
        && !alert
    {
        score -= 10;
        alert = true;
        reasons_zh.push(format!("{} {:.0}%", p.name, p.cpu_percent));
        reasons_en.push(format!("{} {:.0}%", p.name, p.cpu_percent));
    }

    if mem_pct >= 88.0 {
        score -= 12;
        alert = true;
        reasons_zh.push(format!("内存 {:.0}%", mem_pct));
        reasons_en.push(format!("RAM {:.0}%", mem_pct));
    } else if mem_pct >= 75.0 {
        score -= 5;
    }

    match thermal {
        ThermalLevel::Critical => {
            score -= 18;
            alert = true;
            if reasons_zh.is_empty() {
                reasons_zh.push("设备过热".into());
                reasons_en.push("Critical thermal".into());
            }
        }
        ThermalLevel::Serious => {
            score -= 10;
            alert = true;
            if reasons_zh.is_empty() {
                reasons_zh.push("温度偏高".into());
                reasons_en.push("High thermal".into());
            }
        }
        ThermalLevel::Fair => {
            score -= 3;
        }
        ThermalLevel::Nominal => {}
    }

    HealthState {
        score: score.clamp(0, 100) as u8,
        alert,
        alert_summary_zh: reasons_zh.join(" · "),
        alert_summary_en: reasons_en.join(" · "),
    }
}

/// Accept only physical Ethernet / Wi-Fi interfaces (`en*`) to avoid double-counting VPN tunnels.
pub fn is_physical_network_interface(name: &str) -> bool {
    if !name.starts_with("en") {
        return false;
    }
    let suffix = &name[2..];
    !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit())
}

pub fn format_uptime(secs: u64, lang: Lang) -> String {
    let total_mins = secs / 60;
    let days = total_mins / (60 * 24);
    let hours = (total_mins / 60) % 24;
    let mins = total_mins % 60;
    if days > 0 {
        if lang == Lang::Zh {
            format!("已运行 {days}天 {hours}时")
        } else {
            format!("Up {days}d {hours}h")
        }
    } else if hours > 0 {
        if lang == Lang::Zh {
            format!("已运行 {hours}时 {mins}分")
        } else {
            format!("Up {hours}h {mins}m")
        }
    } else if lang == Lang::Zh {
        format!("已运行 {mins}分")
    } else {
        format!("Up {mins}m")
    }
}

pub fn format_rate(bytes_per_sec: u64) -> String {
    const KB: f64 = 1000.0;
    const MB: f64 = 1_000_000.0;
    const GB: f64 = 1_000_000_000.0;
    let v = bytes_per_sec as f64;
    if v >= GB {
        format!("{:.1} GB/s", v / GB)
    } else if v >= MB {
        format!("{:.1} MB/s", v / MB)
    } else {
        format!("{:.0} KB/s", (v / KB).round())
    }
}

pub fn format_gb_compact(bytes: u64) -> String {
    let gb = bytes as f64 / 1_000_000_000.0;
    if gb >= 100.0 {
        format!("{gb:.0} GB")
    } else if gb >= 1.0 {
        format!("{gb:.1} GB")
    } else {
        let mb = bytes as f64 / 1_000_000.0;
        format!("{mb:.0} MB")
    }
}

pub fn format_gb_short(bytes: u64) -> String {
    let gb = bytes as f64 / 1_000_000_000.0;
    if gb >= 100.0 {
        format!("{gb:.0}G")
    } else if gb >= 1.0 {
        format!("{gb:.1}G")
    } else {
        let mb = bytes as f64 / 1_000_000.0;
        format!("{mb:.0}M")
    }
}

pub fn format_gb_one_decimal(bytes: u64) -> String {
    let gb = bytes as f64 / 1_000_000_000.0;
    format!("{gb:.1} GB")
}

/// Binary GiB formatting matching macOS memory reporting (e.g. `16 GB`, `10.2 GB`).
pub fn format_gib_compact(bytes: u64) -> String {
    let gib = bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    if gib >= 10.0 && (gib - gib.round()).abs() < 0.05 {
        format!("{:.0} GB", gib.round())
    } else if gib >= 1.0 {
        format!("{gib:.1} GB")
    } else {
        let mib = bytes as f64 / (1024.0 * 1024.0);
        format!("{mib:.0} MB")
    }
}

pub fn format_gib_one_decimal(bytes: u64) -> String {
    let gib = bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    format!("{gib:.1} GB")
}

pub fn format_rate_short(bytes_per_sec: u64) -> String {
    const KB: f64 = 1000.0;
    const MB: f64 = 1_000_000.0;
    const GB: f64 = 1_000_000_000.0;
    let v = bytes_per_sec as f64;
    if v >= GB {
        let g = v / GB;
        if g >= 9.95 {
            format!("{g:.0}G")
        } else {
            format!("{g:.1}G")
        }
    } else if v >= MB {
        let m = v / MB;
        if m >= 9.95 {
            format!("{m:.0}M")
        } else {
            format!("{m:.1}M")
        }
    } else {
        format!("{:.0}K", (v / KB).round().min(999.0))
    }
}

pub const MENUBAR_ICON_SLOT_W: f64 = 18.0;
pub const MENUBAR_ICON_GAP: f64 = 4.0;
pub const MENUBAR_SLOT_GAP: f64 = 5.0;
pub const MENUBAR_PAD_X: f64 = 4.0;
pub const MENUBAR_ICON_ONLY_W: f64 = 28.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MenuBarSlotSpec {
    pub bit: u8,
    pub width: f64,
    pub align_right: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuBarSlotText {
    pub top: String,
    pub bottom: String,
    pub accent_warn: bool,
    pub charging_bolt: bool,
}

/// Fixed worst-case slot widths so dynamic metric changes never jitter menu bar width.
pub fn menu_bar_slot_specs(metrics: MenuBarMetrics, has_battery: bool) -> Vec<MenuBarSlotSpec> {
    let mut out = Vec::with_capacity(7);
    if metrics.has(MenuBarMetrics::CPU) {
        out.push(MenuBarSlotSpec {
            bit: MenuBarMetrics::CPU,
            width: 36.0,
            align_right: false,
        });
    }
    if metrics.has(MenuBarMetrics::GPU) {
        out.push(MenuBarSlotSpec {
            bit: MenuBarMetrics::GPU,
            width: 31.0,
            align_right: false,
        });
    }
    if metrics.has(MenuBarMetrics::MEM) {
        out.push(MenuBarSlotSpec {
            bit: MenuBarMetrics::MEM,
            width: 34.0,
            align_right: false,
        });
    }
    if metrics.has(MenuBarMetrics::NET) {
        out.push(MenuBarSlotSpec {
            bit: MenuBarMetrics::NET,
            width: 34.0,
            align_right: true,
        });
    }
    if metrics.has(MenuBarMetrics::DISK) {
        out.push(MenuBarSlotSpec {
            bit: MenuBarMetrics::DISK,
            width: 38.0,
            align_right: false,
        });
    }
    if has_battery && metrics.has(MenuBarMetrics::BATTERY) {
        out.push(MenuBarSlotSpec {
            bit: MenuBarMetrics::BATTERY,
            width: 35.0,
            align_right: false,
        });
    }
    if metrics.has(MenuBarMetrics::TEMP) {
        out.push(MenuBarSlotSpec {
            bit: MenuBarMetrics::TEMP,
            width: 32.0,
            align_right: false,
        });
    }
    out
}

/// Whether the leading icon should render: always shown when all metric slots are off
/// so the status item remains visible and clickable.
pub fn menu_bar_shows_icon(metrics: MenuBarMetrics, has_battery: bool, show_icon: bool) -> bool {
    show_icon || menu_bar_slot_specs(metrics, has_battery).is_empty()
}

/// Strictly invariant strip width determined solely by enabled metrics, battery presence,
/// and whether the leading icon is shown.
pub fn menu_bar_strip_width(metrics: MenuBarMetrics, has_battery: bool, show_icon: bool) -> f64 {
    let specs = menu_bar_slot_specs(metrics, has_battery);
    if specs.is_empty() {
        return MENUBAR_ICON_ONLY_W;
    }
    let slots_w: f64 = specs.iter().map(|s| s.width).sum();
    let gaps_w = MENUBAR_SLOT_GAP * (specs.len() - 1) as f64;
    let leading_w = if show_icon {
        MENUBAR_ICON_SLOT_W + MENUBAR_ICON_GAP
    } else {
        0.0
    };
    (MENUBAR_PAD_X * 2.0 + leading_w + slots_w + gaps_w).ceil()
}

pub fn format_menu_bar_slot(bit: u8, sample: &MenuBarSample) -> MenuBarSlotText {
    match bit {
        MenuBarMetrics::CPU => {
            let bottom = sample
                .cpu_percent
                .map_or_else(|| "--%".into(), |v| format!("{:.0}%", v.clamp(0.0, 100.0)));
            let warn = sample.cpu_percent.is_some_and(|v| v >= 85.0);
            MenuBarSlotText {
                top: "CPU".into(),
                bottom,
                accent_warn: warn,
                charging_bolt: false,
            }
        }
        MenuBarMetrics::GPU => {
            let bottom = sample
                .gpu_percent
                .map_or_else(|| "--%".into(), |v| format!("{:.0}%", v.clamp(0.0, 100.0)));
            MenuBarSlotText {
                top: "GPU".into(),
                bottom,
                accent_warn: false,
                charging_bolt: false,
            }
        }
        MenuBarMetrics::MEM => {
            let bottom = sample
                .mem_percent
                .map_or_else(|| "--%".into(), |v| format!("{:.0}%", v.clamp(0.0, 100.0)));
            let warn = sample.mem_percent.is_some_and(|v| v >= 88.0);
            MenuBarSlotText {
                top: "MEM".into(),
                bottom,
                accent_warn: warn,
                charging_bolt: false,
            }
        }
        MenuBarMetrics::NET => {
            let top = sample
                .net_tx_per_sec
                .map_or_else(|| "--".into(), format_rate_short);
            let bottom = sample
                .net_rx_per_sec
                .map_or_else(|| "--".into(), format_rate_short);
            MenuBarSlotText {
                top,
                bottom,
                accent_warn: false,
                charging_bolt: false,
            }
        }
        MenuBarMetrics::DISK => {
            let bottom = sample
                .disk_free_bytes
                .map_or_else(|| "--".into(), format_gb_short);
            let warn = sample.disk_free_bytes.is_some_and(|b| b < 25_000_000_000);
            MenuBarSlotText {
                top: "SSD".into(),
                bottom,
                accent_warn: warn,
                charging_bolt: false,
            }
        }
        MenuBarMetrics::BATTERY => {
            if let Some(bat) = sample.battery.as_ref() {
                let top = format!("{}%", bat.percent);
                let charging_bolt = bat.external_power || bat.charging;
                let bottom = if bat.external_power {
                    bat.system_power_watts
                        .or(bat.watts)
                        .map_or_else(|| "AC".into(), |w| format!("{:.0}W", w.round()))
                } else {
                    bat.watts
                        .map_or_else(|| "BAT".into(), |w| format!("-{:.0}W", w.round()))
                };
                MenuBarSlotText {
                    top,
                    bottom,
                    accent_warn: !bat.external_power && bat.percent <= 15,
                    charging_bolt,
                }
            } else {
                MenuBarSlotText {
                    top: "BAT".into(),
                    bottom: "--".into(),
                    accent_warn: false,
                    charging_bolt: false,
                }
            }
        }
        MenuBarMetrics::TEMP => {
            let bottom = sample
                .temp_c
                .map_or_else(|| "--°".into(), |t| format!("{t:.0}°"));
            let warn = sample.temp_c.is_some_and(|t| t >= 85.0);
            MenuBarSlotText {
                top: "TMP".into(),
                bottom,
                accent_warn: warn,
                charging_bolt: false,
            }
        }
        _ => MenuBarSlotText {
            top: String::new(),
            bottom: String::new(),
            accent_warn: false,
            charging_bolt: false,
        },
    }
}

pub fn format_menu_bar_metrics(metrics: MenuBarMetrics, sample: &MenuBarSample) -> String {
    if metrics.is_empty() {
        return if sample.alert {
            "•".into()
        } else {
            String::new()
        };
    }
    let mut parts: Vec<String> = Vec::with_capacity(7);
    if metrics.has(MenuBarMetrics::CPU)
        && let Some(cpu) = sample.cpu_percent
    {
        parts.push(format!("C {:.0}%", cpu.clamp(0.0, 100.0)));
    }
    if metrics.has(MenuBarMetrics::GPU)
        && let Some(gpu) = sample.gpu_percent
    {
        parts.push(format!("G {:.0}%", gpu.clamp(0.0, 100.0)));
    }
    if metrics.has(MenuBarMetrics::MEM)
        && let Some(mem) = sample.mem_percent
    {
        parts.push(format!("M {:.0}%", mem.clamp(0.0, 100.0)));
    }
    if metrics.has(MenuBarMetrics::NET)
        && let (Some(rx), Some(tx)) = (sample.net_rx_per_sec, sample.net_tx_per_sec)
    {
        parts.push(format!(
            "↓{} ↑{}",
            format_rate_short(rx),
            format_rate_short(tx)
        ));
    }
    if metrics.has(MenuBarMetrics::DISK)
        && let Some(free) = sample.disk_free_bytes
    {
        parts.push(format_gb_short(free));
    }
    if metrics.has(MenuBarMetrics::BATTERY)
        && let Some(bat) = sample.battery.as_ref()
    {
        let power = if bat.external_power {
            bat.system_power_watts
                .or(bat.watts)
                .map(|w| format!(" {w:.1}W"))
        } else {
            bat.watts.map(|w| format!(" -{w:.1}W"))
        };
        parts.push(format!("{}%{}", bat.percent, power.unwrap_or_default()));
    }
    if metrics.has(MenuBarMetrics::TEMP)
        && let Some(t) = sample.temp_c
    {
        parts.push(format!("{t:.0}°"));
    }
    let mut joined = parts.join(" ");
    if sample.alert && !joined.is_empty() {
        joined.push_str(" •");
    } else if sample.alert {
        joined.push('•');
    }
    joined
}

/// Extract the outermost `.app` bundle path enclosing an executable path.
/// e.g. `/Applications/Google Chrome.app/Contents/Frameworks/.../Helper` -> `/Applications/Google Chrome.app`.
pub fn enclosing_app_bundle(exe_path: &std::path::Path) -> Option<std::path::PathBuf> {
    let mut cur = std::path::PathBuf::new();
    let mut found: Option<std::path::PathBuf> = None;
    for comp in exe_path.components() {
        cur.push(comp.as_os_str());
        if let std::path::Component::Normal(name) = comp {
            let s = name.to_string_lossy();
            if s.len() > 4 && s.ends_with(".app") {
                found = Some(cur.clone());
                break;
            }
        }
    }
    found
}

/// Display name for a `.app` bundle path (`Google Chrome.app` -> `Google Chrome`).
pub fn app_bundle_display_name(bundle_path: &std::path::Path) -> String {
    bundle_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .map(|n| n.strip_suffix(".app").unwrap_or(&n).to_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "App".to_owned())
}

/// Conservative safety lock preventing users from accidentally killing critical macOS daemons.
pub fn is_protected_system_process(pid: i32, exe_path: &str, name: &str) -> bool {
    if pid <= 1 {
        return true;
    }
    let low_name = name.to_ascii_lowercase();
    const CRITICAL_NAMES: &[&str] = &[
        "kernel_task",
        "launchd",
        "windowserver",
        "loginwindow",
        "opendirectoryd",
        "coreaudiod",
        "distnoted",
        "cfprefsd",
        "runningboardd",
        "tccd",
        "trustd",
        "securityd",
        "diskarbitrationd",
        "mds",
        "mds_stores",
        "dock",
        "finder",
        "systemuiserver",
        "controlcenter",
        "notificationcenter",
        "powerd",
        "watchdogd",
        "syslogd",
        "configd",
        "usermanagerd",
        "bluetoothd",
        "airportd",
    ];
    if CRITICAL_NAMES.iter().any(|&c| low_name == c) {
        return true;
    }
    if exe_path.starts_with("/System/Library/CoreServices/WindowServer")
        || exe_path.starts_with("/System/Library/CoreServices/loginwindow.app")
        || exe_path.starts_with("/System/Library/CoreServices/Dock.app")
        || exe_path.starts_with("/System/Library/CoreServices/Finder.app")
        || exe_path.starts_with("/System/Library/CoreServices/ControlCenter.app")
        || exe_path.starts_with("/System/Library/CoreServices/SystemUIServer.app")
        || exe_path.starts_with("/sbin/launchd")
    {
        return true;
    }
    false
}

fn split_lsof_endpoint(endpoint: &str) -> Option<(String, u16)> {
    // Exclude active outbound/connected endpoints (e.g. `192.168.1.2:5000->1.1.1.1:443`).
    if endpoint.contains("->") {
        return None;
    }
    let (host, port_str) = endpoint.rsplit_once(':')?;
    if port_str == "*" || port_str.is_empty() {
        return None;
    }
    let port = port_str.parse::<u16>().ok()?;
    if port == 0 {
        return None;
    }
    let clean_host = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_owned();
    let bind = if clean_host.is_empty() {
        "*".to_owned()
    } else {
        clean_host
    };
    Some((bind, port))
}

/// Parse `lsof -nP -F pcnPtTn` output into deduplicated listening TCP/UDP socket entries.
/// Identical `(pid, proto, port, bind_addr)` across IPv4 and IPv6 are merged as `"IPv4/IPv6"`.
pub fn parse_lsof_ports(output: &str, default_proto: &str) -> Vec<PortEntry> {
    let mut entries: Vec<PortEntry> = Vec::new();
    let mut cur_pid: Option<i32> = None;
    let mut cur_cmd = String::new();
    let mut cur_proto = default_proto.to_ascii_uppercase();
    let mut cur_ip = String::new();
    let mut cur_endpoint = String::new();
    let mut cur_state = String::new();

    let flush = |entries: &mut Vec<PortEntry>,
                 pid: Option<i32>,
                 cmd: &str,
                 proto: &str,
                 ip: &str,
                 endpoint: &str,
                 state: &str| {
        let Some(pid) = pid.filter(|&p| p > 0) else {
            return;
        };
        if endpoint.is_empty() {
            return;
        }
        let proto_up = proto.to_ascii_uppercase();
        if proto_up == "TCP" && !state.is_empty() && state != "LISTEN" {
            return;
        }
        let Some((bind_addr, port)) = split_lsof_endpoint(endpoint) else {
            return;
        };
        let ip_norm = if ip.is_empty() {
            if bind_addr.contains(':') {
                "IPv6"
            } else {
                "IPv4"
            }
        } else {
            ip
        };
        if let Some(existing) = entries.iter_mut().find(|e| {
            e.pid == pid && e.proto == proto_up && e.port == port && e.bind_addr == bind_addr
        }) {
            if !existing.ip_version.contains(ip_norm) {
                existing.ip_version = "IPv4/IPv6".to_owned();
            }
            return;
        }
        let p_name = if cmd.is_empty() {
            format!("PID {pid}")
        } else {
            cmd.to_owned()
        };
        entries.push(PortEntry {
            pid,
            start_us: 0,
            process_name: p_name.clone(),
            group_name: p_name,
            localized_name: None,
            bundle_path: None,
            proto: proto_up,
            ip_version: ip_norm.to_owned(),
            bind_addr,
            port,
            lock_reason: None,
        });
    };

    for raw_line in output.lines() {
        let Some((tag, val)) = raw_line.split_at_checked(1) else {
            continue;
        };
        match tag {
            "p" => {
                flush(
                    &mut entries,
                    cur_pid,
                    &cur_cmd,
                    &cur_proto,
                    &cur_ip,
                    &cur_endpoint,
                    &cur_state,
                );
                cur_pid = val.trim().parse::<i32>().ok();
                cur_cmd.clear();
                cur_proto = default_proto.to_ascii_uppercase();
                cur_ip.clear();
                cur_endpoint.clear();
                cur_state.clear();
            }
            "c" => {
                cur_cmd = val.to_owned();
            }
            "f" => {
                flush(
                    &mut entries,
                    cur_pid,
                    &cur_cmd,
                    &cur_proto,
                    &cur_ip,
                    &cur_endpoint,
                    &cur_state,
                );
                cur_proto = default_proto.to_ascii_uppercase();
                cur_ip.clear();
                cur_endpoint.clear();
                cur_state.clear();
            }
            "t" => {
                cur_ip = val.to_owned();
            }
            "P" => {
                cur_proto = val.to_ascii_uppercase();
            }
            "n" => {
                cur_endpoint = val.to_owned();
            }
            "T" => {
                if let Some(st) = val.strip_prefix("ST=") {
                    cur_state = st.to_owned();
                }
            }
            _ => {}
        }
    }
    flush(
        &mut entries,
        cur_pid,
        &cur_cmd,
        &cur_proto,
        &cur_ip,
        &cur_endpoint,
        &cur_state,
    );
    entries
}

/// Group processes by enclosing `.app` bundle (or daemon/CLI executable) and attach port badges.
pub fn aggregate_process_groups(
    procs: Vec<ProcessDetail>,
    ports: &[PortEntry],
) -> Vec<AppProcessGroup> {
    use std::collections::{BTreeSet, HashMap};

    let mut ports_by_pid: HashMap<(i32, u64), Vec<u16>> = HashMap::new();
    for entry in ports {
        if entry.start_us == 0 {
            continue;
        }
        ports_by_pid
            .entry((entry.pid, entry.start_us))
            .or_default()
            .push(entry.port);
    }

    let mut buckets: HashMap<String, Vec<ProcessDetail>> = HashMap::new();
    for proc_item in procs {
        let key = if proc_item.bundle_path.is_some() {
            proc_item.group_key.clone()
        } else {
            format!("pid:{}:{}", proc_item.pid, proc_item.start_us)
        };
        buckets.entry(key).or_default().push(proc_item);
    }

    let mut groups: Vec<AppProcessGroup> = Vec::with_capacity(buckets.len());
    for (key, mut children) in buckets {
        children.sort_by(|a, b| {
            b.cpu_percent
                .total_cmp(&a.cpu_percent)
                .then_with(|| b.resident_bytes.cmp(&a.resident_bytes))
                .then_with(|| a.pid.cmp(&b.pid))
        });
        let primary = &children[0];
        let name = primary.group_name.clone();
        let bundle_path = primary.bundle_path.clone();
        // Prefer the main app binary (lowest ppid or exe matching bundle root) as primary PID.
        let root_proc = children
            .iter()
            .find(|c| {
                c.bundle_path.as_deref().is_some_and(|bp| {
                    c.exe_path.starts_with(bp) && c.exe_path.contains("/Contents/MacOS/")
                })
            })
            .unwrap_or(primary);
        let localized_name = root_proc
            .localized_name
            .clone()
            .or_else(|| primary.localized_name.clone());
        let primary_pid = root_proc.pid;
        let primary_start_us = root_proc.start_us;
        let process_count = children.len();
        let cpu_percent: f64 = children.iter().map(|c| c.cpu_percent).sum();
        let resident_bytes: u64 = children
            .iter()
            .fold(0u64, |acc, c| acc.saturating_add(c.resident_bytes));
        let disk_read_bps: u64 = children
            .iter()
            .fold(0u64, |acc, c| acc.saturating_add(c.disk_read_bps));
        let disk_write_bps: u64 = children
            .iter()
            .fold(0u64, |acc, c| acc.saturating_add(c.disk_write_bps));
        let thread_count: u32 = children
            .iter()
            .fold(0u32, |acc, c| acc.saturating_add(c.thread_count));

        let mut port_set = BTreeSet::new();
        for c in &children {
            if let Some(ps) = ports_by_pid.get(&(c.pid, c.start_us)) {
                port_set.extend(ps.iter().copied());
            }
        }
        let listening_ports: Vec<u16> = port_set.into_iter().collect();

        let lock_reason = if children
            .iter()
            .any(|c| c.lock_reason == Some(ProcessLockReason::SelfProcess))
        {
            Some(ProcessLockReason::SelfProcess)
        } else if children
            .iter()
            .all(|c| c.lock_reason == Some(ProcessLockReason::SystemProcess))
        {
            Some(ProcessLockReason::SystemProcess)
        } else if children
            .iter()
            .all(|c| c.lock_reason == Some(ProcessLockReason::OtherUser))
        {
            Some(ProcessLockReason::OtherUser)
        } else if children.iter().all(|c| c.lock_reason.is_some()) {
            Some(ProcessLockReason::SystemProcess)
        } else {
            None
        };

        groups.push(AppProcessGroup {
            key,
            name,
            localized_name,
            bundle_path,
            primary_pid,
            primary_start_us,
            process_count,
            cpu_percent,
            resident_bytes,
            disk_read_bps,
            disk_write_bps,
            thread_count,
            listening_ports,
            lock_reason,
            children,
        });
    }
    groups
}

/// Match outcome for a software group under the Monitor search bar.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GroupMatch {
    pub matched: bool,
    pub matched_child: bool,
    pub matched_ports: Vec<u16>,
    pub matched_child_pids: Vec<i32>,
}

fn is_port_token(tok: &str) -> Option<&str> {
    let stripped = tok.strip_prefix(':').unwrap_or(tok);
    (!stripped.is_empty() && stripped.bytes().all(|b| b.is_ascii_digit())).then_some(stripped)
}

/// Multi-token live search across app name (raw + localized macOS name), bundle path,
/// child process names / exe paths / PIDs, and listening ports (`8080` or `:8080`).
pub fn group_matches_query(g: &AppProcessGroup, raw_query: &str) -> GroupMatch {
    let tokens: Vec<String> = raw_query
        .split_whitespace()
        .map(str::to_ascii_lowercase)
        .collect();
    if tokens.is_empty() {
        return GroupMatch {
            matched: true,
            ..GroupMatch::default()
        };
    }

    let g_name = g.name.to_lowercase();
    let g_loc = g
        .localized_name
        .as_deref()
        .unwrap_or_default()
        .to_lowercase();
    let g_bundle = g.bundle_path.as_deref().unwrap_or_default().to_lowercase();

    let mut matched_ports: Vec<u16> = Vec::new();
    let mut matched_child_pids: Vec<i32> = Vec::new();
    let mut matched_child = false;

    for tok in &tokens {
        let port_digits = is_port_token(tok);
        let hit_app = g_name.contains(tok.as_str())
            || (!g_loc.is_empty() && g_loc.contains(tok.as_str()))
            || (!g_bundle.is_empty() && g_bundle.contains(tok.as_str()));

        let mut hit_port = false;
        if let Some(digits) = port_digits {
            for &port in &g.listening_ports {
                if port.to_string().contains(digits) {
                    hit_port = true;
                    if !matched_ports.contains(&port) {
                        matched_ports.push(port);
                    }
                }
            }
        }

        let mut hit_child_any = false;
        for c in &g.children {
            let pid_s = c.pid.to_string();
            let c_name = c.name.to_lowercase();
            let c_exe = c.exe_path.to_lowercase();
            let is_direct_match = c_name.contains(tok.as_str())
                || c_exe.contains(tok.as_str())
                || port_digits.is_some_and(|d| pid_s.contains(d));
            if is_direct_match {
                hit_child_any = true;
                if !matched_child_pids.contains(&c.pid) {
                    matched_child_pids.push(c.pid);
                }
            }
        }

        if !hit_app && !hit_port && !hit_child_any {
            return GroupMatch::default();
        }
        if hit_child_any && !hit_app {
            matched_child = true;
        }
    }

    GroupMatch {
        matched: true,
        matched_child,
        matched_ports,
        matched_child_pids,
    }
}

/// Multi-token live search across port (`8080` or `:8080`), process name, app name
/// (raw + localized), bundle path, bind address, protocol, IP version, and PID.
pub fn port_matches_query(p: &PortEntry, raw_query: &str) -> bool {
    let tokens: Vec<String> = raw_query
        .split_whitespace()
        .map(str::to_lowercase)
        .collect();
    if tokens.is_empty() {
        return true;
    }
    let port_s = p.port.to_string();
    let pid_s = p.pid.to_string();
    let proc_low = p.process_name.to_lowercase();
    let group_low = p.group_name.to_lowercase();
    let loc_low = p
        .localized_name
        .as_deref()
        .unwrap_or_default()
        .to_lowercase();
    let bundle_low = p.bundle_path.as_deref().unwrap_or_default().to_lowercase();
    let bind_low = p.bind_addr.to_lowercase();
    let proto_low = p.proto.to_lowercase();
    let ip_low = p.ip_version.to_lowercase();

    tokens.iter().all(|tok| {
        if let Some(digits) = is_port_token(tok)
            && (port_s.contains(digits) || pid_s.contains(digits))
        {
            return true;
        }
        proc_low.contains(tok.as_str())
            || group_low.contains(tok.as_str())
            || (!loc_low.is_empty() && loc_low.contains(tok.as_str()))
            || (!bundle_low.is_empty() && bundle_low.contains(tok.as_str()))
            || bind_low.contains(tok.as_str())
            || proto_low.contains(tok.as_str())
            || ip_low.contains(tok.as_str())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn physical_network_filter_deduplicates_vpn_and_virtual_links() {
        assert!(is_physical_network_interface("en0"));
        assert!(is_physical_network_interface("en12"));
        for virtual_if in [
            "lo0", "utun0", "utun4", "ipsec0", "ppp0", "awdl0", "llw0", "bridge0", "ap1", "anpi0",
            "en", "enx0",
        ] {
            assert!(
                !is_physical_network_interface(virtual_if),
                "{virtual_if} should be excluded"
            );
        }
    }

    #[test]
    fn health_scoring_flags_low_disk_high_cpu_and_hot_process() {
        let ok = compute_health(
            186_400_000_000,
            994_000_000_000,
            24.0,
            58.0,
            ThermalLevel::Nominal,
            None,
        );
        assert!(!ok.alert);
        assert!(ok.score >= 90);

        let hot = ProcessEntry {
            pid: 42,
            name: "rust-analyzer".into(),
            cpu_percent: 91.4,
            resident_bytes: 4_800_000_000,
        };
        let bad = compute_health(
            18_400_000_000,
            994_000_000_000,
            89.0,
            84.0,
            ThermalLevel::Serious,
            Some(&hot),
        );
        assert!(bad.alert);
        assert!(bad.score < 70);
        assert!(bad.summary(Lang::Zh).contains("rust-analyzer"));
        assert!(bad.summary(Lang::En).contains("18.4 GB"));
    }

    #[test]
    fn formatting_helpers_stay_compact_and_bilingual() {
        assert_eq!(
            format_uptime(4 * 86_400 + 12 * 3_600, Lang::Zh),
            "已运行 4天 12时"
        );
        assert_eq!(
            format_uptime(4 * 86_400 + 12 * 3_600, Lang::En),
            "Up 4d 12h"
        );
        assert_eq!(
            format_uptime(6 * 3_600 + 25 * 60, Lang::Zh),
            "已运行 6时 25分"
        );
        assert_eq!(format_uptime(6 * 3_600 + 25 * 60, Lang::En), "Up 6h 25m");
        assert_eq!(format_rate(2_400_000), "2.4 MB/s");
        assert_eq!(format_rate(180_000), "180 KB/s");
        assert_eq!(format_rate(0), "0 KB/s");
        assert_eq!(format_gb_compact(186_400_000_000), "186 GB");
        assert_eq!(format_gb_compact(18_400_000_000), "18.4 GB");
        assert_eq!(format_gib_compact(16 * 1024 * 1024 * 1024), "16 GB");
        assert_eq!(format_gib_one_decimal(10_737_418_240), "10.0 GB");

        let sample = MenuBarSample {
            cpu_percent: Some(24.0),
            gpu_percent: Some(7.0),
            mem_percent: Some(72.0),
            net_rx_per_sec: Some(1_200_000),
            net_tx_per_sec: Some(45_000),
            disk_free_bytes: Some(186_400_000_000),
            battery: Some(BatteryInfo {
                percent: 80,
                external_power: true,
                charging: false,
                health_percent: Some(81),
                cycle_count: Some(265),
                watts: None,
                adapter_watts: Some(65),
                system_power_watts: Some(13.2),
                minutes_remaining: None,
                minutes_to_full: None,
            }),
            temp_c: Some(51.4),
            alert: false,
        };
        assert_eq!(
            format_menu_bar_metrics(MenuBarMetrics::from_raw(MenuBarMetrics::NONE), &sample),
            ""
        );
        assert_eq!(
            format_menu_bar_metrics(
                MenuBarMetrics::from_raw(MenuBarMetrics::NONE),
                &MenuBarSample {
                    alert: true,
                    ..sample.clone()
                }
            ),
            "•"
        );
        assert_eq!(
            format_menu_bar_metrics(MenuBarMetrics::from_raw(MenuBarMetrics::DISK), &sample),
            "186G"
        );
        assert_eq!(
            format_menu_bar_metrics(
                MenuBarMetrics::from_raw(
                    MenuBarMetrics::CPU | MenuBarMetrics::GPU | MenuBarMetrics::BATTERY
                ),
                &sample
            ),
            "C 24% G 7% 80% 13.2W"
        );
        assert_eq!(
            format_menu_bar_metrics(MenuBarMetrics::from_raw(MenuBarMetrics::NET), &sample),
            "↓1.2M ↑45K"
        );
        let toggled = MenuBarMetrics::from_raw(MenuBarMetrics::DISK)
            .toggle(MenuBarMetrics::CPU)
            .toggle(MenuBarMetrics::DISK);
        assert!(toggled.has(MenuBarMetrics::CPU) && !toggled.has(MenuBarMetrics::DISK));
        assert_eq!(
            MenuBarMetrics::from_legacy_style(1),
            MenuBarMetrics::from_raw(MenuBarMetrics::NONE)
        );
        assert_eq!(
            MenuBarMetrics::from_legacy_style(2),
            MenuBarMetrics::from_raw(
                MenuBarMetrics::CPU | MenuBarMetrics::MEM | MenuBarMetrics::DISK
            )
        );
    }

    #[test]
    fn fixed_width_slots_never_jitter_across_values_or_alerts() {
        let all = MenuBarMetrics::from_raw(MenuBarMetrics::ALL_MASK);
        let w_with_bat = menu_bar_strip_width(all, true, true);
        let w_no_icon = menu_bar_strip_width(all, true, false);
        let w_no_bat = menu_bar_strip_width(all, false, true);
        assert!(w_with_bat > w_no_bat);
        assert_eq!(
            w_with_bat - w_no_icon,
            MENUBAR_ICON_SLOT_W + MENUBAR_ICON_GAP
        );
        assert_eq!(
            menu_bar_strip_width(MenuBarMetrics::from_raw(MenuBarMetrics::NONE), true, true),
            MENUBAR_ICON_ONLY_W
        );
        assert_eq!(
            menu_bar_strip_width(MenuBarMetrics::from_raw(MenuBarMetrics::NONE), true, false),
            MENUBAR_ICON_ONLY_W
        );
        assert!(menu_bar_shows_icon(
            MenuBarMetrics::from_raw(MenuBarMetrics::NONE),
            true,
            false
        ));
        assert_eq!(
            menu_bar_strip_width(
                MenuBarMetrics::from_raw(MenuBarMetrics::BATTERY),
                false,
                false
            ),
            MENUBAR_ICON_ONLY_W
        );
        assert!(menu_bar_shows_icon(
            MenuBarMetrics::from_raw(MenuBarMetrics::BATTERY),
            false,
            false
        ));
        assert!(!menu_bar_shows_icon(all, true, false));

        let low = MenuBarSample {
            cpu_percent: Some(0.0),
            gpu_percent: Some(0.0),
            mem_percent: Some(5.0),
            net_rx_per_sec: Some(0),
            net_tx_per_sec: Some(0),
            disk_free_bytes: Some(9_000_000_000),
            battery: Some(BatteryInfo {
                percent: 12,
                external_power: false,
                charging: false,
                health_percent: Some(82),
                cycle_count: Some(265),
                watts: Some(8.4),
                adapter_watts: None,
                system_power_watts: None,
                minutes_remaining: Some(60),
                minutes_to_full: None,
            }),
            temp_c: Some(36.0),
            alert: false,
        };
        let high = MenuBarSample {
            cpu_percent: Some(100.0),
            gpu_percent: Some(100.0),
            mem_percent: Some(99.0),
            net_rx_per_sec: Some(999_000_000),
            net_tx_per_sec: Some(450_000_000),
            disk_free_bytes: Some(494_000_000_000),
            battery: Some(BatteryInfo {
                percent: 100,
                external_power: true,
                charging: false,
                health_percent: Some(82),
                cycle_count: Some(265),
                watts: None,
                adapter_watts: Some(65),
                system_power_watts: Some(42.8),
                minutes_remaining: None,
                minutes_to_full: None,
            }),
            temp_c: Some(96.0),
            alert: true,
        };
        // Width depends strictly on enabled metrics, never on live values or alert state.
        assert_eq!(menu_bar_strip_width(all, true, true), w_with_bat);
        assert_eq!(menu_bar_strip_width(all, true, false), w_no_icon);

        assert_eq!(format_menu_bar_slot(MenuBarMetrics::CPU, &low).top, "CPU");
        assert_eq!(format_menu_bar_slot(MenuBarMetrics::CPU, &low).bottom, "0%");
        assert!(format_menu_bar_slot(MenuBarMetrics::CPU, &high).accent_warn);
        assert_eq!(format_menu_bar_slot(MenuBarMetrics::NET, &high).top, "450M");
        assert_eq!(
            format_menu_bar_slot(MenuBarMetrics::NET, &high).bottom,
            "999M"
        );
        assert_eq!(format_rate_short(1_840_000), "1.8M");
        assert_eq!(format_rate_short(12_300_000), "12M");
        assert_eq!(format_rate_short(9_960_000_000), "10G");
        assert_eq!(
            format_menu_bar_slot(MenuBarMetrics::DISK, &low).bottom,
            "9.0G"
        );
        assert!(format_menu_bar_slot(MenuBarMetrics::DISK, &low).accent_warn);
        let bat_low = format_menu_bar_slot(MenuBarMetrics::BATTERY, &low);
        assert_eq!(bat_low.top, "12%");
        assert_eq!(bat_low.bottom, "-8W");
        assert!(bat_low.accent_warn);
        assert!(!bat_low.charging_bolt);
        let bat_ac = format_menu_bar_slot(MenuBarMetrics::BATTERY, &high);
        assert_eq!(bat_ac.top, "100%");
        assert_eq!(bat_ac.bottom, "43W");
        assert!(!bat_ac.accent_warn);
        assert!(bat_ac.charging_bolt);
        assert_eq!(
            format_menu_bar_slot(MenuBarMetrics::TEMP, &MenuBarSample::default()).bottom,
            "--°"
        );
    }

    #[test]
    fn enclosing_app_bundle_and_protection_guards_work() {
        use std::path::Path;
        assert_eq!(
            enclosing_app_bundle(Path::new(
                "/Applications/Google Chrome.app/Contents/Frameworks/Google Chrome Framework.framework/Versions/130/Helpers/Google Chrome Helper (Renderer).app/Contents/MacOS/Google Chrome Helper (Renderer)"
            )),
            Some(std::path::PathBuf::from("/Applications/Google Chrome.app"))
        );
        assert_eq!(
            app_bundle_display_name(Path::new("/Applications/Google Chrome.app")),
            "Google Chrome"
        );
        assert_eq!(enclosing_app_bundle(Path::new("/usr/bin/python3")), None);
        assert!(is_protected_system_process(1, "/sbin/launchd", "launchd"));
        assert!(is_protected_system_process(
            180,
            "/System/Library/CoreServices/WindowServer",
            "WindowServer"
        ));
        assert!(is_protected_system_process(
            512,
            "/System/Library/CoreServices/Finder.app/Contents/MacOS/Finder",
            "Finder"
        ));
        assert!(!is_protected_system_process(
            4300,
            "/Applications/Visual Studio Code.app/Contents/MacOS/Electron",
            "Code"
        ));
    }

    #[test]
    fn parse_lsof_ports_dedups_and_filters_bound_sockets() {
        let tcp = "\
p675
crapportd
f11
tIPv4
PTCP
n*:62173
TST=LISTEN
f12
tIPv6
PTCP
n*:62173
TST=LISTEN
f13
tIPv4
PTCP
n127.0.0.1:8080
TST=LISTEN
f14
tIPv4
PTCP
n127.0.0.1:8080
TST=ESTABLISHED
";
        let tcp_ports = parse_lsof_ports(tcp, "TCP");
        assert_eq!(tcp_ports.len(), 2);
        assert_eq!(tcp_ports[0].port, 62173);
        assert_eq!(tcp_ports[0].ip_version, "IPv4/IPv6");
        assert_eq!(tcp_ports[1].port, 8080);
        assert_eq!(tcp_ports[1].bind_addr, "127.0.0.1");

        let udp = "\
p709
csharingd
f4
tIPv4
PUDP
n*:*
f11
tIPv6
PUDP
n*:63748
f12
tIPv4
PUDP
n192.168.1.5:5353->8.8.8.8:53
";
        let udp_ports = parse_lsof_ports(udp, "UDP");
        assert_eq!(udp_ports.len(), 1);
        assert_eq!(udp_ports[0].port, 63748);
        assert_eq!(udp_ports[0].proto, "UDP");
    }

    #[test]
    fn aggregate_process_groups_rolls_up_helpers_and_ports() {
        let procs = vec![
            ProcessDetail {
                pid: 100,
                ppid: 1,
                uid: 501,
                start_us: 1000,
                name: "Google Chrome".into(),
                exe_path: "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".into(),
                bundle_path: Some("/Applications/Google Chrome.app".into()),
                group_key: "/Applications/Google Chrome.app".into(),
                group_name: "Google Chrome".into(),
                localized_name: None,
                cpu_percent: 12.5,
                resident_bytes: 600_000_000,
                disk_read_bps: 1000,
                disk_write_bps: 200,
                thread_count: 20,
                lock_reason: None,
            },
            ProcessDetail {
                pid: 101,
                ppid: 100,
                uid: 501,
                start_us: 1002,
                name: "Google Chrome Helper".into(),
                exe_path: "/Applications/Google Chrome.app/Contents/Frameworks/Helper".into(),
                bundle_path: Some("/Applications/Google Chrome.app".into()),
                group_key: "/Applications/Google Chrome.app".into(),
                group_name: "Google Chrome".into(),
                localized_name: None,
                cpu_percent: 34.0,
                resident_bytes: 1_200_000_000,
                disk_read_bps: 500,
                disk_write_bps: 800,
                thread_count: 15,
                lock_reason: None,
            },
            ProcessDetail {
                pid: 180,
                ppid: 1,
                uid: 88,
                start_us: 50,
                name: "WindowServer".into(),
                exe_path: "/System/Library/CoreServices/WindowServer".into(),
                bundle_path: None,
                group_key: "/System/Library/CoreServices/WindowServer".into(),
                group_name: "WindowServer".into(),
                localized_name: None,
                cpu_percent: 8.0,
                resident_bytes: 400_000_000,
                disk_read_bps: 0,
                disk_write_bps: 0,
                thread_count: 10,
                lock_reason: Some(ProcessLockReason::SystemProcess),
            },
        ];
        let ports = vec![PortEntry {
            pid: 101,
            start_us: 1002,
            process_name: "Google Chrome Helper".into(),
            group_name: "Google Chrome".into(),
            localized_name: None,
            bundle_path: Some("/Applications/Google Chrome.app".into()),
            proto: "TCP".into(),
            ip_version: "IPv4".into(),
            bind_addr: "127.0.0.1".into(),
            port: 9222,
            lock_reason: None,
        }];
        let mut a = procs[1].clone();
        a.bundle_path = None;
        let mut b = a.clone();
        b.pid += 1;
        a.start_us += 1;
        let independent = aggregate_process_groups(vec![a, b], &ports);
        assert_eq!(independent.len(), 2);
        assert!(independent.iter().all(|g| g.listening_ports.is_empty()));
        let groups = aggregate_process_groups(procs, &ports);
        let chrome = groups.iter().find(|g| g.name == "Google Chrome").unwrap();
        assert_eq!(chrome.primary_pid, 100);
        assert_eq!(chrome.process_count, 2);
        assert!((chrome.cpu_percent - 46.5).abs() < 0.01);
        assert_eq!(chrome.resident_bytes, 1_800_000_000);
        assert_eq!(chrome.disk_read_bps, 1500);
        assert_eq!(chrome.disk_write_bps, 1000);
        assert_eq!(chrome.thread_count, 35);
        assert_eq!(chrome.listening_ports, vec![9222]);
        assert!(chrome.lock_reason.is_none());

        let ws = groups.iter().find(|g| g.name == "WindowServer").unwrap();
        assert_eq!(ws.lock_reason, Some(ProcessLockReason::SystemProcess));
    }

    #[test]
    fn monitor_search_matches_ports_localized_names_children_and_multi_tokens() {
        let wechat = AppProcessGroup {
            key: "/Applications/WeChat.app".into(),
            name: "WeChat".into(),
            localized_name: Some("微信".into()),
            bundle_path: Some("/Applications/WeChat.app".into()),
            primary_pid: 1168,
            primary_start_us: 100,
            process_count: 2,
            cpu_percent: 4.5,
            resident_bytes: 500_000_000,
            disk_read_bps: 0,
            disk_write_bps: 0,
            thread_count: 20,
            listening_ports: vec![14013, 14016, 14019],
            lock_reason: None,
            children: vec![
                ProcessDetail {
                    pid: 1168,
                    ppid: 1,
                    uid: 501,
                    start_us: 100,
                    name: "WeChat".into(),
                    exe_path: "/Applications/WeChat.app/Contents/MacOS/WeChat".into(),
                    bundle_path: Some("/Applications/WeChat.app".into()),
                    group_key: "/Applications/WeChat.app".into(),
                    group_name: "WeChat".into(),
                    localized_name: Some("微信".into()),
                    cpu_percent: 3.0,
                    resident_bytes: 350_000_000,
                    disk_read_bps: 0,
                    disk_write_bps: 0,
                    thread_count: 14,
                    lock_reason: None,
                },
                ProcessDetail {
                    pid: 1200,
                    ppid: 1168,
                    uid: 501,
                    start_us: 101,
                    name: "WeChatAppEx Helper".into(),
                    exe_path: "/Applications/WeChat.app/Contents/Frameworks/Helper".into(),
                    bundle_path: Some("/Applications/WeChat.app".into()),
                    group_key: "/Applications/WeChat.app".into(),
                    group_name: "WeChat".into(),
                    localized_name: Some("微信".into()),
                    cpu_percent: 1.5,
                    resident_bytes: 150_000_000,
                    disk_read_bps: 0,
                    disk_write_bps: 0,
                    thread_count: 6,
                    lock_reason: None,
                },
            ],
        };

        assert!(group_matches_query(&wechat, "").matched);
        assert!(group_matches_query(&wechat, "微信").matched);
        assert!(group_matches_query(&wechat, "WeChat").matched);
        let port_hit = group_matches_query(&wechat, ":14019");
        assert!(port_hit.matched);
        assert_eq!(port_hit.matched_ports, vec![14019]);

        let multi_hit = group_matches_query(&wechat, "微信 14016");
        assert!(multi_hit.matched);
        assert_eq!(multi_hit.matched_ports, vec![14016]);

        let child_hit = group_matches_query(&wechat, "Helper");
        assert!(child_hit.matched);
        assert!(child_hit.matched_child);
        assert_eq!(child_hit.matched_child_pids, vec![1200]);

        let pid_hit = group_matches_query(&wechat, "1200");
        assert!(pid_hit.matched);
        assert!(pid_hit.matched_child);
        assert_eq!(pid_hit.matched_child_pids, vec![1200]);

        assert!(!group_matches_query(&wechat, ":9999").matched);

        let entry = PortEntry {
            pid: 1168,
            start_us: 100,
            process_name: "WeChat".into(),
            group_name: "WeChat".into(),
            localized_name: Some("微信".into()),
            bundle_path: Some("/Applications/WeChat.app".into()),
            proto: "TCP".into(),
            ip_version: "IPv4".into(),
            bind_addr: "127.0.0.1".into(),
            port: 14019,
            lock_reason: None,
        };
        assert!(port_matches_query(&entry, "14019"));
        assert!(port_matches_query(&entry, ":14019"));
        assert!(port_matches_query(&entry, "微信"));
        assert!(port_matches_query(&entry, "tcp 127.0.0.1"));
        assert!(port_matches_query(&entry, "1168"));
        assert!(!port_matches_query(&entry, "udp 14019"));
    }
}
