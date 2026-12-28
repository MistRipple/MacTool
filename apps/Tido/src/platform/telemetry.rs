//! Native Darwin system telemetry collector (Mach, sysctl, getifaddrs, libproc, IOKit).
//! Strictly read-only, zero `sudo`, Universal 2 (`arm64` + `x86_64`) compatible.

use std::collections::HashMap;
use std::ffi::CStr;
use std::path::Path;
use std::time::{Duration, Instant};

use objc2_foundation::NSProcessInfo;

use crate::core::telemetry::{
    BatteryInfo, DiskIoInfo, GpuInfo, MemoryDetail, MemoryPressure, MenuBarMetrics, MenuBarSample,
    MonitorSnapshot, NetworkInfo, PeripheralBattery, PortEntry, ProcessDetail, ProcessEntry,
    ProcessLockReason, SelfRusage, StopMode, StopOutcome, StorageBreakdown, SystemSnapshot,
    ThermalLevel, aggregate_process_groups, app_bundle_display_name, compute_health,
    enclosing_app_bundle, is_physical_network_interface, is_protected_system_process,
};
use crate::platform::{DiskSpace, disk};

const HISTORY_LEN: usize = 60;
const STALE_GAP: Duration = Duration::from_secs(15);
const SNAPSHOT_TTL: Duration = Duration::from_secs(60);
const PORTS_FAST_TTL: Duration = Duration::from_secs(5);
const PORTS_SLOW_TTL: Duration = Duration::from_secs(15);
const DISK_MENUBAR_TTL: Duration = Duration::from_secs(60);
const BATTERY_MENUBAR_TTL: Duration = Duration::from_secs(10);
const TEMP_MENUBAR_TTL: Duration = Duration::from_secs(5);
const PERIPHERAL_TTL: Duration = Duration::from_secs(30);
const PROXY_TTL: Duration = Duration::from_secs(15);
const MAX_DISPLAY_NAME_CACHE: usize = 256;
const PROC_PIDPATHINFO_MAXSIZE: u32 = 4096;

// ---------------------------------------------------------------------------
// Darwin Mach / libproc / IOKit / CoreFoundation FFI
// ---------------------------------------------------------------------------

const HOST_CPU_LOAD_INFO: i32 = 3;
const HOST_CPU_LOAD_INFO_COUNT: u32 = 4;
const HOST_VM_INFO64: i32 = 4;
const PROC_ALL_PIDS: u32 = 1;
const PROC_PIDLISTFDS: i32 = 1;
const PROC_PIDTASKALLINFO: i32 = 2;
const PROC_PIDFDSOCKETINFO: i32 = 3;
const PROX_FDTYPE_SOCKET: u32 = 2;
const SOCKINFO_IN: i32 = 1;
const SOCKINFO_TCP: i32 = 2;
const INI_IPV4: u8 = 1;
const INI_IPV6: u8 = 2;
const TSI_S_LISTEN: i32 = 1;
const SOCKET_FDINFO_SIZE: usize = 792;
const RUSAGE_INFO_V4: i32 = 4;
const SZOMB: u32 = 5;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct MachTimebaseInfo {
    numer: u32,
    denom: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct VmStatistics64 {
    free_count: u32,
    active_count: u32,
    inactive_count: u32,
    wire_count: u32,
    zero_fill_count: u64,
    reactivations: u64,
    pageins: u64,
    pageouts: u64,
    faults: u64,
    cow_faults: u64,
    lookups: u64,
    hits: u64,
    purges: u64,
    purgeable_count: u32,
    speculative_count: u32,
    decompressions: u64,
    compressions: u64,
    swapins: u64,
    swapouts: u64,
    compressor_page_count: u32,
    throttled_count: u32,
    external_page_count: u32,
    internal_page_count: u32,
    total_uncompressed_pages_in_compressor: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ProcBsdInfo {
    pbi_flags: u32,
    pbi_status: u32,
    pbi_xstatus: u32,
    pbi_pid: u32,
    pbi_ppid: u32,
    pbi_uid: u32,
    pbi_gid: u32,
    pbi_ruid: u32,
    pbi_rgid: u32,
    pbi_svuid: u32,
    pbi_svgid: u32,
    rfu_1: u32,
    pbi_comm: [i8; 16],
    pbi_name: [i8; 32],
    pbi_nfiles: u32,
    pbi_pgid: u32,
    pbi_pjobc: u32,
    e_tdev: u32,
    e_tpgid: u32,
    pbi_nice: i32,
    pbi_start_tvsec: u64,
    pbi_start_tvusec: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ProcTaskInfo {
    pti_virtual_size: u64,
    pti_resident_size: u64,
    pti_total_user: u64,
    pti_total_system: u64,
    pti_threads_user: u64,
    pti_threads_system: u64,
    pti_policy: i32,
    pti_faults: i32,
    pti_pageins: i32,
    pti_cow_faults: i32,
    pti_messages_sent: i32,
    pti_messages_received: i32,
    pti_syscalls_mach: i32,
    pti_syscalls_unix: i32,
    pti_csw: i32,
    pti_threadnum: i32,
    pti_numrunning: i32,
    pti_priority: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ProcTaskAllInfo {
    pbsd: ProcBsdInfo,
    ptinfo: ProcTaskInfo,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct RusageInfoV4 {
    ri_uuid: [u8; 16],
    ri_user_time: u64,
    ri_system_time: u64,
    ri_pkg_idle_wkups: u64,
    ri_interrupt_wkups: u64,
    ri_pageins: u64,
    ri_wired_size: u64,
    ri_resident_size: u64,
    ri_phys_footprint: u64,
    ri_proc_start_abstime: u64,
    ri_proc_exit_abstime: u64,
    ri_child_user_time: u64,
    ri_child_system_time: u64,
    ri_child_pkg_idle_wkups: u64,
    ri_child_interrupt_wkups: u64,
    ri_child_pageins: u64,
    ri_child_elapsed_abstime: u64,
    ri_diskio_bytesread: u64,
    ri_diskio_byteswritten: u64,
    ri_cpu_time_qos_default: u64,
    ri_cpu_time_qos_maintenance: u64,
    ri_cpu_time_qos_background: u64,
    ri_cpu_time_qos_utility: u64,
    ri_cpu_time_qos_legacy: u64,
    ri_cpu_time_qos_user_initiated: u64,
    ri_cpu_time_qos_user_interactive: u64,
    ri_billed_system_time: u64,
    ri_serviced_system_time: u64,
    ri_logical_writes: u64,
    ri_lifetime_max_phys_footprint: u64,
    ri_instructions: u64,
    ri_cycles: u64,
    ri_billed_energy: u64,
    ri_serviced_energy: u64,
    ri_interval_max_phys_footprint: u64,
    ri_runnable_time: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SmcKeyDataVers {
    major: u8,
    minor: u8,
    build: u8,
    reserved: u8,
    release: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SmcKeyDataPLimitData {
    version: u16,
    length: u16,
    cpu_p_limit: u32,
    gpu_p_limit: u32,
    mem_p_limit: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SmcKeyDataKeyInfo {
    data_size: u32,
    data_type: u32,
    data_attributes: u8,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SmcKeyData {
    key: u32,
    vers: SmcKeyDataVers,
    p_limit_data: SmcKeyDataPLimitData,
    key_info: SmcKeyDataKeyInfo,
    result: u8,
    status: u8,
    data8: u8,
    data32: u32,
    bytes: [u8; 32],
}

unsafe extern "C" {
    fn mach_host_self() -> u32;
    fn host_statistics(host: u32, flavor: i32, info: *mut i32, count: *mut u32) -> i32;
    fn host_statistics64(host: u32, flavor: i32, info: *mut i32, count: *mut u32) -> i32;
    fn mach_timebase_info(info: *mut MachTimebaseInfo) -> i32;
    static vm_page_size: usize;

    fn proc_listpids(type_: u32, typeinfo: u32, buffer: *mut libc::c_void, buffersize: i32) -> i32;
    fn proc_pidinfo(
        pid: i32,
        flavor: i32,
        arg: u64,
        buffer: *mut libc::c_void,
        buffersize: i32,
    ) -> i32;
    fn proc_pidfdinfo(
        pid: i32,
        fd: i32,
        flavor: i32,
        buffer: *mut libc::c_void,
        buffersize: i32,
    ) -> i32;
    fn proc_pidpath(pid: i32, buffer: *mut libc::c_void, buffersize: u32) -> i32;
    fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut libc::c_void) -> i32;
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceMatching(name: *const libc::c_char) -> *mut libc::c_void;
    fn IOServiceGetMatchingService(main_port: u32, matching: *mut libc::c_void) -> u32;
    fn IOServiceGetMatchingServices(
        main_port: u32,
        matching: *mut libc::c_void,
        existing: *mut u32,
    ) -> i32;
    fn IOIteratorNext(iterator: u32) -> u32;
    fn IOServiceOpen(service: u32, owning_task: u32, r#type: u32, connect: *mut u32) -> i32;
    fn IOServiceClose(connect: u32) -> i32;
    fn IOObjectRelease(object: u32) -> i32;
    fn IOConnectCallStructMethod(
        connection: u32,
        selector: u32,
        input_struct: *const libc::c_void,
        input_struct_cnt: usize,
        output_struct: *mut libc::c_void,
        output_struct_cnt: *mut usize,
    ) -> i32;
    fn IORegistryEntryCreateCFProperties(
        entry: u32,
        properties: *mut *mut libc::c_void,
        allocator: *const libc::c_void,
        options: u32,
    ) -> i32;
    fn IOPMAssertionCreateWithName(
        assertion_type: *const libc::c_void,
        assertion_level: u32,
        assertion_name: *const libc::c_void,
        assertion_id: *mut u32,
    ) -> i32;
    fn IOPMAssertionRelease(assertion_id: u32) -> i32;
}

#[link(name = "SystemConfiguration", kind = "framework")]
unsafe extern "C" {
    fn SCDynamicStoreCopyProxies(store: *const libc::c_void) -> *const libc::c_void;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFAllocatorDefault: *const libc::c_void;
    static kCFBooleanTrue: *const libc::c_void;
    fn CFRelease(cf: *const libc::c_void);
    fn CFStringCreateWithCString(
        alloc: *const libc::c_void,
        c_str: *const libc::c_char,
        encoding: u32,
    ) -> *const libc::c_void;
    fn CFStringGetTypeID() -> usize;
    fn CFStringGetCString(
        the_string: *const libc::c_void,
        buffer: *mut libc::c_char,
        buffer_size: isize,
        encoding: u32,
    ) -> bool;
    fn CFDictionaryGetValue(
        dict: *const libc::c_void,
        key: *const libc::c_void,
    ) -> *const libc::c_void;
    fn CFGetTypeID(cf: *const libc::c_void) -> usize;
    fn CFDictionaryGetTypeID() -> usize;
    fn CFNumberGetTypeID() -> usize;
    fn CFBooleanGetTypeID() -> usize;
    fn CFNumberGetValue(
        number: *const libc::c_void,
        the_type: i32,
        value_ptr: *mut libc::c_void,
    ) -> bool;
}

/// Zero-`sudo` display sleep prevention guard backed by `IOPMAssertionCreateWithName`.
pub struct KeepAwakeGuard(u32);

impl KeepAwakeGuard {
    pub fn acquire() -> Option<Self> {
        unsafe {
            let ty = CFStringCreateWithCString(
                kCFAllocatorDefault,
                c"PreventUserIdleDisplaySleep".as_ptr(),
                K_CF_STRING_ENCODING_UTF8,
            );
            let name = CFStringCreateWithCString(
                kCFAllocatorDefault,
                c"Tido Keep Awake".as_ptr(),
                K_CF_STRING_ENCODING_UTF8,
            );
            if ty.is_null() || name.is_null() {
                if !ty.is_null() {
                    CFRelease(ty);
                }
                if !name.is_null() {
                    CFRelease(name);
                }
                return None;
            }
            let mut id: u32 = 0;
            // kIOPMAssertionLevelOn = 255
            let kr = IOPMAssertionCreateWithName(ty, 255, name, &raw mut id);
            CFRelease(ty);
            CFRelease(name);
            (kr == 0 && id != 0).then_some(Self(id))
        }
    }
}

impl Drop for KeepAwakeGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = IOPMAssertionRelease(self.0);
        }
    }
}

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const K_CF_NUMBER_SINT64_TYPE: i32 = 4;
const SMC_CMD_READ_KEYINFO: u8 = 9;
const SMC_CMD_READ_BYTES: u8 = 5;
const KERNEL_INDEX_SMC: u32 = 2;

unsafe fn cf_dict_i64(dict: *const libc::c_void, key: &CStr) -> Option<i64> {
    unsafe {
        let cf_key =
            CFStringCreateWithCString(kCFAllocatorDefault, key.as_ptr(), K_CF_STRING_ENCODING_UTF8);
        if cf_key.is_null() {
            return None;
        }
        let val = CFDictionaryGetValue(dict, cf_key);
        CFRelease(cf_key);
        if val.is_null() || CFGetTypeID(val) != CFNumberGetTypeID() {
            return None;
        }
        let mut out: i64 = 0;
        if CFNumberGetValue(
            val,
            K_CF_NUMBER_SINT64_TYPE,
            (&raw mut out).cast::<libc::c_void>(),
        ) {
            Some(out)
        } else {
            None
        }
    }
}

unsafe fn cf_dict_bool(dict: *const libc::c_void, key: &CStr) -> Option<bool> {
    unsafe {
        let cf_key =
            CFStringCreateWithCString(kCFAllocatorDefault, key.as_ptr(), K_CF_STRING_ENCODING_UTF8);
        if cf_key.is_null() {
            return None;
        }
        let val = CFDictionaryGetValue(dict, cf_key);
        CFRelease(cf_key);
        if val.is_null() || CFGetTypeID(val) != CFBooleanGetTypeID() {
            return None;
        }
        Some(val == kCFBooleanTrue)
    }
}

unsafe fn cf_dict_string(dict: *const libc::c_void, key: &CStr) -> Option<String> {
    unsafe {
        let cf_key =
            CFStringCreateWithCString(kCFAllocatorDefault, key.as_ptr(), K_CF_STRING_ENCODING_UTF8);
        if cf_key.is_null() {
            return None;
        }
        let val = CFDictionaryGetValue(dict, cf_key);
        CFRelease(cf_key);
        if val.is_null() || CFGetTypeID(val) != CFStringGetTypeID() {
            return None;
        }
        let mut buf = [0i8; 256];
        if CFStringGetCString(
            val,
            buf.as_mut_ptr(),
            buf.len() as isize,
            K_CF_STRING_ENCODING_UTF8,
        ) {
            let s = CStr::from_ptr(buf.as_ptr())
                .to_string_lossy()
                .trim()
                .to_owned();
            (!s.is_empty()).then_some(s)
        } else {
            None
        }
    }
}

fn read_chip_name() -> String {
    let mut buf = [0u8; 128];
    let mut len = buf.len();
    let rc = unsafe {
        libc::sysctlbyname(
            c"machdep.cpu.brand_string".as_ptr(),
            buf.as_mut_ptr().cast::<libc::c_void>(),
            &raw mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 || len == 0 {
        return String::new();
    }
    let raw = String::from_utf8_lossy(&buf[..len.saturating_sub(1)])
        .replace("Apple ", "")
        .replace("(R)", "")
        .replace("(TM)", "")
        .replace("CPU ", "")
        .trim()
        .to_owned();
    if let Some((head, _)) = raw.split_once(" @") {
        head.trim().to_owned()
    } else {
        raw
    }
}

fn read_proxy_label() -> Option<String> {
    unsafe {
        let dict = SCDynamicStoreCopyProxies(std::ptr::null());
        if dict.is_null() {
            return None;
        }
        let label = if cf_dict_i64(dict, c"SOCKSEnable") == Some(1) {
            Some("SOCKS".to_owned())
        } else if cf_dict_i64(dict, c"HTTPSEnable") == Some(1)
            || cf_dict_i64(dict, c"HTTPEnable") == Some(1)
        {
            Some("HTTP".to_owned())
        } else if cf_dict_i64(dict, c"ProxyAutoConfigEnable") == Some(1) {
            Some("PAC".to_owned())
        } else {
            None
        };
        CFRelease(dict);
        label
    }
}

fn read_gpu_utilization_only() -> Option<f64> {
    unsafe {
        let matching = IOServiceMatching(c"IOAccelerator".as_ptr());
        if matching.is_null() {
            return None;
        }
        let mut iter: u32 = 0;
        let kr = IOServiceGetMatchingServices(0, matching, &raw mut iter);
        if kr != 0 || iter == 0 {
            return None;
        }
        let mut best: Option<f64> = None;
        loop {
            let service = IOIteratorNext(iter);
            if service == 0 {
                break;
            }
            let mut props: *mut libc::c_void = std::ptr::null_mut();
            let pkr =
                IORegistryEntryCreateCFProperties(service, &raw mut props, kCFAllocatorDefault, 0);
            IOObjectRelease(service);
            if pkr != 0 || props.is_null() {
                continue;
            }
            let mut util: Option<f64> = None;
            if let Some(stats) = cf_dict_subdict(props, c"PerformanceStatistics") {
                let dev = cf_dict_i64(stats, c"Device Utilization %");
                let rend = cf_dict_i64(stats, c"Renderer Utilization %");
                let tiler = cf_dict_i64(stats, c"Tiler Utilization %");
                util = dev
                    .or_else(|| match (rend, tiler) {
                        (Some(r), Some(t)) => Some(r.max(t)),
                        (Some(r), None) => Some(r),
                        (None, Some(t)) => Some(t),
                        (None, None) => None,
                    })
                    .map(|v| (v as f64).clamp(0.0, 100.0));
            }
            CFRelease(props);
            if let Some(u) = util {
                best = Some(best.map_or(u, |cur| cur.max(u)));
            }
        }
        IOObjectRelease(iter);
        best
    }
}

fn read_gpu() -> Option<GpuInfo> {
    unsafe {
        let matching = IOServiceMatching(c"IOAccelerator".as_ptr());
        if matching.is_null() {
            return None;
        }
        let mut iter: u32 = 0;
        let kr = IOServiceGetMatchingServices(0, matching, &raw mut iter);
        if kr != 0 || iter == 0 {
            return None;
        }
        let mut best: Option<GpuInfo> = None;
        loop {
            let service = IOIteratorNext(iter);
            if service == 0 {
                break;
            }
            let mut props: *mut libc::c_void = std::ptr::null_mut();
            let pkr =
                IORegistryEntryCreateCFProperties(service, &raw mut props, kCFAllocatorDefault, 0);
            IOObjectRelease(service);
            if pkr != 0 || props.is_null() {
                continue;
            }
            let model = cf_dict_string(props, c"model").unwrap_or_default();
            let core_count = cf_dict_i64(props, c"gpu-core-count")
                .and_then(|v| u32::try_from(v).ok())
                .filter(|&v| v > 0);
            let mut util: Option<f64> = None;
            let mut alloc_mem: Option<u64> = None;
            if let Some(stats) = cf_dict_subdict(props, c"PerformanceStatistics") {
                let dev = cf_dict_i64(stats, c"Device Utilization %");
                let rend = cf_dict_i64(stats, c"Renderer Utilization %");
                let tiler = cf_dict_i64(stats, c"Tiler Utilization %");
                util = dev
                    .or_else(|| match (rend, tiler) {
                        (Some(r), Some(t)) => Some(r.max(t)),
                        (Some(r), None) => Some(r),
                        (None, Some(t)) => Some(t),
                        (None, None) => None,
                    })
                    .map(|v| (v as f64).clamp(0.0, 100.0));
                alloc_mem = cf_dict_i64(stats, c"In use system memory")
                    .filter(|&v| v > 0)
                    .or_else(|| cf_dict_i64(stats, c"Alloc system memory").filter(|&v| v > 0))
                    .map(|v| v as u64);
            }
            CFRelease(props);
            if util.is_some() || core_count.is_some() || alloc_mem.is_some() {
                let cand = GpuInfo {
                    utilization_percent: util,
                    core_count,
                    alloc_memory_bytes: alloc_mem,
                    model,
                };
                let replace = match &best {
                    None => true,
                    Some(cur) => {
                        cand.utilization_percent.unwrap_or(-1.0)
                            > cur.utilization_percent.unwrap_or(-1.0)
                    }
                };
                if replace {
                    best = Some(cand);
                }
            }
        }
        IOObjectRelease(iter);
        best
    }
}

fn read_peripheral_batteries() -> Vec<PeripheralBattery> {
    let mut out: Vec<PeripheralBattery> = Vec::new();
    unsafe {
        let matching = IOServiceMatching(c"AppleDeviceManagementHIDEventService".as_ptr());
        if matching.is_null() {
            return out;
        }
        let mut iter: u32 = 0;
        let kr = IOServiceGetMatchingServices(0, matching, &raw mut iter);
        if kr != 0 || iter == 0 {
            return out;
        }
        loop {
            let service = IOIteratorNext(iter);
            if service == 0 {
                break;
            }
            let mut props: *mut libc::c_void = std::ptr::null_mut();
            let pkr =
                IORegistryEntryCreateCFProperties(service, &raw mut props, kCFAllocatorDefault, 0);
            IOObjectRelease(service);
            if pkr != 0 || props.is_null() {
                continue;
            }
            let pct = cf_dict_i64(props, c"BatteryPercent");
            let name = cf_dict_string(props, c"Product");
            CFRelease(props);
            if let (Some(p), Some(n)) = (pct, name)
                && (0..=100).contains(&p)
                && !out.iter().any(|x| x.name == n)
            {
                let short = n
                    .replace("Apple ", "")
                    .replace("Magic ", "")
                    .trim()
                    .to_owned();
                out.push(PeripheralBattery {
                    name: if short.is_empty() { n } else { short },
                    percent: p as u8,
                });
                if out.len() >= 3 {
                    break;
                }
            }
        }
        IOObjectRelease(iter);
    }
    out
}

// mach_host_self grants a send right on every call. Share a single right for
// the process lifetime across the menu bar and monitor sampling workers.
fn host_port() -> u32 {
    static HOST: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *HOST.get_or_init(|| unsafe { mach_host_self() })
}

fn read_cpu_ticks() -> Option<[u32; 4]> {
    let mut info = [0i32; 4];
    let mut count = HOST_CPU_LOAD_INFO_COUNT;
    let kr = unsafe {
        host_statistics(
            host_port(),
            HOST_CPU_LOAD_INFO,
            info.as_mut_ptr(),
            &raw mut count,
        )
    };
    if kr != 0 {
        return None;
    }
    Some([
        info[0] as u32,
        info[1] as u32,
        info[2] as u32,
        info[3] as u32,
    ])
}

unsafe fn cf_dict_subdict(dict: *const libc::c_void, key: &CStr) -> Option<*const libc::c_void> {
    unsafe {
        let cf_key =
            CFStringCreateWithCString(kCFAllocatorDefault, key.as_ptr(), K_CF_STRING_ENCODING_UTF8);
        if cf_key.is_null() {
            return None;
        }
        let val = CFDictionaryGetValue(dict, cf_key);
        CFRelease(cf_key);
        if val.is_null() || CFGetTypeID(val) != CFDictionaryGetTypeID() {
            return None;
        }
        Some(val)
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct XswUsage {
    xsu_total: u64,
    xsu_avail: u64,
    xsu_used: u64,
    xsu_pagesize: u32,
    xsu_encrypted: u8,
}

fn read_swap_usage() -> (u64, u64) {
    let mut swap = XswUsage::default();
    let mut len = size_of::<XswUsage>();
    let rc = unsafe {
        libc::sysctlbyname(
            c"vm.swapusage".as_ptr(),
            (&raw mut swap).cast::<libc::c_void>(),
            &raw mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 {
        return (0, 0);
    }
    (swap.xsu_used, swap.xsu_total)
}

fn read_memory_pressure() -> MemoryPressure {
    let mut level: i32 = 0;
    let mut len = size_of::<i32>();
    let rc = unsafe {
        libc::sysctlbyname(
            c"kern.memorystatus_vm_pressure_level".as_ptr(),
            (&raw mut level).cast::<libc::c_void>(),
            &raw mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 {
        return MemoryPressure::Normal;
    }
    match level {
        4 => MemoryPressure::Critical,
        2 => MemoryPressure::Warning,
        _ => MemoryPressure::Normal,
    }
}

fn read_disk_io_totals() -> Option<(u64, u64)> {
    unsafe {
        let matching = IOServiceMatching(c"IOBlockStorageDriver".as_ptr());
        if matching.is_null() {
            return None;
        }
        let mut iter: u32 = 0;
        let kr = IOServiceGetMatchingServices(0, matching, &raw mut iter);
        if kr != 0 || iter == 0 {
            return None;
        }
        let mut read_total: u64 = 0;
        let mut write_total: u64 = 0;
        let mut saw_any = false;
        loop {
            let service = IOIteratorNext(iter);
            if service == 0 {
                break;
            }
            let mut props: *mut libc::c_void = std::ptr::null_mut();
            let pkr =
                IORegistryEntryCreateCFProperties(service, &raw mut props, kCFAllocatorDefault, 0);
            IOObjectRelease(service);
            if pkr != 0 || props.is_null() {
                continue;
            }
            if let Some(stats) = cf_dict_subdict(props, c"Statistics") {
                if let Some(r) = cf_dict_i64(stats, c"Bytes (Read)").filter(|&v| v >= 0) {
                    read_total = read_total.saturating_add(r as u64);
                    saw_any = true;
                }
                if let Some(w) = cf_dict_i64(stats, c"Bytes (Write)").filter(|&v| v >= 0) {
                    write_total = write_total.saturating_add(w as u64);
                    saw_any = true;
                }
            }
            CFRelease(props);
        }
        IOObjectRelease(iter);
        saw_any.then_some((read_total, write_total))
    }
}

fn read_mem_total_bytes() -> u64 {
    let mut total: u64 = 0;
    let mut len = size_of::<u64>();
    let rc = unsafe {
        libc::sysctlbyname(
            c"hw.memsize".as_ptr(),
            (&raw mut total).cast::<libc::c_void>(),
            &raw mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc == 0 { total } else { 0 }
}

fn read_memory_used_only(total: u64) -> (u64, u64) {
    let mut vm = VmStatistics64::default();
    let mut count = (size_of::<VmStatistics64>() / size_of::<i32>()) as u32;
    let kr = unsafe {
        host_statistics64(
            host_port(),
            HOST_VM_INFO64,
            (&raw mut vm).cast::<i32>(),
            &raw mut count,
        )
    };
    if kr != 0 {
        return (0, total);
    }
    let page = unsafe { vm_page_size } as u64;
    let used = u64::from(vm.active_count)
        .saturating_mul(page)
        .saturating_add(u64::from(vm.wire_count).saturating_mul(page))
        .saturating_add(u64::from(vm.compressor_page_count).saturating_mul(page))
        .min(total);
    (used, total)
}

fn read_memory_full(total: u64) -> (u64, u64, MemoryDetail) {
    let mut vm = VmStatistics64::default();
    let mut count = (size_of::<VmStatistics64>() / size_of::<i32>()) as u32;
    let kr = unsafe {
        host_statistics64(
            host_port(),
            HOST_VM_INFO64,
            (&raw mut vm).cast::<i32>(),
            &raw mut count,
        )
    };
    if kr != 0 {
        return (0, total, MemoryDetail::default());
    }
    let page = unsafe { vm_page_size } as u64;
    let active_bytes = u64::from(vm.active_count).saturating_mul(page);
    let wired_bytes = u64::from(vm.wire_count).saturating_mul(page);
    let compressed_bytes = u64::from(vm.compressor_page_count).saturating_mul(page);
    let used = active_bytes
        .saturating_add(wired_bytes)
        .saturating_add(compressed_bytes)
        .min(total);
    let (swap_used_bytes, swap_total_bytes) = read_swap_usage();
    let pressure = read_memory_pressure();
    (
        used,
        total,
        MemoryDetail {
            active_bytes,
            wired_bytes,
            compressed_bytes,
            swap_used_bytes,
            swap_total_bytes,
            pressure,
        },
    )
}

fn read_load_avg_1m() -> f64 {
    let mut avg = [0.0f64; 3];
    let n = unsafe { libc::getloadavg(avg.as_mut_ptr(), 3) };
    if n >= 1 && avg[0].is_finite() && avg[0] >= 0.0 {
        avg[0]
    } else {
        0.0
    }
}

fn read_uptime_secs() -> u64 {
    let mut boottime = libc::timeval {
        tv_sec: 0,
        tv_usec: 0,
    };
    let mut len = size_of::<libc::timeval>();
    let mut mib = [libc::CTL_KERN, libc::KERN_BOOTTIME];
    let rc = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            2,
            (&raw mut boottime).cast::<libc::c_void>(),
            &raw mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 || boottime.tv_sec <= 0 {
        return 0;
    }
    let now = crate::core::now();
    now.saturating_sub(boottime.tv_sec as u64)
}

fn read_thermal_level() -> ThermalLevel {
    // NSProcessInfoThermalState: 0=Nominal, 1=Fair, 2=Serious, 3=Critical
    match NSProcessInfo::processInfo().thermalState().0 {
        1 => ThermalLevel::Fair,
        2 => ThermalLevel::Serious,
        3 => ThermalLevel::Critical,
        _ => ThermalLevel::Nominal,
    }
}

/// Fast one-shot check for whether this Mac has an internal battery.
pub fn has_battery() -> bool {
    unsafe {
        let matching = IOServiceMatching(c"AppleSmartBattery".as_ptr());
        if matching.is_null() {
            return false;
        }
        let service = IOServiceGetMatchingService(0, matching);
        if service == 0 {
            return false;
        }
        IOObjectRelease(service);
        true
    }
}

fn read_battery() -> Option<BatteryInfo> {
    unsafe {
        let matching = IOServiceMatching(c"AppleSmartBattery".as_ptr());
        if matching.is_null() {
            return None;
        }
        let service = IOServiceGetMatchingService(0, matching);
        if service == 0 {
            return None;
        }
        let mut props: *mut libc::c_void = std::ptr::null_mut();
        let kr = IORegistryEntryCreateCFProperties(service, &raw mut props, kCFAllocatorDefault, 0);
        IOObjectRelease(service);
        if kr != 0 || props.is_null() {
            return None;
        }

        let current = cf_dict_i64(props, c"CurrentCapacity");
        let max_cap = cf_dict_i64(props, c"MaxCapacity");
        let bat_data = cf_dict_subdict(props, c"BatteryData");
        let nominal_raw = bat_data
            .and_then(|d| cf_dict_i64(d, c"AppleRawMaxCapacity"))
            .or_else(|| cf_dict_i64(props, c"AppleRawMaxCapacity"))
            .or_else(|| cf_dict_i64(props, c"NominalChargeCapacity"));
        let design = bat_data
            .and_then(|d| cf_dict_i64(d, c"DesignCapacity"))
            .or_else(|| cf_dict_i64(props, c"DesignCapacity"));
        let cycles = cf_dict_i64(props, c"CycleCount");
        let external = cf_dict_bool(props, c"ExternalConnected").unwrap_or(false);
        let charging = cf_dict_bool(props, c"IsCharging").unwrap_or(false);
        let voltage_mv = cf_dict_i64(props, c"Voltage");
        let amp_ma = cf_dict_i64(props, c"InstantAmperage");
        let avg_empty = cf_dict_i64(props, c"AvgTimeToEmpty");
        let avg_full = cf_dict_i64(props, c"AvgTimeToFull");
        let adapter_watts = cf_dict_subdict(props, c"AdapterDetails")
            .and_then(|d| cf_dict_i64(d, c"Watts"))
            .and_then(|v| u32::try_from(v).ok())
            .filter(|&v| (1..=300).contains(&v));
        let ptd = cf_dict_subdict(props, c"PowerTelemetryData");
        let sys_power_in_mw = ptd.and_then(|d| cf_dict_i64(d, c"SystemPowerIn"));
        let sys_load_mw = ptd.and_then(|d| cf_dict_i64(d, c"SystemLoad"));
        CFRelease(props);

        let (cur, max) = (current?, max_cap?);
        if max <= 0 {
            return None;
        }
        let percent = if max <= 100 && cur <= 100 {
            cur.clamp(0, 100) as u8
        } else {
            ((cur as f64 / max as f64) * 100.0)
                .round()
                .clamp(0.0, 100.0) as u8
        };
        let health_percent = match (nominal_raw, design) {
            (Some(n), Some(d)) if n > 0 && d > 0 => {
                Some(((n as f64 / d as f64) * 100.0).round().clamp(1.0, 100.0) as u8)
            }
            _ => None,
        };
        let cycle_count = cycles.and_then(|c| u32::try_from(c).ok());
        let sys_mw_to_w = |mw: Option<i64>| -> Option<f64> {
            let v = mw.filter(|&x| (100..=250_000).contains(&x))? as f64 / 1000.0;
            Some((v * 10.0).round() / 10.0)
        };
        let system_power_watts = sys_mw_to_w(sys_power_in_mw).or_else(|| sys_mw_to_w(sys_load_mw));
        let va_watts = match (voltage_mv, amp_ma) {
            (Some(v), Some(a)) if v > 0 => {
                let w = ((v as f64) * (a.unsigned_abs() as f64)) / 1_000_000.0;
                (w.is_finite() && (0.1..=200.0).contains(&w)).then(|| (w * 10.0).round() / 10.0)
            }
            _ => None,
        };
        let watts = if external {
            va_watts.or(system_power_watts)
        } else {
            va_watts.or_else(|| sys_mw_to_w(sys_load_mw))
        };
        let minutes_remaining = if !external && !charging {
            avg_empty
                .filter(|&m| (1..=1440).contains(&m))
                .map(|m| m as u32)
        } else {
            None
        };
        let minutes_to_full = if charging {
            avg_full
                .filter(|&m| (1..=1440).contains(&m))
                .map(|m| m as u32)
        } else {
            None
        };
        Some(BatteryInfo {
            percent,
            external_power: external,
            charging,
            health_percent,
            cycle_count,
            watts,
            adapter_watts,
            system_power_watts,
            minutes_remaining,
            minutes_to_full,
        })
    }
}

fn smc_key_u32(key: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*key)
}

unsafe fn smc_read_key(conn: u32, key: &[u8; 4]) -> Option<(u32, u32, [u8; 32])> {
    let mut input = SmcKeyData {
        key: smc_key_u32(key),
        data8: SMC_CMD_READ_KEYINFO,
        ..SmcKeyData::default()
    };
    let mut output = SmcKeyData::default();
    let mut out_size = size_of::<SmcKeyData>();
    let kr = unsafe {
        IOConnectCallStructMethod(
            conn,
            KERNEL_INDEX_SMC,
            (&raw const input).cast::<libc::c_void>(),
            size_of::<SmcKeyData>(),
            (&raw mut output).cast::<libc::c_void>(),
            &raw mut out_size,
        )
    };
    if kr != 0 || output.key_info.data_size == 0 || output.key_info.data_size > 8 {
        return None;
    }
    let data_size = output.key_info.data_size;
    let data_type = output.key_info.data_type;
    input.key_info.data_size = data_size;
    input.data8 = SMC_CMD_READ_BYTES;
    output = SmcKeyData::default();
    out_size = size_of::<SmcKeyData>();
    let kr = unsafe {
        IOConnectCallStructMethod(
            conn,
            KERNEL_INDEX_SMC,
            (&raw const input).cast::<libc::c_void>(),
            size_of::<SmcKeyData>(),
            (&raw mut output).cast::<libc::c_void>(),
            &raw mut out_size,
        )
    };
    (kr == 0).then_some((data_type, data_size, output.bytes))
}

struct SmcCachedKey {
    key: [u8; 4],
    data_type: u32,
    data_size: u32,
}

#[derive(Default)]
struct SmcClient {
    conn: u32,
    temp_keys: Option<Vec<SmcCachedKey>>,
    fan_key: Option<SmcCachedKey>,
    fan_count: u8,
    fan_probed: bool,
}

impl Drop for SmcClient {
    fn drop(&mut self) {
        self.close();
    }
}

impl SmcClient {
    fn close(&mut self) {
        if self.conn != 0 {
            unsafe { IOServiceClose(self.conn) };
            self.conn = 0;
        }
    }

    fn ensure_open(&mut self) -> Option<u32> {
        if self.conn != 0 {
            return Some(self.conn);
        }
        unsafe {
            let matching = IOServiceMatching(c"AppleSMC".as_ptr());
            if matching.is_null() {
                return None;
            }
            let service = IOServiceGetMatchingService(0, matching);
            if service == 0 {
                return None;
            }
            let mut conn: u32 = 0;
            #[allow(deprecated)]
            let kr = IOServiceOpen(service, libc::mach_task_self(), 0, &raw mut conn);
            IOObjectRelease(service);
            if kr != 0 || conn == 0 {
                return None;
            }
            self.conn = conn;
            Some(conn)
        }
    }

    fn read_bytes_cached(conn: u32, cached: &SmcCachedKey) -> Option<[u8; 32]> {
        let mut input = SmcKeyData {
            key: smc_key_u32(&cached.key),
            data8: SMC_CMD_READ_BYTES,
            ..SmcKeyData::default()
        };
        input.key_info.data_size = cached.data_size;
        let mut output = SmcKeyData::default();
        let mut out_size = size_of::<SmcKeyData>();
        let kr = unsafe {
            IOConnectCallStructMethod(
                conn,
                KERNEL_INDEX_SMC,
                (&raw const input).cast::<libc::c_void>(),
                size_of::<SmcKeyData>(),
                (&raw mut output).cast::<libc::c_void>(),
                &raw mut out_size,
            )
        };
        (kr == 0).then_some(output.bytes)
    }

    fn decode_temp(data_type: u32, data_size: u32, bytes: &[u8; 32]) -> Option<f64> {
        let type_sp78 = smc_key_u32(b"sp78");
        let type_flt = smc_key_u32(b"flt ");
        let temp = if data_type == type_sp78 && data_size >= 2 {
            let raw = i16::from_be_bytes([bytes[0], bytes[1]]);
            f64::from(raw) / 256.0
        } else if data_type == type_flt && data_size >= 4 {
            let val = f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            f64::from(val)
        } else {
            return None;
        };
        (temp.is_finite() && (15.0..=115.0).contains(&temp)).then_some(temp)
    }

    fn decode_fan(data_type: u32, data_size: u32, bytes: &[u8; 32]) -> Option<u32> {
        let type_fpe2 = smc_key_u32(b"fpe2");
        let type_flt = smc_key_u32(b"flt ");
        let rpm = if data_type == type_fpe2 && data_size >= 2 {
            f64::from(u16::from_be_bytes([bytes[0], bytes[1]])) / 4.0
        } else if data_type == type_flt && data_size >= 4 {
            f64::from(f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
        } else {
            return None;
        };
        (rpm.is_finite() && (0.0..=12000.0).contains(&rpm)).then_some(rpm.round() as u32)
    }

    fn probe_temp_keys(conn: u32) -> Vec<SmcCachedKey> {
        #[cfg(target_arch = "aarch64")]
        let candidates: &[[u8; 4]] = &[
            *b"Tp09", *b"Tp01", *b"Tp05", *b"Tp0D", *b"Tp0H", *b"Tp0b", *b"Tg0f",
        ];
        #[cfg(target_arch = "x86_64")]
        let candidates: &[[u8; 4]] = &[*b"TC0P", *b"TC0D", *b"TC0E", *b"TC0F"];

        let mut valid = Vec::new();
        for key in candidates {
            if let Some((data_type, data_size, bytes)) = unsafe { smc_read_key(conn, key) }
                && Self::decode_temp(data_type, data_size, &bytes).is_some()
            {
                valid.push(SmcCachedKey {
                    key: *key,
                    data_type,
                    data_size,
                });
            }
        }
        valid
    }

    fn read_temp_only(&mut self) -> Option<f64> {
        for attempt in 0..2 {
            let conn = self.ensure_open()?;
            if self.temp_keys.is_none() {
                self.temp_keys = Some(Self::probe_temp_keys(conn));
            }
            let keys = self.temp_keys.as_ref()?;
            if keys.is_empty() {
                return None;
            }
            let mut best: Option<f64> = None;
            let mut any_ok = false;
            for ck in keys {
                if let Some(bytes) = Self::read_bytes_cached(conn, ck)
                    && let Some(t) = Self::decode_temp(ck.data_type, ck.data_size, &bytes)
                {
                    any_ok = true;
                    best = Some(best.map_or(t, |cur| cur.max(t)));
                }
            }
            if any_ok || attempt == 1 {
                return best;
            }
            self.close();
            self.temp_keys = None;
        }
        None
    }

    fn read_temp_and_fan(&mut self) -> (Option<f64>, Option<u32>, u8) {
        let temp = self.read_temp_only();
        let Some(conn) = self.ensure_open() else {
            return (temp, None, 0);
        };
        if !self.fan_probed {
            self.fan_probed = true;
            if let Some((_, num_size, num_bytes)) = unsafe { smc_read_key(conn, b"FNum") }
                && num_size >= 1
                && num_bytes[0] > 0
            {
                self.fan_count = num_bytes[0];
                if let Some((data_type, data_size, _)) = unsafe { smc_read_key(conn, b"F0Ac") } {
                    self.fan_key = Some(SmcCachedKey {
                        key: *b"F0Ac",
                        data_type,
                        data_size,
                    });
                }
            }
        }
        let fan_rpm = self.fan_key.as_ref().and_then(|fk| {
            Self::read_bytes_cached(conn, fk)
                .and_then(|bytes| Self::decode_fan(fk.data_type, fk.data_size, &bytes))
        });
        (temp, fan_rpm, self.fan_count)
    }
}

fn read_physical_network_counters() -> (u64, u64, String) {
    let mut addrs: *mut libc::ifaddrs = std::ptr::null_mut();
    if unsafe { libc::getifaddrs(&raw mut addrs) } != 0 || addrs.is_null() {
        return (0, 0, "en0".into());
    }
    let mut total_rx: u64 = 0;
    let mut total_tx: u64 = 0;
    let mut primary = String::new();
    let mut primary_rx: u64 = 0;
    let mut cur = addrs;
    while !cur.is_null() {
        unsafe {
            let ifa = &*cur;
            if !ifa.ifa_name.is_null()
                && !ifa.ifa_addr.is_null()
                && !ifa.ifa_data.is_null()
                && i32::from((*ifa.ifa_addr).sa_family) == libc::AF_LINK
            {
                let flags = ifa.ifa_flags as i32;
                let up_running = (flags & libc::IFF_UP) != 0 && (flags & libc::IFF_RUNNING) != 0;
                if up_running
                    && let Ok(name) = CStr::from_ptr(ifa.ifa_name).to_str()
                    && is_physical_network_interface(name)
                {
                    let data = &*(ifa.ifa_data.cast::<libc::if_data>());
                    let rx = u64::from(data.ifi_ibytes);
                    let tx = u64::from(data.ifi_obytes);
                    total_rx = total_rx.saturating_add(rx);
                    total_tx = total_tx.saturating_add(tx);
                    if primary.is_empty() || rx > primary_rx {
                        primary_rx = rx;
                        primary = name.to_string();
                    }
                }
            }
            cur = ifa.ifa_next;
        }
    }
    unsafe { libc::freeifaddrs(addrs) };
    if primary.is_empty() {
        primary = "en0".into();
    }
    (total_rx, total_tx, primary)
}

fn c_buf_to_string(bytes: &[i8]) -> String {
    let u8s: Vec<u8> = bytes
        .iter()
        .take_while(|&&b| b != 0)
        .map(|&b| b as u8)
        .collect();
    String::from_utf8_lossy(&u8s).into_owned()
}

fn read_self_rusage_raw() -> (u64, u64) {
    let mut info = RusageInfoV4::default();
    let rc = unsafe {
        proc_pid_rusage(
            libc::getpid(),
            RUSAGE_INFO_V4,
            (&raw mut info).cast::<libc::c_void>(),
        )
    };
    if rc != 0 {
        return (0, 0);
    }
    let total_ticks = info.ri_user_time.saturating_add(info.ri_system_time);
    (info.ri_phys_footprint, total_ticks)
}

fn timebase_to_ns(ticks: u64, tb: MachTimebaseInfo) -> u64 {
    if tb.denom == 0 {
        return ticks;
    }
    ((ticks as u128).saturating_mul(tb.numer as u128) / tb.denom as u128) as u64
}

fn count_local_apfs_snapshots() -> Option<usize> {
    let out = super::run_cmd_bounded(
        "/usr/bin/tmutil",
        &["listlocalsnapshots", "/"],
        Duration::from_secs(5),
        None,
    )
    .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let count = text
        .lines()
        .filter(|l| l.trim_start().starts_with("com.apple.TimeMachine."))
        .count();
    Some(count)
}

fn push_history(buf: &mut Vec<f64>, val: f64) {
    let clean = if val.is_finite() { val.max(0.0) } else { 0.0 };
    if buf.len() >= HISTORY_LEN {
        buf.remove(0);
    }
    buf.push(clean);
    while buf.len() < HISTORY_LEN {
        buf.insert(0, clean);
    }
}

fn read_proc_exe_path(pid: i32) -> String {
    let mut buf = [0u8; PROC_PIDPATHINFO_MAXSIZE as usize];
    let n = unsafe {
        proc_pidpath(
            pid,
            buf.as_mut_ptr().cast::<libc::c_void>(),
            PROC_PIDPATHINFO_MAXSIZE,
        )
    };
    if n <= 0 {
        return String::new();
    }
    let len = (n as usize).min(buf.len());
    String::from_utf8_lossy(&buf[..len])
        .trim_end_matches('\0')
        .to_owned()
}

fn classify_lock_reason(
    pid: i32,
    uid: u32,
    exe_path: &str,
    name: &str,
    my_pid: i32,
    my_uid: u32,
) -> Option<ProcessLockReason> {
    if pid == my_pid {
        Some(ProcessLockReason::SelfProcess)
    } else if is_protected_system_process(pid, exe_path, name) {
        Some(ProcessLockReason::SystemProcess)
    } else if uid != my_uid {
        Some(ProcessLockReason::OtherUser)
    } else {
        None
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ProcFdInfo {
    proc_fd: i32,
    proc_fdtype: u32,
}

#[inline]
fn read_i32_ne(buf: &[u8], off: usize) -> i32 {
    i32::from_ne_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

fn format_bind_addr(vflag: u8, addr: &[u8]) -> (&'static str, String) {
    if (vflag & INI_IPV6) != 0 && (vflag & INI_IPV4) == 0 {
        let octets: [u8; 16] = addr[..16].try_into().unwrap_or([0u8; 16]);
        let ip = std::net::Ipv6Addr::from(octets);
        if ip.is_unspecified() {
            ("IPv6", "*".into())
        } else {
            ("IPv6", format!("[{ip}]"))
        }
    } else {
        let ip = std::net::Ipv4Addr::new(addr[12], addr[13], addr[14], addr[15]);
        if ip.is_unspecified() {
            ("IPv4", "*".into())
        } else {
            ("IPv4", ip.to_string())
        }
    }
}

/// Zero-subprocess native listening-socket scanner using Darwin `libproc`
/// (`PROC_PIDLISTFDS` + `PROC_PIDFDSOCKETINFO`). Avoids forking `/usr/sbin/lsof`.
fn scan_listening_ports_for_pids(pids: &[i32]) -> Vec<PortEntry> {
    let mut map: HashMap<(i32, &'static str, u16), PortEntry> = HashMap::new();
    let fd_stride = size_of::<ProcFdInfo>() as i32;
    let mut fd_buf: Vec<ProcFdInfo> = Vec::with_capacity(64);
    let mut sock_buf = [0u8; SOCKET_FDINFO_SIZE];

    for &pid in pids {
        if pid <= 0 {
            continue;
        }
        let est = unsafe { proc_pidinfo(pid, PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0) };
        if est <= 0 {
            continue;
        }
        let cap = ((est / fd_stride) as usize)
            .clamp(16, 4096)
            .saturating_add(16);
        fd_buf.resize(cap, ProcFdInfo::default());
        let actual = unsafe {
            proc_pidinfo(
                pid,
                PROC_PIDLISTFDS,
                0,
                fd_buf.as_mut_ptr().cast::<libc::c_void>(),
                (fd_buf.len() * size_of::<ProcFdInfo>()) as i32,
            )
        };
        if actual <= 0 {
            continue;
        }
        let n_fds = (actual as usize) / size_of::<ProcFdInfo>();
        for fdi in &fd_buf[..n_fds] {
            if fdi.proc_fdtype != PROX_FDTYPE_SOCKET {
                continue;
            }
            let got = unsafe {
                proc_pidfdinfo(
                    pid,
                    fdi.proc_fd,
                    PROC_PIDFDSOCKETINFO,
                    sock_buf.as_mut_ptr().cast::<libc::c_void>(),
                    SOCKET_FDINFO_SIZE as i32,
                )
            };
            if got < SOCKET_FDINFO_SIZE as i32 {
                continue;
            }
            let soi_protocol = read_i32_ne(&sock_buf, 180);
            let soi_family = read_i32_ne(&sock_buf, 184);
            if soi_family != libc::AF_INET && soi_family != libc::AF_INET6 {
                continue;
            }
            let soi_kind = read_i32_ne(&sock_buf, 256);
            let raw_fport = read_i32_ne(&sock_buf, 264);
            let raw_lport = read_i32_ne(&sock_buf, 268);
            let lport = u16::from_be(raw_lport as u16);
            let fport = u16::from_be(raw_fport as u16);
            if lport == 0 {
                continue;
            }
            let proto = if soi_kind == SOCKINFO_TCP {
                let tcpsi_state = read_i32_ne(&sock_buf, 344);
                if tcpsi_state != TSI_S_LISTEN {
                    continue;
                }
                "TCP"
            } else if soi_kind == SOCKINFO_IN && soi_protocol == libc::IPPROTO_UDP && fport == 0 {
                "UDP"
            } else {
                continue;
            };
            let vflag = sock_buf[288];
            let (ip_ver, bind_addr) = format_bind_addr(vflag, &sock_buf[312..328]);
            let key = (pid, proto, lport);
            if let Some(existing) = map.get_mut(&key) {
                if existing.ip_version != ip_ver && existing.ip_version != "IPv4/6" {
                    existing.ip_version = "IPv4/6".into();
                }
                if bind_addr == "*" {
                    existing.bind_addr = "*".into();
                }
            } else {
                map.insert(
                    key,
                    PortEntry {
                        pid,
                        start_us: 0,
                        process_name: String::new(),
                        group_name: String::new(),
                        localized_name: None,
                        bundle_path: None,
                        proto: proto.into(),
                        ip_version: ip_ver.into(),
                        bind_addr,
                        port: lport,
                        lock_reason: None,
                    },
                );
            }
        }
    }

    let mut out: Vec<PortEntry> = map.into_values().collect();
    out.sort_by(|a, b| {
        a.port
            .cmp(&b.port)
            .then_with(|| a.proto.cmp(&b.proto))
            .then_with(|| a.pid.cmp(&b.pid))
    });
    out
}

fn start_micros(sec: u64, usec: u64) -> u64 {
    if sec == 0 || usec >= 1_000_000 {
        return 0;
    }
    sec.checked_mul(1_000_000)
        .and_then(|t| t.checked_add(usec))
        .unwrap_or(0)
}

fn live_info(pid: i32) -> Option<ProcBsdInfo> {
    let info_size = size_of::<ProcTaskAllInfo>() as i32;
    let mut info = std::mem::MaybeUninit::<ProcTaskAllInfo>::uninit();
    let got = unsafe {
        proc_pidinfo(
            pid,
            PROC_PIDTASKALLINFO,
            0,
            info.as_mut_ptr().cast::<libc::c_void>(),
            info_size,
        )
    };
    if got != info_size {
        return None;
    }
    let bsd = unsafe { info.assume_init() }.pbsd;
    (bsd.pbi_pid == pid as u32 && bsd.pbi_status != SZOMB).then_some(bsd)
}

fn same_start(expected: u64, current: u64) -> bool {
    expected != 0 && expected == current
}

fn current_start(pid: i32) -> u64 {
    live_info(pid).map_or(0, |b| start_micros(b.pbi_start_tvsec, b.pbi_start_tvusec))
}

fn bind_ports(
    ports: &mut Vec<PortEntry>,
    by_pid: &HashMap<i32, &ProcessDetail>,
    read: impl Fn(i32) -> u64,
) {
    ports.retain_mut(|entry| {
        let Some(d) = by_pid.get(&entry.pid) else {
            return false;
        };
        if !same_start(d.start_us, read(entry.pid)) {
            return false;
        }
        entry.start_us = d.start_us;
        entry.process_name = d.name.clone();
        entry.group_name = d.group_name.clone();
        entry.localized_name = d.localized_name.clone();
        entry.bundle_path = d.bundle_path.clone();
        entry.lock_reason = d.lock_reason;
        true
    });
}

fn retain_current_ports(ports: &mut Vec<PortEntry>, by_pid: &HashMap<i32, &ProcessDetail>) {
    ports.retain(|p| {
        by_pid
            .get(&p.pid)
            .is_some_and(|d| same_start(p.start_us, d.start_us))
    });
}

/// Recheck the selected process and optional listening socket before each attempt.
pub fn stop_process_verified(
    pid: i32,
    expected_start_us: u64,
    port: Option<(&str, u16)>,
    mode: StopMode,
) -> StopOutcome {
    let my_pid = unsafe { libc::getpid() };
    let my_uid = unsafe { libc::getuid() };
    if pid <= 1 || pid == my_pid {
        return StopOutcome::Locked {
            pid,
            reason: if pid == my_pid {
                ProcessLockReason::SelfProcess
            } else {
                ProcessLockReason::SystemProcess
            },
        };
    }
    let Some(bsd) = live_info(pid) else {
        return StopOutcome::AlreadyExited { pid };
    };
    if !same_start(
        expected_start_us,
        start_micros(bsd.pbi_start_tvsec, bsd.pbi_start_tvusec),
    ) {
        return StopOutcome::PidReused { pid };
    }
    let current = || {
        port.is_none_or(|(proto, number)| {
            scan_listening_ports_for_pids(&[pid])
                .iter()
                .any(|p| p.proto == proto && p.port == number)
        }) && same_start(expected_start_us, current_start(pid))
    };
    let mut name = c_buf_to_string(&bsd.pbi_name);
    if name.is_empty() {
        name = c_buf_to_string(&bsd.pbi_comm);
    }
    let exe_path = read_proc_exe_path(pid);
    if exe_path.is_empty() {
        return StopOutcome::PidReused { pid };
    }
    if let Some(reason) = classify_lock_reason(pid, bsd.pbi_uid, &exe_path, &name, my_pid, my_uid) {
        return StopOutcome::Locked { pid, reason };
    }

    let app_sent = objc2::rc::autoreleasepool(|_| {
        use objc2_app_kit::NSRunningApplication;
        let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) else {
            return false;
        };
        if !current() {
            return false;
        }
        match mode {
            StopMode::Graceful => app.terminate(),
            StopMode::Force => app.forceTerminate(),
        }
    });
    if app_sent {
        return StopOutcome::Stopped {
            pid,
            method: match mode {
                StopMode::Graceful => "terminate",
                StopMode::Force => "forceTerminate",
            },
        };
    }

    let sig = match mode {
        StopMode::Graceful => libc::SIGTERM,
        StopMode::Force => libc::SIGKILL,
    };
    if !current() {
        return StopOutcome::PidReused { pid };
    }
    let rc = unsafe { libc::kill(pid, sig) };
    if rc == 0 {
        StopOutcome::Stopped {
            pid,
            method: match mode {
                StopMode::Graceful => "SIGTERM",
                StopMode::Force => "SIGKILL",
            },
        }
    } else {
        match std::io::Error::last_os_error().raw_os_error() {
            Some(libc::ESRCH) => StopOutcome::AlreadyExited { pid },
            Some(libc::EPERM) => StopOutcome::PermissionDenied { pid },
            _ => StopOutcome::Failed {
                pid,
                message: std::io::Error::last_os_error().to_string(),
            },
        }
    }
}

#[derive(Clone)]
struct CachedProcMeta {
    exe_path: String,
    bundle_path: Option<String>,
    group_key: String,
    group_name: String,
    localized_name: Option<String>,
    lock_reason: Option<ProcessLockReason>,
}

pub struct TelemetrySampler {
    chip_name: String,
    mem_total_bytes: u64,
    tb: MachTimebaseInfo,
    smc: SmcClient,
    prev_cpu_ticks: Option<[u32; 4]>,
    prev_net: Option<(u64, u64, Instant)>,
    prev_disk_io: Option<(u64, u64, Instant)>,
    prev_pids: HashMap<(i32, u64), u64>,
    prev_pid_at: Option<Instant>,
    prev_mon_io: HashMap<(i32, u64), (u64, u64)>,
    prev_mon_io_at: Option<Instant>,
    prev_self_ticks: Option<(u64, Instant)>,
    cpu_history: Vec<f64>,
    gpu_history: Vec<f64>,
    mem_history: Vec<f64>,
    net_rx_history: Vec<f64>,
    net_tx_history: Vec<f64>,
    disk_read_history: Vec<f64>,
    disk_write_history: Vec<f64>,
    power_history: Vec<f64>,
    temp_history: Vec<f64>,
    snapshots_cache: Option<(Instant, Option<usize>)>,
    ports_cache: Option<(Instant, Vec<PortEntry>)>,
    disk_cache: Option<(Instant, DiskSpace)>,
    battery_cache: Option<(Instant, Option<BatteryInfo>)>,
    temp_cache: Option<(Instant, Option<f64>)>,
    peripherals_cache: Option<(Instant, Vec<PeripheralBattery>)>,
    proxy_cache: Option<(Instant, Option<String>)>,
    proc_meta_cache: HashMap<(i32, u64), CachedProcMeta>,
    bundle_display_names: HashMap<String, Option<String>>,
}

impl Default for TelemetrySampler {
    fn default() -> Self {
        let mut tb = MachTimebaseInfo { numer: 1, denom: 1 };
        unsafe {
            let _ = mach_timebase_info(&raw mut tb);
        }
        let now = Instant::now();
        let (rx, tx, _) = read_physical_network_counters();
        Self {
            chip_name: read_chip_name(),
            mem_total_bytes: read_mem_total_bytes(),
            tb,
            smc: SmcClient::default(),
            prev_cpu_ticks: read_cpu_ticks(),
            prev_net: Some((rx, tx, now)),
            prev_disk_io: read_disk_io_totals().map(|(r, w)| (r, w, now)),
            prev_pids: HashMap::new(),
            prev_pid_at: None,
            prev_mon_io: HashMap::new(),
            prev_mon_io_at: None,
            prev_self_ticks: None,
            cpu_history: Vec::with_capacity(HISTORY_LEN),
            gpu_history: Vec::with_capacity(HISTORY_LEN),
            mem_history: Vec::with_capacity(HISTORY_LEN),
            net_rx_history: Vec::with_capacity(HISTORY_LEN),
            net_tx_history: Vec::with_capacity(HISTORY_LEN),
            disk_read_history: Vec::with_capacity(HISTORY_LEN),
            disk_write_history: Vec::with_capacity(HISTORY_LEN),
            power_history: Vec::with_capacity(HISTORY_LEN),
            temp_history: Vec::with_capacity(HISTORY_LEN),
            snapshots_cache: None,
            ports_cache: None,
            disk_cache: None,
            battery_cache: None,
            temp_cache: None,
            peripherals_cache: None,
            proxy_cache: None,
            proc_meta_cache: HashMap::new(),
            bundle_display_names: HashMap::new(),
        }
    }
}

struct ProcessScan {
    top: Vec<ProcessEntry>,
    zombies: usize,
    zombie_parents: Vec<(String, usize)>,
    details: Vec<ProcessDetail>,
    total_processes: usize,
}

impl TelemetrySampler {
    /// Reset delta baselines after popover/monitor closes or sleeps so reopening never spikes.
    pub fn reset_deltas(&mut self) {
        self.prev_cpu_ticks = None;
        self.prev_net = None;
        self.prev_disk_io = None;
        self.prev_pids.clear();
        self.prev_pid_at = None;
        self.prev_mon_io.clear();
        self.prev_mon_io_at = None;
        self.prev_self_ticks = None;
    }

    pub fn invalidate_ports_cache(&mut self) {
        self.ports_cache = None;
    }

    pub fn invalidate_disk_cache(&mut self) {
        self.disk_cache = None;
    }

    /// Release monitor/popover-only caches when returning to background menu bar residency.
    pub fn trim_for_background(&mut self) {
        self.prev_pids.clear();
        self.prev_pids.shrink_to_fit();
        self.prev_pid_at = None;
        self.prev_mon_io.clear();
        self.prev_mon_io.shrink_to_fit();
        self.prev_mon_io_at = None;
        self.proc_meta_cache.clear();
        self.proc_meta_cache.shrink_to_fit();
        self.ports_cache = None;
        self.snapshots_cache = None;
        self.peripherals_cache = None;
        self.proxy_cache = None;
        if self.bundle_display_names.len() > 64 {
            self.bundle_display_names.clear();
            self.bundle_display_names.shrink_to_fit();
        }
    }

    fn resolve_bundle_display_name(&mut self, bundle_path: &str, raw_stem: &str) -> Option<String> {
        if let Some(cached) = self.bundle_display_names.get(bundle_path) {
            return cached.clone();
        }
        let found = objc2::rc::autoreleasepool(|_| {
            let ns_path = objc2_foundation::NSString::from_str(bundle_path);
            let disp = objc2_foundation::NSFileManager::defaultManager()
                .displayNameAtPath(&ns_path)
                .to_string();
            let clean = disp.strip_suffix(".app").unwrap_or(&disp).trim().to_owned();
            (!clean.is_empty() && !clean.eq_ignore_ascii_case(raw_stem)).then_some(clean)
        });
        if self.bundle_display_names.len() < MAX_DISPLAY_NAME_CACHE {
            self.bundle_display_names
                .insert(bundle_path.to_owned(), found.clone());
        }
        found
    }

    pub fn sample_disk_only(home: &Path) -> Option<DiskSpace> {
        disk(home)
    }

    /// Demand-driven low-wakeup sampler for custom menu bar attributes.
    /// Applies per-metric TTL caches (`disk`: 60s, `battery`: 10s, `temp`: 5s)
    /// and never enumerates processes or spawns subprocesses.
    pub fn sample_menubar_metrics(
        &mut self,
        home: &Path,
        metrics: MenuBarMetrics,
    ) -> (MenuBarSample, Option<DiskSpace>) {
        let now = Instant::now();
        let cpu_percent = metrics.has(MenuBarMetrics::CPU).then(|| {
            let (v, has_delta) = self.next_cpu_percent();
            if has_delta {
                push_history(&mut self.cpu_history, v);
            }
            v
        });
        let gpu_percent = metrics
            .has(MenuBarMetrics::GPU)
            .then(read_gpu_utilization_only)
            .flatten();
        if let Some(g) = gpu_percent {
            push_history(&mut self.gpu_history, g);
        }
        let mem_percent = metrics.has(MenuBarMetrics::MEM).then(|| {
            let (used, total) = read_memory_used_only(self.mem_total_bytes);
            let pct = if total > 0 {
                (used as f64 * 100.0 / total as f64).clamp(0.0, 100.0)
            } else {
                0.0
            };
            push_history(&mut self.mem_history, pct);
            pct
        });
        let (net_rx_per_sec, net_tx_per_sec) = if metrics.has(MenuBarMetrics::NET) {
            let (net, has_delta) = self.next_network(now);
            if has_delta {
                push_history(&mut self.net_rx_history, net.rx_bytes_per_sec as f64);
                push_history(&mut self.net_tx_history, net.tx_bytes_per_sec as f64);
            }
            (Some(net.rx_bytes_per_sec), Some(net.tx_bytes_per_sec))
        } else {
            (None, None)
        };
        let ds = if metrics.has(MenuBarMetrics::DISK) {
            let cached = self
                .disk_cache
                .as_ref()
                .filter(|(at, _)| now.duration_since(*at) < DISK_MENUBAR_TTL)
                .map(|(_, d)| *d);
            if let Some(d) = cached {
                Some(d)
            } else {
                let fresh = disk(home);
                if let Some(d) = fresh {
                    self.disk_cache = Some((now, d));
                }
                fresh
            }
        } else {
            None
        };
        let battery = if metrics.has(MenuBarMetrics::BATTERY) {
            let cached = self
                .battery_cache
                .as_ref()
                .filter(|(at, _)| now.duration_since(*at) < BATTERY_MENUBAR_TTL)
                .map(|(_, b)| b.clone());
            if let Some(b) = cached {
                b
            } else {
                let b = read_battery();
                if let Some(info) = b.as_ref() {
                    let w = info.system_power_watts.or(info.watts).unwrap_or(0.0);
                    push_history(&mut self.power_history, w);
                }
                self.battery_cache = Some((now, b.clone()));
                b
            }
        } else {
            None
        };
        let temp_c = if metrics.has(MenuBarMetrics::TEMP) {
            let cached = self
                .temp_cache
                .as_ref()
                .filter(|(at, _)| now.duration_since(*at) < TEMP_MENUBAR_TTL)
                .map(|(_, t)| *t);
            if let Some(t) = cached {
                t
            } else {
                let t = self.smc.read_temp_only();
                if let Some(tv) = t {
                    push_history(&mut self.temp_history, tv);
                }
                self.temp_cache = Some((now, t));
                t
            }
        } else {
            None
        };
        let (avail, total) = ds.map_or((0, 0), |d| (d.available, d.total));
        let health = compute_health(
            avail,
            total,
            cpu_percent.unwrap_or(0.0),
            mem_percent.unwrap_or(0.0),
            ThermalLevel::Nominal,
            None,
        );
        (
            MenuBarSample {
                cpu_percent,
                gpu_percent,
                mem_percent,
                net_rx_per_sec,
                net_tx_per_sec,
                disk_free_bytes: ds.map(|d| d.available),
                battery,
                temp_c,
                alert: health.alert,
            },
            ds,
        )
    }

    fn next_cpu_percent(&mut self) -> (f64, bool) {
        let Some(cur) = read_cpu_ticks() else {
            return (0.0, false);
        };
        let (pct, has_delta) = if let Some(prev) = self.prev_cpu_ticks {
            let user = cur[0].wrapping_sub(prev[0]) as u64;
            let sys = cur[1].wrapping_sub(prev[1]) as u64;
            let idle = cur[2].wrapping_sub(prev[2]) as u64;
            let nice = cur[3].wrapping_sub(prev[3]) as u64;
            let busy = user + sys + nice;
            let total = busy + idle;
            if total == 0 {
                (0.0, false)
            } else {
                ((busy as f64 * 100.0 / total as f64).clamp(0.0, 100.0), true)
            }
        } else {
            (0.0, false)
        };
        self.prev_cpu_ticks = Some(cur);
        (pct, has_delta)
    }

    fn next_network(&mut self, now: Instant) -> (NetworkInfo, bool) {
        let (rx, tx, interface) = read_physical_network_counters();
        let (rx_rate, tx_rate, has_delta) = if let Some((prev_rx, prev_tx, at)) = self.prev_net {
            let dt = now.duration_since(at).as_secs_f64();
            if dt > 0.1 && now.duration_since(at) <= STALE_GAP && rx >= prev_rx && tx >= prev_tx {
                (
                    ((rx - prev_rx) as f64 / dt) as u64,
                    ((tx - prev_tx) as f64 / dt) as u64,
                    true,
                )
            } else {
                (0, 0, false)
            }
        } else {
            (0, 0, false)
        };
        self.prev_net = Some((rx, tx, now));
        (
            NetworkInfo {
                rx_bytes_per_sec: rx_rate,
                tx_bytes_per_sec: tx_rate,
                interface,
            },
            has_delta,
        )
    }

    fn next_disk_io(&mut self, now: Instant) -> (DiskIoInfo, bool) {
        let Some((r_tot, w_tot)) = read_disk_io_totals() else {
            return (DiskIoInfo::default(), false);
        };
        let (r_rate, w_rate, has_delta) = if let Some((pr, pw, at)) = self.prev_disk_io {
            let dt = now.duration_since(at).as_secs_f64();
            if dt > 0.1 && now.duration_since(at) <= STALE_GAP && r_tot >= pr && w_tot >= pw {
                (
                    ((r_tot - pr) as f64 / dt) as u64,
                    ((w_tot - pw) as f64 / dt) as u64,
                    true,
                )
            } else {
                (0, 0, false)
            }
        } else {
            (0, 0, false)
        };
        self.prev_disk_io = Some((r_tot, w_tot, now));
        (
            DiskIoInfo {
                read_bytes_per_sec: r_rate,
                write_bytes_per_sec: w_rate,
            },
            has_delta,
        )
    }

    fn next_processes(&mut self, now: Instant, include_details: bool) -> ProcessScan {
        let dt_ns = self
            .prev_pid_at
            .filter(|&at| now.duration_since(at) <= STALE_GAP)
            .map(|at| now.duration_since(at).as_nanos() as f64)
            .filter(|&ns| ns > 100_000_000.0);
        let io_dt_s = self
            .prev_mon_io_at
            .filter(|&at| now.duration_since(at) <= STALE_GAP)
            .map(|at| now.duration_since(at).as_secs_f64())
            .filter(|&s| s > 0.1);

        let est_bytes = unsafe { proc_listpids(PROC_ALL_PIDS, 0, std::ptr::null_mut(), 0) };
        if est_bytes <= 0 {
            return ProcessScan {
                top: Vec::new(),
                zombies: 0,
                zombie_parents: Vec::new(),
                details: Vec::new(),
                total_processes: 0,
            };
        }
        let pid_cap = ((est_bytes as usize) / size_of::<i32>()).saturating_add(64);
        let mut pids = vec![0i32; pid_cap];
        let actual = unsafe {
            proc_listpids(
                PROC_ALL_PIDS,
                0,
                pids.as_mut_ptr().cast::<libc::c_void>(),
                (pids.len() * size_of::<i32>()) as i32,
            )
        };
        if actual <= 0 {
            return ProcessScan {
                top: Vec::new(),
                zombies: 0,
                zombie_parents: Vec::new(),
                details: Vec::new(),
                total_processes: 0,
            };
        }
        let count = (actual as usize) / size_of::<i32>();
        let mut next_pids = HashMap::with_capacity(count);
        let mut next_io: HashMap<(i32, u64), (u64, u64)> = if include_details {
            HashMap::with_capacity(count)
        } else {
            HashMap::new()
        };
        let mut next_meta: HashMap<(i32, u64), CachedProcMeta> = if include_details {
            HashMap::with_capacity(count)
        } else {
            HashMap::new()
        };
        let mut pid_names: HashMap<i32, String> = HashMap::with_capacity(count);
        let mut zombie_ppids: Vec<i32> = Vec::new();
        let mut entries = Vec::with_capacity(count.min(256));
        let mut details = Vec::with_capacity(if include_details { count.min(512) } else { 0 });
        let mut zombies = 0usize;
        let info_size = size_of::<ProcTaskAllInfo>() as i32;
        let my_pid = unsafe { libc::getpid() };
        let my_uid = unsafe { libc::getuid() };

        for &pid in &pids[..count] {
            if pid <= 0 {
                continue;
            }
            let mut info = std::mem::MaybeUninit::<ProcTaskAllInfo>::uninit();
            let got = unsafe {
                proc_pidinfo(
                    pid,
                    PROC_PIDTASKALLINFO,
                    0,
                    info.as_mut_ptr().cast::<libc::c_void>(),
                    info_size,
                )
            };
            if got != info_size {
                continue;
            }
            let info = unsafe { info.assume_init() };
            let mut name = c_buf_to_string(&info.pbsd.pbi_name);
            if name.is_empty() {
                name = c_buf_to_string(&info.pbsd.pbi_comm);
            }
            if info.pbsd.pbi_status == SZOMB {
                zombies += 1;
                zombie_ppids.push(info.pbsd.pbi_ppid as i32);
                continue;
            }
            if !name.is_empty() {
                pid_names.insert(pid, name.clone());
            }
            let total_ticks = info
                .ptinfo
                .pti_total_user
                .saturating_add(info.ptinfo.pti_total_system);
            let total_ns = timebase_to_ns(total_ticks, self.tb);
            let start_us = start_micros(info.pbsd.pbi_start_tvsec, info.pbsd.pbi_start_tvusec);
            let meta_key = (pid, start_us);
            next_pids.insert(meta_key, total_ns);

            let cpu_percent = match (dt_ns, self.prev_pids.get(&meta_key)) {
                (Some(dt), Some(&prev_ns)) if total_ns >= prev_ns => {
                    ((total_ns - prev_ns) as f64 / dt) * 100.0
                }
                _ => 0.0,
            };
            if name.is_empty() {
                continue;
            }
            let mut mem_bytes = info.ptinfo.pti_resident_size;
            if include_details {
                let meta = if let Some(cached) = self.proc_meta_cache.get(&meta_key) {
                    cached.clone()
                } else {
                    let exe_path = read_proc_exe_path(pid);
                    let bundle_pb = (!exe_path.is_empty())
                        .then(|| enclosing_app_bundle(Path::new(&exe_path)))
                        .flatten();
                    let (bundle_path, group_key, group_name, localized_name) =
                        if let Some(bp) = bundle_pb {
                            let gname = app_bundle_display_name(&bp);
                            let gkey = bp.to_string_lossy().into_owned();
                            let loc = self.resolve_bundle_display_name(&gkey, &gname);
                            (Some(gkey.clone()), gkey, gname, loc)
                        } else {
                            let gkey = if !exe_path.is_empty() {
                                exe_path.clone()
                            } else {
                                format!("name:{name}")
                            };
                            (None, gkey, name.clone(), None)
                        };
                    let lock_reason = classify_lock_reason(
                        pid,
                        info.pbsd.pbi_uid,
                        &exe_path,
                        &name,
                        my_pid,
                        my_uid,
                    );
                    CachedProcMeta {
                        exe_path,
                        bundle_path,
                        group_key,
                        group_name,
                        localized_name,
                        lock_reason,
                    }
                };
                next_meta.insert(meta_key, meta.clone());
                let (mut disk_read_bps, mut disk_write_bps) = (0u64, 0u64);
                let mut rusage = RusageInfoV4::default();
                let rrc = unsafe {
                    proc_pid_rusage(
                        pid,
                        RUSAGE_INFO_V4,
                        (&raw mut rusage).cast::<libc::c_void>(),
                    )
                };
                if rrc == 0 {
                    if rusage.ri_phys_footprint > 0 {
                        mem_bytes = rusage.ri_phys_footprint;
                    }
                    let rd = rusage.ri_diskio_bytesread;
                    let wr = rusage.ri_diskio_byteswritten;
                    next_io.insert(meta_key, (rd, wr));
                    if let (Some(dt), Some(&(prd, pwr))) =
                        (io_dt_s, self.prev_mon_io.get(&meta_key))
                    {
                        if rd >= prd {
                            disk_read_bps = ((rd - prd) as f64 / dt) as u64;
                        }
                        if wr >= pwr {
                            disk_write_bps = ((wr - pwr) as f64 / dt) as u64;
                        }
                    }
                }
                details.push(ProcessDetail {
                    pid,
                    ppid: info.pbsd.pbi_ppid as i32,
                    uid: info.pbsd.pbi_uid,
                    start_us,
                    name: name.clone(),
                    exe_path: meta.exe_path,
                    bundle_path: meta.bundle_path,
                    group_key: meta.group_key,
                    group_name: meta.group_name,
                    localized_name: meta.localized_name,
                    cpu_percent,
                    resident_bytes: mem_bytes,
                    disk_read_bps,
                    disk_write_bps,
                    thread_count: info.ptinfo.pti_threadnum.max(0) as u32,
                    lock_reason: meta.lock_reason,
                });
            }
            entries.push(ProcessEntry {
                pid,
                name,
                cpu_percent,
                resident_bytes: mem_bytes,
            });
        }

        let total_processes = entries.len();
        let mut parent_counts: HashMap<String, usize> = HashMap::new();
        for ppid in zombie_ppids {
            let pname = pid_names
                .get(&ppid)
                .cloned()
                .unwrap_or_else(|| format!("PID {ppid}"));
            *parent_counts.entry(pname).or_default() += 1;
        }
        let mut zombie_parents: Vec<(String, usize)> = parent_counts.into_iter().collect();
        zombie_parents.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        zombie_parents.truncate(3);

        self.prev_pids = next_pids;
        self.prev_pid_at = Some(now);
        if include_details {
            self.prev_mon_io = next_io;
            self.prev_mon_io_at = Some(now);
            self.proc_meta_cache = next_meta;
        }

        if !include_details {
            // Refine only candidate popover rows with Activity Monitor's phys_footprint metric.
            let mut order: Vec<usize> = (0..entries.len()).collect();
            let mut refined = vec![false; entries.len()];
            order.sort_by(|&a, &b| entries[b].resident_bytes.cmp(&entries[a].resident_bytes));
            for &idx in order.iter().take(24) {
                refined[idx] = true;
            }
            if dt_ns.is_some() {
                order.sort_by(|&a, &b| {
                    entries[b]
                        .cpu_percent
                        .total_cmp(&entries[a].cpu_percent)
                        .then_with(|| entries[b].resident_bytes.cmp(&entries[a].resident_bytes))
                });
                for &idx in order.iter().take(10) {
                    refined[idx] = true;
                }
            }
            for (idx, flag) in refined.into_iter().enumerate() {
                if !flag {
                    continue;
                }
                let mut rusage = RusageInfoV4::default();
                let rrc = unsafe {
                    proc_pid_rusage(
                        entries[idx].pid,
                        RUSAGE_INFO_V4,
                        (&raw mut rusage).cast::<libc::c_void>(),
                    )
                };
                if rrc == 0 && rusage.ri_phys_footprint > 0 {
                    entries[idx].resident_bytes = rusage.ri_phys_footprint;
                }
            }
        }

        // Keep union of top 6 by CPU% and top 6 by memory so popover can switch sort instantaneously.
        let mut by_cpu = entries.clone();
        if dt_ns.is_some() {
            by_cpu.sort_by(|a, b| {
                b.cpu_percent
                    .total_cmp(&a.cpu_percent)
                    .then_with(|| b.resident_bytes.cmp(&a.resident_bytes))
            });
        } else {
            by_cpu.sort_by(|a, b| b.resident_bytes.cmp(&a.resident_bytes));
        }
        entries.sort_by(|a, b| b.resident_bytes.cmp(&a.resident_bytes));
        let mut merged: Vec<ProcessEntry> = Vec::with_capacity(12);
        for item in by_cpu
            .into_iter()
            .take(6)
            .chain(entries.into_iter().take(6))
        {
            if !merged.iter().any(|x| x.pid == item.pid) {
                merged.push(item);
            }
        }
        ProcessScan {
            top: merged,
            zombies,
            zombie_parents,
            details,
            total_processes,
        }
    }

    fn next_self_rusage(&mut self, now: Instant) -> SelfRusage {
        let (footprint, raw_ticks) = read_self_rusage_raw();
        let cpu_percent = match self.prev_self_ticks {
            Some((prev_ticks, at)) if now.duration_since(at) <= STALE_GAP => {
                let dt_ns = now.duration_since(at).as_nanos() as f64;
                if dt_ns > 100_000_000.0 && raw_ticks >= prev_ticks {
                    let delta_ns = timebase_to_ns(raw_ticks - prev_ticks, self.tb) as f64;
                    (delta_ns / dt_ns * 100.0).clamp(0.0, 400.0)
                } else {
                    0.0
                }
            }
            _ => 0.0,
        };
        self.prev_self_ticks = Some((raw_ticks, now));
        SelfRusage {
            phys_footprint_bytes: footprint,
            cpu_percent,
        }
    }

    pub fn sample_full(&mut self, home: &Path, include_snapshots: bool) -> SystemSnapshot {
        self.sample_full_inner(home, include_snapshots, false).0
    }

    pub fn sample_monitor(
        &mut self,
        home: &Path,
        include_ports: bool,
        fast_ports: bool,
    ) -> MonitorSnapshot {
        let now = Instant::now();
        let (system, details, total_processes) = self.sample_full_inner(home, false, true);

        let proc_by_pid: HashMap<i32, &ProcessDetail> =
            details.iter().map(|d| (d.pid, d)).collect();
        let ttl = if fast_ports {
            PORTS_FAST_TTL
        } else {
            PORTS_SLOW_TTL
        };

        let (mut ports, ports_loaded, ports_error) = if include_ports {
            let fresh = self
                .ports_cache
                .as_ref()
                .is_some_and(|(at, _)| now.duration_since(*at) < ttl);
            if fresh {
                let (_, cached) = self.ports_cache.as_ref().unwrap();
                (cached.clone(), true, None)
            } else {
                let live_pids: Vec<i32> = details.iter().map(|d| d.pid).collect();
                let mut scanned = scan_listening_ports_for_pids(&live_pids);
                bind_ports(&mut scanned, &proc_by_pid, current_start);
                self.ports_cache = Some((now, scanned.clone()));
                (scanned, true, None)
            }
        } else if let Some((_, cached)) = self.ports_cache.as_ref() {
            (cached.clone(), true, None)
        } else {
            (Vec::new(), false, None)
        };

        // Cached sockets belong exclusively to their original process incarnation.
        retain_current_ports(&mut ports, &proc_by_pid);
        let groups = aggregate_process_groups(details, &ports);
        MonitorSnapshot {
            system,
            groups,
            ports,
            total_processes,
            ports_loaded,
            ports_error,
        }
    }

    fn sample_full_inner(
        &mut self,
        home: &Path,
        include_snapshots: bool,
        include_details: bool,
    ) -> (SystemSnapshot, Vec<ProcessDetail>, usize) {
        let now = Instant::now();
        if self
            .prev_pid_at
            .is_some_and(|at| now.duration_since(at) > STALE_GAP)
        {
            self.reset_deltas();
        }
        let (cpu_percent, has_cpu_delta) = self.next_cpu_percent();
        if has_cpu_delta {
            push_history(&mut self.cpu_history, cpu_percent);
        }

        let load_avg_1m = read_load_avg_1m();
        let uptime_secs = read_uptime_secs();
        let (cpu_temp_c, fan_rpm, fan_count) = self.smc.read_temp_and_fan();
        self.temp_cache = Some((now, cpu_temp_c));
        let gpu = read_gpu();
        let gpu_pct = gpu
            .as_ref()
            .and_then(|g| g.utilization_percent)
            .unwrap_or(0.0);
        push_history(&mut self.gpu_history, gpu_pct);

        let thermal = read_thermal_level();
        let (mem_used_bytes, mem_total_bytes, memory) = read_memory_full(self.mem_total_bytes);
        let mem_pct = if mem_total_bytes > 0 {
            (mem_used_bytes as f64 * 100.0 / mem_total_bytes as f64).clamp(0.0, 100.0)
        } else {
            0.0
        };
        push_history(&mut self.mem_history, mem_pct);

        let battery = read_battery();
        self.battery_cache = Some((now, battery.clone()));
        let power_w = battery
            .as_ref()
            .and_then(|b| b.system_power_watts.or(b.watts))
            .unwrap_or(0.0);
        push_history(&mut self.power_history, power_w);
        if let Some(t) = cpu_temp_c {
            push_history(&mut self.temp_history, t);
        }

        let peripherals = {
            let cached = self
                .peripherals_cache
                .as_ref()
                .filter(|(at, _)| now.duration_since(*at) < PERIPHERAL_TTL)
                .map(|(_, v)| v.clone());
            if let Some(v) = cached {
                v
            } else {
                let fresh = read_peripheral_batteries();
                self.peripherals_cache = Some((now, fresh.clone()));
                fresh
            }
        };
        let proxy_label = {
            let cached = self
                .proxy_cache
                .as_ref()
                .filter(|(at, _)| now.duration_since(*at) < PROXY_TTL)
                .map(|(_, v)| v.clone());
            if let Some(v) = cached {
                v
            } else {
                let fresh = read_proxy_label();
                self.proxy_cache = Some((now, fresh.clone()));
                fresh
            }
        };
        let (network, has_net_delta) = self.next_network(now);
        if has_net_delta {
            push_history(&mut self.net_rx_history, network.rx_bytes_per_sec as f64);
            push_history(&mut self.net_tx_history, network.tx_bytes_per_sec as f64);
        }

        let (disk_io, has_disk_delta) = self.next_disk_io(now);
        if has_disk_delta {
            push_history(
                &mut self.disk_read_history,
                disk_io.read_bytes_per_sec as f64,
            );
            push_history(
                &mut self.disk_write_history,
                disk_io.write_bytes_per_sec as f64,
            );
        }

        let ProcessScan {
            top: top_processes,
            zombies: zombie_count,
            zombie_parents,
            details,
            total_processes,
        } = self.next_processes(now, include_details);
        let self_rusage = self.next_self_rusage(now);

        let ds = {
            let cached = self
                .disk_cache
                .as_ref()
                .filter(|(at, _)| now.duration_since(*at) < DISK_MENUBAR_TTL)
                .map(|(_, d)| *d);
            if let Some(d) = cached {
                Some(d)
            } else {
                let fresh = disk(home);
                if let Some(d) = fresh {
                    self.disk_cache = Some((now, d));
                }
                fresh
            }
        };
        // Volume capacity cannot tell us which files are apps or caches.
        // Reclaimable estimates come from the separate, read-only scan.
        let storage = ds.map(|d| StorageBreakdown {
            total: d.total,
            available: d.available,
            immediate: d.immediate,
            purgeable: d.available.saturating_sub(d.immediate),
        });

        let local_apfs_snapshots = if include_snapshots {
            let cached_fresh = self
                .snapshots_cache
                .as_ref()
                .is_some_and(|(at, _)| now.duration_since(*at) < SNAPSHOT_TTL);
            if cached_fresh {
                self.snapshots_cache.as_ref().and_then(|(_, v)| *v)
            } else {
                let val = count_local_apfs_snapshots();
                self.snapshots_cache = Some((now, val));
                val
            }
        } else {
            self.snapshots_cache.as_ref().and_then(|(_, v)| *v)
        };

        let (disk_avail, disk_total) = ds.map_or((0, 0), |d| (d.available, d.total));
        let health = compute_health(
            disk_avail,
            disk_total,
            cpu_percent,
            mem_pct,
            thermal,
            top_processes.first(),
        );

        (
            SystemSnapshot {
                chip_name: self.chip_name.clone(),
                proxy_label,
                cpu_percent,
                cpu_history: self.cpu_history.clone(),
                gpu_history: self.gpu_history.clone(),
                mem_history: self.mem_history.clone(),
                net_rx_history: self.net_rx_history.clone(),
                net_tx_history: self.net_tx_history.clone(),
                disk_read_history: self.disk_read_history.clone(),
                disk_write_history: self.disk_write_history.clone(),
                power_history: self.power_history.clone(),
                temp_history: self.temp_history.clone(),
                gpu,
                load_avg_1m,
                uptime_secs,
                cpu_temp_c,
                fan_rpm,
                fan_count,
                thermal,
                mem_used_bytes,
                mem_total_bytes,
                memory,
                storage,
                disk_io,
                battery,
                peripherals,
                network,
                top_processes,
                zombie_count,
                zombie_parents,
                self_rusage,
                local_apfs_snapshots,
                health,
            },
            details,
            total_processes,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_darwin_telemetry_collects_valid_bounds() {
        let home = std::env::home_dir().unwrap();
        let mut sampler = TelemetrySampler::default();
        let snap1 = sampler.sample_full(&home, false);
        assert!(snap1.cpu_history.len() <= HISTORY_LEN);
        let mut snap = snap1;
        // Darwin can serve several identical CPU tick snapshots. Network
        // deltas independently require an interval greater than 100 ms.
        let deadline = Instant::now() + Duration::from_secs(4);
        while (snap.cpu_history.is_empty() || snap.net_rx_history.is_empty())
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(250));
            snap = sampler.sample_full(&home, false);
        }
        assert!(snap.mem_total_bytes > 0);
        assert!(snap.mem_used_bytes <= snap.mem_total_bytes);
        assert!(snap.uptime_secs > 0);
        assert!((0.0..=100.0).contains(&snap.cpu_percent));
        assert_eq!(snap.cpu_history.len(), HISTORY_LEN);
        assert!(snap.self_rusage.phys_footprint_bytes > 0);
        assert!(snap.storage.is_some());
        assert!(snap.health.score <= 100);
        if let Some(t) = snap.cpu_temp_c {
            assert!((15.0..=115.0).contains(&t));
        }
        if let Some(rpm) = snap.fan_rpm {
            assert!(rpm <= 12000);
        }
        assert!(snap.memory.swap_used_bytes <= snap.memory.swap_total_bytes);
        assert!(snap.memory.active_bytes <= snap.mem_total_bytes);
        assert_eq!(snap.gpu_history.len(), HISTORY_LEN);
        assert_eq!(snap.mem_history.len(), HISTORY_LEN);
        assert_eq!(snap.net_rx_history.len(), HISTORY_LEN);

        let mon = sampler.sample_monitor(&home, true, true);
        assert!(mon.total_processes > 10);
        assert!(!mon.groups.is_empty());
        assert!(mon.ports_loaded);

        let my_pid = unsafe { libc::getpid() };
        let self_mem = mon
            .groups
            .iter()
            .flat_map(|g| g.children.iter())
            .find(|c| c.pid == my_pid)
            .map(|c| c.resident_bytes)
            .expect("current test process present in monitor snapshot");
        let self_limit = mon
            .system
            .self_rusage
            .phys_footprint_bytes
            .max(16 * 1024 * 1024)
            .saturating_mul(4);
        assert!(self_mem > 0 && self_mem <= self_limit);

        // Verify self-lock prevents Tido from ever stopping itself.
        let self_res =
            stop_process_verified(unsafe { libc::getpid() }, 0, None, StopMode::Graceful);
        assert_eq!(
            self_res,
            StopOutcome::Locked {
                pid: unsafe { libc::getpid() },
                reason: ProcessLockReason::SelfProcess,
            }
        );
    }

    #[test]
    fn same_second_reuse_and_missing_identity_never_reassign_cached_sockets() {
        let id = start_micros(100, 123);
        assert!(!same_start(id, start_micros(100, 124)));
        assert!(!same_start(0, 0));
        assert_eq!(start_micros(0, 10), 0);
        let mut detail = ProcessDetail {
            pid: 123,
            ppid: 1,
            uid: 501,
            start_us: id,
            name: "fixture".into(),
            exe_path: "/tmp/fixture".into(),
            bundle_path: None,
            group_key: "test".into(),
            group_name: "fixture".into(),
            localized_name: None,
            cpu_percent: 0.,
            resident_bytes: 0,
            disk_read_bps: 0,
            disk_write_bps: 0,
            thread_count: 1,
            lock_reason: None,
        };
        let mut ports = crate::core::telemetry::parse_lsof_ports(
            "p123\ncfixture\nf1\nPTCP\nn127.0.0.1:8080\n",
            "TCP",
        );
        let live = HashMap::from([(123, &detail)]);
        bind_ports(&mut ports, &live, |_| id);
        assert_eq!(ports.len(), 1);
        retain_current_ports(&mut ports, &live);
        assert_eq!(ports[0].start_us, id);
        detail.start_us += 1;
        retain_current_ports(&mut ports, &HashMap::from([(123, &detail)]));
        assert!(ports.is_empty());
    }

    #[test]
    fn native_libproc_ports_detects_local_tcp_listener_without_lsof() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let my_pid = unsafe { libc::getpid() };
        let ports = scan_listening_ports_for_pids(&[my_pid]);
        assert!(
            ports
                .iter()
                .any(|p| p.pid == my_pid && p.proto == "TCP" && p.port == port),
            "expected native libproc to detect TCP :{port} on pid {my_pid}, got {ports:?}"
        );
        drop(listener);
    }
}
