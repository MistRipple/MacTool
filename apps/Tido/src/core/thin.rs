//! Pure-Rust Mach-O Universal binary inspector, quick popover reclaimable estimator,
//! and signature-preserving reversible app thinner (zero `lipo` / Xcode CLT dependency).

#[cfg(any(target_arch = "aarch64", test))]
use std::collections::HashMap;
#[cfg(target_arch = "aarch64")]
use std::collections::HashSet;
use std::fs::{self, File};
#[cfg(any(target_arch = "aarch64", test))]
use std::io::{Read, Write};
#[cfg(target_arch = "aarch64")]
use std::os::unix::fs::MetadataExt;
#[cfg(any(target_arch = "aarch64", test))]
use std::os::unix::fs::PermissionsExt;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
#[cfg(target_arch = "aarch64")]
use std::time::Duration;

#[cfg(any(target_arch = "aarch64", test))]
use objc2_foundation::{
    NSData, NSDictionary, NSPropertyListMutabilityOptions, NSPropertyListSerialization, NSString,
};

use crate::core::i18n::Lang;
use crate::core::scan::{self, Scope};
use crate::core::telemetry::ReclaimableSummary;
#[cfg(target_arch = "aarch64")]
use crate::core::{Kind, cleanup, exact};
use crate::core::{Mode, Progress, Row, size};
use crate::platform;
#[cfg(target_arch = "aarch64")]
use mistkit::filesystem::{self, Identity, Stage};

const CPU_TYPE_ARM64: u32 = 0x0100_000c;
const CPU_TYPE_X86_64: u32 = 0x0100_0007;
#[cfg(any(target_arch = "aarch64", test))]
const CPU_TYPE_X86: u32 = 0x0000_0007;
const FAT_MAGIC_32: u32 = 0xcafe_babe;
const FAT_MAGIC_64: u32 = 0xcafe_babf;
#[cfg(any(target_arch = "aarch64", test))]
const MH_MAGIC_64_LE: [u8; 4] = [0xcf, 0xfa, 0xed, 0xfe];
const MAX_FAT_ARCHES: u32 = 16;
const MAX_INSPECT_DEPTH: usize = 5;
const MAX_INSPECT_FILES: usize = 256;
#[cfg(target_arch = "aarch64")]
const MAX_SLIM_DEPTH: usize = 10;
#[cfg(target_arch = "aarch64")]
const MAX_SLIM_FILES: usize = 2048;

const NOTE_PREFIX: &str = "tido:universal:";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UniversalAppInfo {
    pub path: PathBuf,
    pub reclaimable_bytes: u64,
    pub protected_app_store: bool,
    pub fat_file_count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlimPlan {
    pub app: PathBuf,
    pub bundle_id: String,
    pub team_id: String,
    pub files: Vec<(PathBuf, u64)>,
    pub estimated_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SlimError {
    UnsupportedHostArch,
    ProtectedApp,
    AppStoreApp,
    RosettaPreferred,
    NotOwnedByUser,
    ParentNotWritable,
    AppRunning,
    UsageUnknown,
    NotDeveloperIdSigned,
    InvalidSignature(String),
    GatekeeperFailed,
    NothingToThin,
    Cancelled,
    ChangedSinceScan,
    StageFailed(String),
    ThinFailed(String),
    RestoreFailed(PathBuf, String),
    TrashFailed(String),
    SwapFailed(String),
}

impl SlimError {
    pub fn describe(&self, lang: Lang) -> String {
        match self {
            Self::UnsupportedHostArch => lang
                .t(
                    "仅在 Apple Silicon Mac 上支持移除 Intel 代码",
                    "Removing Intel slices is only supported on Apple Silicon Macs",
                )
                .into(),
            Self::ProtectedApp => lang
                .t("该应用受保护，已跳过瘦身", "Protected app; skipped")
                .into(),
            Self::AppStoreApp => lang
                .t(
                    "App Store 应用受平台签名保护，不支持瘦身",
                    "App Store apps are protected and cannot be thinned",
                )
                .into(),
            Self::RosettaPreferred => lang
                .t(
                    "该应用已设为“使用 Rosetta 打开”，已跳过",
                    "App is set to Open using Rosetta; skipped",
                )
                .into(),
            Self::NotOwnedByUser => lang
                .t(
                    "应用包含非当前用户拥有的文件，已跳过",
                    "App contains files owned by another user; skipped",
                )
                .into(),
            Self::ParentNotWritable => lang
                .t(
                    "应用所在目录不可写入，无法安全替换",
                    "Parent folder is not writable",
                )
                .into(),
            Self::AppRunning => lang
                .t(
                    "应用或其文件正在使用，请先退出相关程序",
                    "App or its files are in use. Quit the related programs first.",
                )
                .into(),
            Self::UsageUnknown => crate::core::cleanup::SkipReason::UsageUnknown.describe(lang),
            Self::NotDeveloperIdSigned => lang
                .t(
                    "仅支持带 Developer ID 签名的通用应用",
                    "Only Developer ID-signed Universal apps are supported",
                )
                .into(),
            Self::InvalidSignature(detail) => format!(
                "{}: {detail}",
                lang.t("代码签名校验未通过", "Code signature check failed")
            ),
            Self::GatekeeperFailed => lang
                .t(
                    "Gatekeeper 公证校验未通过，已保留原应用",
                    "Gatekeeper check failed; original app kept",
                )
                .into(),
            Self::NothingToThin => lang
                .t(
                    "未发现可安全移除的非本机架构切片",
                    "No safely removable Intel slices found",
                )
                .into(),
            Self::Cancelled => lang
                .t(
                    "已取消应用瘦身，原应用未变动",
                    "App slimming cancelled; original app untouched",
                )
                .into(),
            Self::ChangedSinceScan => lang
                .t(
                    "应用在检查期间已变更，请重新扫描",
                    "App changed during verification; rescan required",
                )
                .into(),
            Self::StageFailed(e) => {
                format!("{}: {e}", lang.t("准备临时副本失败", "Staging failed"))
            }
            Self::ThinFailed(e) => {
                format!("{}: {e}", lang.t("提取架构切片失败", "Thinning failed"))
            }
            Self::RestoreFailed(p, e) => format!(
                "{} {}\n{e}",
                lang.t(
                    "无法自动回滚，请检查保留的备份位置",
                    "Rollback failed. Check the retained backup at"
                ),
                p.display(),
            ),
            Self::TrashFailed(e) => format!(
                "{}: {e}",
                lang.t(
                    "移动至废纸篓失败，已恢复原应用",
                    "Trash failed. Original restored"
                )
            ),
            Self::SwapFailed(e) => format!(
                "{}: {e}",
                lang.t("无法安全替换应用", "Could not safely replace the app")
            ),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlimOutcome {
    pub app: PathBuf,
    pub saved_bytes: u64,
    pub files_thinned: usize,
}

pub fn format_universal_note(info: &UniversalAppInfo) -> String {
    let flag = u8::from(info.protected_app_store);
    format!("{NOTE_PREFIX}{}:{flag}", info.reclaimable_bytes)
}

pub fn parse_universal_note(note: &str) -> Option<(u64, bool)> {
    let rest = note.strip_prefix(NOTE_PREFIX)?;
    let (bytes_s, flag_s) = rest.split_once(':')?;
    let bytes = bytes_s.parse::<u64>().ok()?;
    let protected = match flag_s {
        "1" => true,
        "0" => false,
        _ => return None,
    };
    Some((bytes, protected))
}

#[inline]
fn be_u32(bytes: &[u8]) -> u32 {
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

#[inline]
fn be_u64(bytes: &[u8]) -> u64 {
    u64::from_be_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ])
}

struct FatSlice {
    cpu_type: u32,
    #[cfg(any(target_arch = "aarch64", test))]
    offset: u64,
    size: u64,
}

fn read_fat_slices(path: &Path) -> Option<(u64, Vec<FatSlice>)> {
    let f = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let meta = f.metadata().ok()?;
    if !meta.is_file() || scan::cloud(&meta) {
        return None;
    }
    let file_len = meta.len();
    if file_len < 64 {
        return None;
    }
    let mut header = [0u8; 8];
    f.read_exact_at(&mut header, 0).ok()?;
    let magic = be_u32(&header[0..4]);
    let entry_width = match magic {
        FAT_MAGIC_32 => 20usize,
        FAT_MAGIC_64 => 32usize,
        _ => return None,
    };
    let nfat = be_u32(&header[4..8]);
    // Disambiguate Java bytecode (`0xcafebabe` followed by minor/major class version >= 45).
    if !(2..=MAX_FAT_ARCHES).contains(&nfat) {
        return None;
    }
    let table_end = 8u64.checked_add(u64::from(nfat) * entry_width as u64)?;
    if table_end > file_len {
        return None;
    }
    let mut slices = Vec::with_capacity(nfat as usize);
    for i in 0..nfat {
        let mut entry = [0u8; 32];
        let off = 8u64 + u64::from(i) * entry_width as u64;
        f.read_exact_at(&mut entry[..entry_width], off).ok()?;
        let cpu_type = be_u32(&entry[0..4]);
        let (slice_off, slice_size) = if entry_width == 20 {
            (
                u64::from(be_u32(&entry[8..12])),
                u64::from(be_u32(&entry[12..16])),
            )
        } else {
            (be_u64(&entry[8..16]), be_u64(&entry[16..24]))
        };
        if slice_size == 0 || slice_off.checked_add(slice_size)? > file_len {
            return None;
        }
        slices.push(FatSlice {
            cpu_type,
            #[cfg(any(target_arch = "aarch64", test))]
            offset: slice_off,
            size: slice_size,
        });
    }
    Some((file_len, slices))
}

/// If `path` is a valid Fat Mach-O containing BOTH `arm64` and `x86_64` slices,
/// returns the exact byte size of the non-host CPU slice (`x86_64` on Apple Silicon,
/// `arm64` on Intel). Returns `None` for thin binaries, Java `.class` files, or invalid files.
pub fn fat_non_host_bytes(path: &Path) -> Option<u64> {
    let (_, slices) = read_fat_slices(path)?;
    let arm64 = slices.iter().find(|s| s.cpu_type == CPU_TYPE_ARM64)?;
    let x86_64 = slices.iter().find(|s| s.cpu_type == CPU_TYPE_X86_64)?;
    let _ = (arm64, x86_64);
    #[cfg(target_arch = "aarch64")]
    {
        Some(x86_64.size)
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        Some(arm64.size)
    }
}

/// Pure-Rust extraction of a single CPU slice from a Fat32/Fat64 Mach-O file into a
/// sibling temporary file followed by atomic rename. Preserves Unix permission bits.
#[cfg(any(target_arch = "aarch64", test))]
pub(crate) fn extract_slice_from_fat(path: &Path, target_cpu: u32) -> Result<u64, String> {
    let (file_len, slices) = read_fat_slices(path).ok_or("not a valid universal binary")?;
    let has_other = slices.iter().any(|s| {
        s.cpu_type == CPU_TYPE_X86_64 || s.cpu_type == CPU_TYPE_X86 || s.cpu_type != target_cpu
    });
    let target = slices
        .iter()
        .find(|s| s.cpu_type == target_cpu)
        .ok_or("target CPU slice missing")?;
    if !has_other {
        return Err("binary already thin".into());
    }

    let mut src = File::open(path).map_err(|e| e.to_string())?;
    let orig_perms = src.metadata().map_err(|e| e.to_string())?.permissions();
    let parent = path.parent().ok_or("missing parent directory")?;
    let stage = mistkit::filesystem::Stage::new(parent).map_err(|e| e.to_string())?;
    let tmp_path = stage.path().join("thin.slice");

    let mut dst = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(orig_perms.mode() & 0o7777)
        .open(&tmp_path)
        .map_err(|e| e.to_string())?;

    use std::io::{Seek, SeekFrom};
    src.seek(SeekFrom::Start(target.offset))
        .map_err(|e| e.to_string())?;

    let mut remaining = target.size;
    let mut buf = vec![0u8; 64 * 1024];
    let mut header_check = [0u8; 8];
    let mut header_filled = 0usize;

    while remaining > 0 {
        let want = (remaining as usize).min(buf.len());
        let n = src.read(&mut buf[..want]).map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("unexpected EOF while reading slice".into());
        }
        if header_filled < header_check.len() {
            let take = (header_check.len() - header_filled).min(n);
            header_check[header_filled..header_filled + take].copy_from_slice(&buf[..take]);
            header_filled += take;
        }
        dst.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        remaining -= n as u64;
    }

    if header_filled < 8 {
        return Err("slice header too short".into());
    }
    if header_check[0..4] != MH_MAGIC_64_LE {
        return Err("extracted slice is not 64-bit Mach-O".into());
    }
    let slice_cpu = u32::from_le_bytes([
        header_check[4],
        header_check[5],
        header_check[6],
        header_check[7],
    ]);
    if slice_cpu != target_cpu {
        return Err("extracted slice CPU mismatch".into());
    }

    dst.set_permissions(orig_perms).map_err(|e| e.to_string())?;
    dst.sync_all().map_err(|e| e.to_string())?;
    drop(dst);
    fs::rename(&tmp_path, path).map_err(|e| e.to_string())?;
    Ok(file_len.saturating_sub(target.size))
}

#[cfg(any(target_arch = "aarch64", test))]
fn read_plist_dict(path: &Path) -> Option<objc2::rc::Retained<NSDictionary>> {
    let bytes = fs::read(path).ok()?;
    if bytes.is_empty() || bytes.len() > 16 * 1024 * 1024 {
        return None;
    }
    let data = NSData::with_bytes(&bytes);
    let obj = unsafe {
        NSPropertyListSerialization::propertyListWithData_options_format_error(
            &data,
            NSPropertyListMutabilityOptions::Immutable,
            std::ptr::null_mut(),
        )
    }
    .ok()?;
    obj.downcast::<NSDictionary>().ok()
}

/// Parse `_CodeSignature/CodeResources` `files2` dictionary into `rel_key -> is_cdhash_sealed`.
/// Entries sealed with plain `hash2` (no `cdhash`) cannot be thinned without breaking the outer seal.
#[cfg(any(target_arch = "aarch64", test))]
pub(crate) fn parse_code_resources_files2(cr_path: &Path) -> Option<HashMap<String, bool>> {
    objc2::rc::autoreleasepool(|_| {
        let root = read_plist_dict(cr_path)?;
        let files2 = root
            .objectForKey(&NSString::from_str("files2"))?
            .downcast::<NSDictionary>()
            .ok()?;
        let cdhash_key = NSString::from_str("cdhash");
        let keys = files2.allKeys();
        let mut out = HashMap::with_capacity(keys.count());
        for i in 0..keys.count() {
            let k_obj = keys.objectAtIndex(i);
            let Ok(k_ns) = k_obj.downcast::<NSString>() else {
                continue;
            };
            let is_cdhash = files2
                .objectForKey(&k_ns)
                .and_then(|v| v.downcast::<NSDictionary>().ok())
                .is_some_and(|d| d.objectForKey(&cdhash_key).is_some());
            out.insert(k_ns.to_string(), is_cdhash);
        }
        Some(out)
    })
}

#[cfg(target_arch = "aarch64")]
fn read_rosetta_bundle_ids(home: &Path) -> HashSet<String> {
    let mut out = HashSet::new();
    let plist =
        home.join("Library/Preferences/com.apple.LaunchServices/com.apple.LaunchServices.plist");
    objc2::rc::autoreleasepool(|_| {
        let Some(dict) = read_plist_dict(&plist) else {
            return;
        };
        let Some(raw) = dict.objectForKey(&NSString::from_str("LSArchitecturesForX86_64")) else {
            return;
        };
        if let Ok(arch_dict) = raw.downcast::<NSDictionary>() {
            let keys = arch_dict.allKeys();
            for i in 0..keys.count() {
                if let Ok(s) = keys.objectAtIndex(i).downcast::<NSString>() {
                    out.insert(s.to_string().to_ascii_lowercase());
                }
            }
        }
    });
    out
}

#[cfg(target_arch = "aarch64")]
fn plist_executable(plist_path: &Path) -> Option<String> {
    objc2::rc::autoreleasepool(|_| {
        let dict = read_plist_dict(plist_path)?;
        let exe = dict
            .objectForKey(&NSString::from_str("CFBundleExecutable"))?
            .downcast::<NSString>()
            .ok()?
            .to_string();
        (!exe.is_empty()).then_some(exe)
    })
}

#[cfg(target_arch = "aarch64")]
fn is_main_executable(file: &Path, sealing_root: &Path) -> bool {
    let Some(dir) = file.parent() else {
        return false;
    };
    let Some(name) = file.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let exe = if dir == sealing_root.join("MacOS") {
        plist_executable(&sealing_root.join("Info.plist"))
    } else if dir == sealing_root
        && sealing_root
            .to_str()
            .is_some_and(|s| s.contains(".framework/Versions/"))
    {
        plist_executable(&sealing_root.join("Resources/Info.plist"))
    } else {
        None
    };
    exe.as_deref() == Some(name)
}

#[cfg(target_arch = "aarch64")]
fn sealing_roots_for(file: &Path, app: &Path) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let mut cur = file.parent();
    while let Some(dir) = cur {
        if !dir.starts_with(app) {
            break;
        }
        if dir.join("_CodeSignature/CodeResources").is_file() {
            roots.push(dir.to_path_buf());
        }
        if dir == app {
            break;
        }
        cur = dir.parent();
    }
    roots
}

#[cfg(target_arch = "aarch64")]
fn file_is_seal_safe(
    file: &Path,
    app: &Path,
    seal_cache: &mut HashMap<PathBuf, Option<HashMap<String, bool>>>,
) -> bool {
    let roots = sealing_roots_for(file, app);
    let Some(nearest) = roots.first() else {
        return false;
    };
    // Ensure NO enclosing seal locks this file by plain hash2.
    for root in &roots {
        let Ok(rel) = file.strip_prefix(root) else {
            return false;
        };
        let key = rel.to_string_lossy().into_owned();
        let map_opt = seal_cache.entry(root.clone()).or_insert_with(|| {
            parse_code_resources_files2(&root.join("_CodeSignature/CodeResources"))
        });
        let Some(map) = map_opt.as_ref() else {
            return false;
        };
        if let Some(&is_cdhash) = map.get(&key)
            && !is_cdhash
        {
            return false;
        }
    }
    // Nearest seal: must be main executable OR explicitly cdhash-sealed in files2.
    if is_main_executable(file, nearest) {
        return true;
    }
    let Ok(rel) = file.strip_prefix(nearest) else {
        return false;
    };
    let key = rel.to_string_lossy().into_owned();
    seal_cache
        .get(nearest)
        .and_then(|o| o.as_ref())
        .and_then(|m| m.get(&key))
        .copied()
        == Some(true)
}

#[cfg(target_arch = "aarch64")]
fn verify_all_user_owned(app: &Path, uid: u32, prog: &Progress) -> bool {
    let mut stack = vec![app.to_path_buf()];
    let mut seen = 0usize;
    const LIMIT: usize = 50_000;
    while let Some(dir) = stack.pop() {
        if prog.stop() {
            return false;
        }
        let Ok(rd) = fs::read_dir(&dir) else {
            return false;
        };
        for entry in rd {
            let Ok(entry) = entry else { return false };
            seen += 1;
            if seen > LIMIT {
                return false;
            }
            let p = entry.path();
            let Ok(m) = p.symlink_metadata() else {
                return false;
            };
            if m.uid() != uid {
                return false;
            }
            if m.is_dir() && !m.is_symlink() {
                stack.push(p);
            }
        }
    }
    true
}

#[cfg(target_arch = "aarch64")]
fn read_developer_id_team(app: &Path, prog: &Progress) -> Option<String> {
    let app_str = app.to_str()?;
    let out = platform::run_cmd_bounded(
        "/usr/bin/codesign",
        &["-dv", "--verbose=2", app_str],
        Duration::from_secs(5),
        Some(prog),
    )
    .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stderr);
    let has_dev_id = text.lines().any(|l| {
        l.trim_start()
            .starts_with("Authority=Developer ID Application:")
    });
    if !has_dev_id {
        return None;
    }
    text.lines().find_map(|l| {
        let team = l.trim().strip_prefix("TeamIdentifier=")?;
        (team.len() == 10 && team.bytes().all(|b| b.is_ascii_alphanumeric()))
            .then(|| team.to_string())
    })
}

#[cfg(target_arch = "aarch64")]
fn collect_slim_candidates(
    dir: &Path,
    app: &Path,
    depth: usize,
    seen: &mut usize,
    seal_cache: &mut HashMap<PathBuf, Option<HashMap<String, bool>>>,
    out: &mut Vec<(PathBuf, u64)>,
) {
    if depth > MAX_SLIM_DEPTH || *seen >= MAX_SLIM_FILES {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        if *seen >= MAX_SLIM_FILES {
            return;
        }
        let name = entry.file_name();
        if name == "Resources" || name == "_CodeSignature" {
            continue;
        }
        let p = entry.path();
        let Ok(m) = p.symlink_metadata() else {
            continue;
        };
        if m.is_symlink() || scan::cloud(&m) {
            continue;
        }
        if m.is_dir() {
            collect_slim_candidates(&p, app, depth + 1, seen, seal_cache, out);
        } else if m.is_file() && m.len() >= 16_384 {
            *seen += 1;
            if let Some(overhead) = fat_non_host_bytes(&p)
                && file_is_seal_safe(&p, app, seal_cache)
                && let Ok(rel) = p.strip_prefix(app)
            {
                out.push((rel.to_path_buf(), overhead));
            }
        }
    }
}

/// Transactionally remove Intel (`x86_64`) slices from a Developer ID-signed Universal `.app`
/// on Apple Silicon. Preserves the original signature & Gatekeeper notarization; moves the
/// original `.app` bundle to macOS Trash for 1-click reversibility.
#[cfg(target_arch = "aarch64")]
pub fn slim_app(row: &Row, scope: &Scope, prog: &Progress) -> Result<SlimOutcome, SlimError> {
    let result = prepare_and_install(row, scope, prog);
    match result {
        Err(
            SlimError::RestoreFailed(..) | SlimError::SwapFailed(_) | SlimError::TrashFailed(_),
        )
        | Ok(_) => result,
        _ if prog.stop() => Err(SlimError::Cancelled),
        _ => result,
    }
}

#[cfg(target_arch = "aarch64")]
fn reviewed_app(row: &Row, scope: &Scope, prog: &Progress) -> Result<Identity, SlimError> {
    if row.kind != Kind::App || row.tree.is_none() {
        return Err(SlimError::ProtectedApp);
    }
    let id = Identity::read(&row.path).map_err(|_| SlimError::ChangedSinceScan)?;
    if cleanup::verify_row(row, scope, prog).is_err() || !id.matches(&row.path) {
        return Err(if prog.stop() {
            SlimError::Cancelled
        } else {
            SlimError::ChangedSinceScan
        });
    }
    Ok(id)
}

#[cfg(target_arch = "aarch64")]
fn prepare_and_install(
    row: &Row,
    scope: &Scope,
    prog: &Progress,
) -> Result<SlimOutcome, SlimError> {
    let app = row.path.as_path();
    use std::sync::atomic::Ordering::Relaxed;
    if prog.stop() {
        return Err(SlimError::Cancelled);
    }
    prog.set_detail("检查应用权限与通用架构", "Inspecting universal binaries");
    prog.set_fraction(0.05);
    if !exact(app) || scope.blocked(app) || app.starts_with("/System") {
        return Err(SlimError::ProtectedApp);
    }
    if app.join("Contents/_MASReceipt/receipt").is_file() {
        return Err(SlimError::AppStoreApp);
    }
    let orig_meta = app
        .symlink_metadata()
        .map_err(|_| SlimError::ChangedSinceScan)?;
    if orig_meta.is_symlink() || !orig_meta.is_dir() {
        return Err(SlimError::ProtectedApp);
    }
    reviewed_app(row, scope, prog)?;
    let uid = unsafe { libc::getuid() };
    if orig_meta.uid() != uid {
        return Err(SlimError::NotOwnedByUser);
    }
    let parent = app.parent().ok_or(SlimError::ParentNotWritable)?;
    let bundle_id = platform::bundle_id(app).ok_or(SlimError::ProtectedApp)?;
    let id_lower = bundle_id.to_ascii_lowercase();
    if id_lower.starts_with("com.apple.") || id_lower.starts_with("dev.tido.") {
        return Err(SlimError::ProtectedApp);
    }
    if read_rosetta_bundle_ids(&scope.home).contains(&id_lower) {
        return Err(SlimError::RosettaPreferred);
    }
    if platform::running(&bundle_id) {
        return Err(SlimError::AppRunning);
    }
    if !verify_all_user_owned(app, uid, prog) {
        return Err(SlimError::NotOwnedByUser);
    }
    let team_id = read_developer_id_team(app, prog).ok_or(SlimError::NotDeveloperIdSigned)?;

    // Build seal-aware plan.
    let mut seal_cache = HashMap::new();
    let mut files = Vec::new();
    let mut seen = 0usize;
    let contents = app.join("Contents");
    if contents.is_dir() {
        collect_slim_candidates(&contents, app, 0, &mut seen, &mut seal_cache, &mut files);
    }
    if files.is_empty() {
        return Err(SlimError::NothingToThin);
    }
    if prog.stop() {
        return Err(SlimError::Cancelled);
    }

    let n = files.len();
    let total_steps = (n + 5) as u64;
    let denom = total_steps as f64;
    prog.total.store(total_steps, Relaxed);
    prog.checked.store(1, Relaxed);

    // Verify original signature before cloning.
    prog.set_detail("校验原始代码签名", "Verifying original code signature");
    prog.set_fraction(1.5 / denom);
    let app_str = app.to_str().ok_or(SlimError::ProtectedApp)?;
    let verify_orig = platform::run_cmd_bounded(
        "/usr/bin/codesign",
        &["--verify", "--deep", "--strict", app_str],
        Duration::from_secs(30),
        Some(prog),
    )
    .map_err(SlimError::InvalidSignature)?;
    if prog.stop() {
        return Err(SlimError::Cancelled);
    }
    let mut has_detritus = false;
    if !verify_orig.status.success() {
        let msg = String::from_utf8_lossy(&verify_orig.stderr);
        if msg.contains("detritus not allowed") {
            has_detritus = true;
        } else {
            return Err(SlimError::InvalidSignature(msg.trim().to_string()));
        }
    }
    prog.checked.store(2, Relaxed);

    // Stage APFS clone inside a private directory on the same parent volume.
    prog.set_detail("创建安全临时副本", "Cloning app bundle");
    prog.set_fraction(2.5 / denom);
    let stage =
        mistkit::filesystem::Stage::new(parent).map_err(|_| SlimError::ParentNotWritable)?;
    let app_name = app.file_name().ok_or(SlimError::ProtectedApp)?;
    let copy = stage.path().join(app_name);
    let copy_str = copy
        .to_str()
        .ok_or(SlimError::StageFailed("UTF-8".into()))?;

    let clone_out = platform::run_cmd_bounded(
        "/usr/bin/ditto",
        &["--clone", app_str, copy_str],
        Duration::from_secs(60),
        Some(prog),
    )
    .map_err(SlimError::StageFailed)?;
    if prog.stop() {
        return Err(SlimError::Cancelled);
    }
    if !clone_out.status.success() {
        return Err(SlimError::StageFailed(
            String::from_utf8_lossy(&clone_out.stderr)
                .trim()
                .to_string(),
        ));
    }

    if has_detritus {
        let _ = platform::run_cmd_bounded(
            "/usr/bin/xattr",
            &["-rsd", "com.apple.FinderInfo", copy_str],
            Duration::from_secs(10),
            Some(prog),
        );
        let _ = platform::run_cmd_bounded(
            "/usr/bin/xattr",
            &["-rsd", "com.apple.ResourceFork", copy_str],
            Duration::from_secs(10),
            Some(prog),
        );
        let recheck = platform::run_cmd_bounded(
            "/usr/bin/codesign",
            &["--verify", "--deep", "--strict", copy_str],
            Duration::from_secs(30),
            Some(prog),
        )
        .map_err(SlimError::InvalidSignature)?;
        if prog.stop() {
            return Err(SlimError::Cancelled);
        }
        if !recheck.status.success() {
            return Err(SlimError::InvalidSignature(
                String::from_utf8_lossy(&recheck.stderr).trim().to_string(),
            ));
        }
    }
    prog.checked.store(3, Relaxed);

    let mut saved_bytes = 0u64;
    for (i, (rel, _)) in files.iter().enumerate() {
        if prog.stop() {
            return Err(SlimError::Cancelled);
        }
        let fname = rel.file_name().and_then(|s| s.to_str()).unwrap_or("binary");
        prog.set_detail(
            format!("提取本机架构 · {fname} ({}/{n})", i + 1),
            format!("Thinning {fname} ({}/{n})", i + 1),
        );
        prog.set_fraction((3.0 + i as f64 + 0.5) / denom);
        let target = copy.join(rel);
        if !exact(&target) {
            return Err(SlimError::ChangedSinceScan);
        }
        let saved =
            extract_slice_from_fat(&target, CPU_TYPE_ARM64).map_err(SlimError::ThinFailed)?;
        saved_bytes = saved_bytes.saturating_add(saved);
        prog.bytes_done.fetch_add(saved, Relaxed);
        prog.checked.fetch_add(1, Relaxed);
    }

    // Strict post-thin verification on the staged copy before touching the original.
    if prog.stop() {
        return Err(SlimError::Cancelled);
    }
    prog.set_detail("校验瘦身后签名与公证", "Verifying signature & Gatekeeper");
    prog.set_fraction((3.5 + n as f64) / denom);
    install_verified(
        row,
        scope,
        prog,
        stage,
        &copy,
        || {
            verify_staged(copy_str, &copy, &team_id, prog)?;
            prog.checked.store((n + 4) as u64, Relaxed);
            prog.set_detail(
                "安全替换应用（原版移至废纸篓）",
                "Swapping app (original to Trash)",
            );
            prog.set_fraction((4.5 + n as f64) / denom);
            Ok(())
        },
        platform::trash,
    )?;
    prog.checked.store(total_steps, Relaxed);
    prog.set_fraction(1.0);
    prog.set_detail("瘦身完成", "Slimming complete");

    Ok(SlimOutcome {
        app: app.to_path_buf(),
        saved_bytes,
        files_thinned: files.len(),
    })
}

#[cfg(target_arch = "aarch64")]
fn verify_staged(
    copy_str: &str,
    copy: &Path,
    team_id: &str,
    prog: &Progress,
) -> Result<(), SlimError> {
    let verify_copy = platform::run_cmd_bounded(
        "/usr/bin/codesign",
        &["--verify", "--deep", "--strict", copy_str],
        Duration::from_secs(30),
        Some(prog),
    )
    .map_err(SlimError::InvalidSignature)?;
    if prog.stop() {
        return Err(SlimError::Cancelled);
    }
    if !verify_copy.status.success() {
        return Err(SlimError::InvalidSignature(
            String::from_utf8_lossy(&verify_copy.stderr)
                .trim()
                .to_string(),
        ));
    }
    if read_developer_id_team(copy, prog).as_deref() != Some(team_id) {
        return Err(SlimError::InvalidSignature("Team ID mismatch".into()));
    }
    let gk = platform::run_cmd_bounded(
        "/usr/sbin/spctl",
        &["--assess", "--type", "execute", copy_str],
        Duration::from_secs(20),
        Some(prog),
    )
    .map_err(|_| SlimError::GatekeeperFailed)?;
    if prog.stop() {
        return Err(SlimError::Cancelled);
    }
    if !gk.status.success() {
        return Err(SlimError::GatekeeperFailed);
    }
    Ok(())
}

#[cfg(target_arch = "aarch64")]
fn install_verified(
    row: &Row,
    scope: &Scope,
    prog: &Progress,
    mut stage: Stage,
    copy: &Path,
    verify: impl FnOnce() -> Result<(), SlimError>,
    trash: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<(), SlimError> {
    let incoming = Identity::read(copy).map_err(|_| SlimError::ChangedSinceScan)?;
    verify()?;
    // A CLI process may still be using the original bundle without an AppKit
    // running application. Check before the last tree and identity validation.
    let stamp = row.stamp.as_ref().ok_or(SlimError::ChangedSinceScan)?;
    cleanup::check_tree_usage(&row.path, stamp, None, prog).map_err(|reason| match reason {
        _ if prog.stop() => SlimError::Cancelled,
        cleanup::SkipReason::InUse => SlimError::AppRunning,
        cleanup::SkipReason::UsageUnknown => SlimError::UsageUnknown,
        _ => SlimError::ChangedSinceScan,
    })?;
    let old = reviewed_app(row, scope, prog)?;
    if !incoming.matches(copy)
        || !exact(copy)
        || platform::bundle_id(copy).as_ref() != Some(&row.id)
    {
        return Err(SlimError::ChangedSinceScan);
    }
    if platform::running(&row.id) {
        return Err(SlimError::AppRunning);
    }
    if prog.stop() {
        return Err(SlimError::Cancelled);
    }
    // Commit is non-cancellable. MistKit checks both swapped objects and rolls
    // back on any Trash error. Only the staged copy may be dropped on failure.
    let mut trash_error = None;
    let result = filesystem::install(&mut stage, copy, &row.path, Some(old), || {
        let moved = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| trash(copy)))
            .unwrap_or_else(|_| Err("Trash interrupted".into()));
        if let Err(e) = &moved {
            trash_error = Some(e.clone());
        }
        moved
    });
    if let Err(e) = result {
        if old.same_object(copy) || !old.same_object(&row.path) && !incoming.same_object(copy) {
            stage.preserve();
            return Err(SlimError::RestoreFailed(copy.to_owned(), e));
        }
        return Err(trash_error.map_or(SlimError::SwapFailed(e), SlimError::TrashFailed));
    }
    Ok(())
}

#[cfg(not(target_arch = "aarch64"))]
pub fn slim_app(_row: &Row, _scope: &Scope, _prog: &Progress) -> Result<SlimOutcome, SlimError> {
    Err(SlimError::UnsupportedHostArch)
}

fn walk_macho_overhead(
    dir: &Path,
    depth: usize,
    files_seen: &mut usize,
    info: &mut UniversalAppInfo,
    prog: &Progress,
) {
    if prog.stop() || depth > MAX_INSPECT_DEPTH || *files_seen >= MAX_INSPECT_FILES {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        if prog.stop() || *files_seen >= MAX_INSPECT_FILES {
            return;
        }
        let path = entry.path();
        let Ok(meta) = path.symlink_metadata() else {
            continue;
        };
        if meta.is_symlink() || scan::cloud(&meta) {
            continue;
        }
        if meta.is_dir() {
            walk_macho_overhead(&path, depth + 1, files_seen, info, prog);
        } else if meta.is_file() && meta.len() >= 16_384 {
            *files_seen += 1;
            if let Some(overhead) = fat_non_host_bytes(&path) {
                info.reclaimable_bytes = info.reclaimable_bytes.saturating_add(overhead);
                info.fat_file_count += 1;
            }
        }
    }
}

/// Strictly read-only inspection of Universal (`arm64` + `x86_64`) non-host slice overhead inside an `.app`.
pub fn inspect_app_universal_overhead(app_bundle: &Path, prog: &Progress) -> UniversalAppInfo {
    let mut info = UniversalAppInfo {
        path: app_bundle.to_path_buf(),
        reclaimable_bytes: 0,
        protected_app_store: false,
        fat_file_count: 0,
    };
    if prog.stop() || app_bundle.starts_with("/System") {
        return info;
    }
    let Ok(meta) = app_bundle.symlink_metadata() else {
        return info;
    };
    if !meta.is_dir() || scan::cloud(&meta) || !crate::core::exact(app_bundle) {
        return info;
    }
    info.protected_app_store =
        crate::core::resolve_under(app_bundle, Path::new("Contents/_MASReceipt/receipt")).is_some();
    let mut seen = 0usize;
    for sub in ["Contents/MacOS", "Contents/Frameworks"] {
        if let Some(dir) = crate::core::resolve_under(app_bundle, Path::new(sub))
            && dir
                .symlink_metadata()
                .is_ok_and(|m| m.is_dir() && !scan::cloud(&m))
        {
            walk_macho_overhead(&dir, 0, &mut seen, &mut info, prog);
        }
    }
    info
}

/// Scan user-visible application roots for Universal apps containing non-host Mach-O slices.
pub fn scan_universal_apps(scope: &Scope, prog: &Progress) -> Vec<UniversalAppInfo> {
    let mut out = Vec::new();
    for root in &scope.apps {
        if prog.stop()
            || root.starts_with("/System")
            || scope.excluded(root)
            || !crate::core::exact(root)
        {
            continue;
        }
        let Ok(rd) = fs::read_dir(root) else {
            continue;
        };
        for entry in rd.flatten() {
            if prog.stop() {
                break;
            }
            let p = entry.path();
            if p.extension().is_none_or(|e| !e.eq_ignore_ascii_case("app")) {
                continue;
            }
            if scope.blocked(&p)
                || !p
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_dir() && !scan::cloud(&m))
            {
                continue;
            }
            if let Some(id) = platform::bundle_id(&p)
                && id.to_ascii_lowercase().starts_with("dev.tido.")
            {
                continue;
            }
            let info = inspect_app_universal_overhead(&p, prog);
            if info.reclaimable_bytes > 0 && !info.protected_app_store {
                out.push(info);
            }
        }
    }
    out.sort_by_key(|a| std::cmp::Reverse(a.reclaimable_bytes));
    out
}

/// Quick off-main-thread reclaimable breakdown for the menu-bar popover's Clean tab.
/// Strictly read-only: never creates a deletion plan or caches file paths.
pub fn estimate_reclaimable(scope: &Scope, prog: &Progress) -> ReclaimableSummary {
    let mut summary = ReclaimableSummary {
        sampled: true,
        ..ReclaimableSummary::default()
    };

    let smart_scope = Scope {
        home: scope.home.clone(),
        root: scope.home.clone(),
        apps: scope.apps.clone(),
        owners: scope.owners.clone(),
        ignored: scope.ignored.clone(),
        minimum: scope.minimum,
    };
    let smart = scan::run(Mode::Smart, &smart_scope, prog);
    if prog.stop() {
        summary.sampled = false;
        return summary;
    }
    for row in &smart.rows {
        if row.hold.is_some() {
            continue;
        }
        match crate::core::SmartCategory::classify(row) {
            crate::core::SmartCategory::Browser => {
                summary.browser_cache_bytes = summary.browser_cache_bytes.saturating_add(row.bytes);
                summary.app_ai_cache_bytes = summary.app_ai_cache_bytes.saturating_add(row.bytes);
            }
            crate::core::SmartCategory::Ai => {
                summary.ai_cache_bytes = summary.ai_cache_bytes.saturating_add(row.bytes);
                summary.app_ai_cache_bytes = summary.app_ai_cache_bytes.saturating_add(row.bytes);
            }
            crate::core::SmartCategory::DevCache => {
                summary.dev_build_bytes = summary.dev_build_bytes.saturating_add(row.bytes);
            }
            crate::core::SmartCategory::AppCache | crate::core::SmartCategory::Logs => {
                summary.app_cache_bytes = summary.app_cache_bytes.saturating_add(row.bytes);
                summary.app_ai_cache_bytes = summary.app_ai_cache_bytes.saturating_add(row.bytes);
            }
            crate::core::SmartCategory::Installer => {
                summary.installer_bytes = summary.installer_bytes.saturating_add(row.bytes);
            }
        }
    }

    let universal = scan_universal_apps(&smart_scope, prog);
    if prog.stop() {
        summary.sampled = false;
        return summary;
    }
    summary.universal_app_count = universal.len();
    summary.universal_thin_bytes = universal
        .iter()
        .fold(0u64, |acc, a| acc.saturating_add(a.reclaimable_bytes));

    summary
}

pub fn universal_badge_text(bytes: u64, protected_app_store: bool, zh: bool) -> String {
    let sz = size(bytes);
    if protected_app_store {
        if zh {
            format!("通用架构 · {sz}（App Store 受保护）")
        } else {
            format!("Universal · {sz} (App Store protected)")
        }
    } else if cfg!(target_arch = "aarch64") {
        if zh {
            format!("通用架构 · 可瘦身 ~{sz}（保留原签名）")
        } else {
            format!("Universal · ~{sz} Intel slice (preserves signature)")
        }
    } else if zh {
        format!("通用架构 · ~{sz}（只读评估）")
    } else {
        format!("Universal · ~{sz} non-host slice (read-only)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn reviewed_swap_and_recovery_use_generated_bundles() {
        for case in [
            "success",
            "busy",
            "internal",
            "signature",
            "cancel",
            "swap",
            "trash",
            "rollback",
        ] {
            let tmp = Stage::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
            let home = tmp.path();
            let mut scope = Scope::local(home.to_owned(), Mode::Apps);
            scope.apps = vec![home.join("Applications")];
            scope.owners.clear();
            let app = scope.apps[0].join("Fixture.app");
            let stage = Stage::new(home).unwrap();
            let copy = stage.path().join("Fixture.app");
            for (bundle, data) in [(&app, "old"), (&copy, "new")] {
                fs::create_dir_all(bundle.join("Contents")).unwrap();
                fs::write(bundle.join("Contents/Info.plist"), b"<plist version=\"1.0\"><dict><key>CFBundleIdentifier</key><string>dev.fixture.swap</string></dict></plist>").unwrap();
                fs::write(bundle.join("Contents/data"), data).unwrap();
            }
            let row = scan::run(Mode::Apps, &scope, &Progress::default())
                .rows
                .into_iter()
                .find(|r| r.path == app)
                .unwrap();
            let prog = Progress::default();
            reviewed_app(&row, &scope, &prog).unwrap();
            let saved = home.join("MockTrash.app");
            let _open = (case == "busy").then(|| File::open(app.join("Contents/data")).unwrap());
            let result = install_verified(
                &row,
                &scope,
                &prog,
                stage,
                &copy,
                || {
                    match case {
                        "internal" => fs::write(app.join("Contents/data"), "updated").unwrap(),
                        "signature" => return Err(SlimError::InvalidSignature("fixture".into())),
                        "cancel" => prog.cancel(),
                        "swap" => fs::remove_dir_all(&copy).unwrap(),
                        _ => (),
                    }
                    Ok(())
                },
                |original| {
                    assert_eq!(fs::read(app.join("Contents/data")).unwrap(), b"new");
                    match case {
                        "success" => fs::rename(original, &saved).map_err(|e| e.to_string()),
                        "trash" => Err("fixture".into()),
                        "rollback" => {
                            fs::rename(&app, home.join("moved")).unwrap();
                            fs::create_dir(&app).unwrap();
                            Err("interference".into())
                        }
                        _ => panic!("unexpected commit"),
                    }
                },
            );
            let read = |p: &Path| fs::read_to_string(p.join("Contents/data")).unwrap();
            match case {
                "busy" => {
                    assert_eq!(result, Err(SlimError::AppRunning));
                    assert_eq!(read(&app), "old");
                    assert!(!copy.exists());
                }
                "success" => {
                    result.unwrap();
                    assert_eq!(read(&saved), "old");
                    assert_eq!(read(&app), "new");
                }
                "rollback" => {
                    assert!(
                        matches!(result, Err(SlimError::RestoreFailed(ref p, _)) if p == &copy)
                    );
                    assert_eq!(read(&copy), "old");
                }
                "internal" => {
                    assert_eq!(result, Err(SlimError::ChangedSinceScan));
                    assert_eq!(read(&app), "updated");
                }
                _ => {
                    assert!(result.is_err(), "{case}");
                    assert_eq!(read(&app), "old");
                    assert!(!copy.exists());
                }
            }
        }
    }

    fn write_fake_fat32(path: &Path, archs: &[(u32, u32)]) {
        let mut data = vec![0u8; 8 + archs.len() * 20];
        data[0..4].copy_from_slice(&FAT_MAGIC_32.to_be_bytes());
        data[4..8].copy_from_slice(&(archs.len() as u32).to_be_bytes());
        let mut offset = 4096u32;
        for (idx, &(cpu, sz)) in archs.iter().enumerate() {
            let base = 8 + idx * 20;
            data[base..base + 4].copy_from_slice(&cpu.to_be_bytes());
            data[base + 8..base + 12].copy_from_slice(&offset.to_be_bytes());
            data[base + 12..base + 16].copy_from_slice(&sz.to_be_bytes());
            let end = (offset + sz) as usize;
            if data.len() < end {
                data.resize(end, 0);
            }
            if cpu == CPU_TYPE_ARM64 && sz >= 8 {
                let s = offset as usize;
                data[s..s + 4].copy_from_slice(&MH_MAGIC_64_LE);
                data[s + 4..s + 8].copy_from_slice(&CPU_TYPE_ARM64.to_le_bytes());
            }
            offset += sz;
        }
        fs::write(path, data).unwrap();
    }

    fn write_fake_fat64(path: &Path, archs: &[(u32, u64)]) {
        let mut data = vec![0u8; 8 + archs.len() * 32];
        data[0..4].copy_from_slice(&FAT_MAGIC_64.to_be_bytes());
        data[4..8].copy_from_slice(&(archs.len() as u32).to_be_bytes());
        let mut offset = 4096u64;
        for (idx, &(cpu, sz)) in archs.iter().enumerate() {
            let base = 8 + idx * 32;
            data[base..base + 4].copy_from_slice(&cpu.to_be_bytes());
            data[base + 8..base + 16].copy_from_slice(&offset.to_be_bytes());
            data[base + 16..base + 24].copy_from_slice(&sz.to_be_bytes());
            let end = (offset + sz) as usize;
            if data.len() < end {
                data.resize(end, 0);
            }
            if cpu == CPU_TYPE_ARM64 && sz >= 8 {
                let s = offset as usize;
                data[s..s + 4].copy_from_slice(&MH_MAGIC_64_LE);
                data[s + 4..s + 8].copy_from_slice(&CPU_TYPE_ARM64.to_le_bytes());
            }
            offset += sz;
        }
        fs::write(path, data).unwrap();
    }

    #[test]
    fn parses_universal_overhead_and_ignores_thin_or_app_store_apps() {
        let dir = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("tido-thin-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let macos = dir.join("Demo.app/Contents/MacOS");
        fs::create_dir_all(&macos).unwrap();

        let bin = macos.join("Demo");
        write_fake_fat32(&bin, &[(CPU_TYPE_X86_64, 12_000), (CPU_TYPE_ARM64, 10_000)]);
        let expected = if cfg!(target_arch = "aarch64") {
            12_000
        } else {
            10_000
        };
        assert_eq!(fat_non_host_bytes(&bin), Some(expected));

        let thin_bin = macos.join("Thin");
        write_fake_fat32(&thin_bin, &[(CPU_TYPE_ARM64, 10_000)]);
        assert_eq!(fat_non_host_bytes(&thin_bin), None);

        let prog = Progress::default();
        let info = inspect_app_universal_overhead(&dir.join("Demo.app"), &prog);
        assert_eq!(info.reclaimable_bytes, expected);
        assert_eq!(info.fat_file_count, 1);
        assert!(!info.protected_app_store);

        let note = format_universal_note(&info);
        assert_eq!(parse_universal_note(&note), Some((expected, false)));

        let mut scope = Scope::local(dir.clone(), Mode::Apps);
        scope.apps = vec![dir.clone()];
        assert_eq!(scan_universal_apps(&scope, &prog), vec![info]);
        scope.ignored.push(bin.clone());
        assert!(scan_universal_apps(&scope, &prog).is_empty());
        let cancelled = Progress::default();
        cancelled.cancel();
        assert_eq!(
            inspect_app_universal_overhead(&dir.join("Demo.app"), &cancelled).fat_file_count,
            0
        );

        let mas = dir.join("Demo.app/Contents/_MASReceipt");
        fs::create_dir_all(&mas).unwrap();
        fs::write(mas.join("receipt"), b"mas").unwrap();
        let mas_info = inspect_app_universal_overhead(&dir.join("Demo.app"), &prog);
        assert!(mas_info.protected_app_store);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn extracts_arm64_slice_from_fat32_and_fat64_preserving_mode() {
        let dir = std::env::temp_dir().join(format!("tido-thin-extract-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let fat32 = dir.join("app32");
        write_fake_fat32(&fat32, &[(CPU_TYPE_X86_64, 8_192), (CPU_TYPE_ARM64, 4_096)]);
        fs::set_permissions(&fat32, fs::Permissions::from_mode(0o755)).unwrap();
        let orig32 = fs::metadata(&fat32).unwrap().len();
        let saved32 = extract_slice_from_fat(&fat32, CPU_TYPE_ARM64).unwrap();
        assert_eq!(saved32, orig32 - 4_096);
        assert_eq!(fs::metadata(&fat32).unwrap().len(), 4_096);
        assert_eq!(
            fs::metadata(&fat32).unwrap().permissions().mode() & 0o777,
            0o755
        );
        assert_eq!(&fs::read(&fat32).unwrap()[0..4], &MH_MAGIC_64_LE);

        let fat64 = dir.join("app64");
        write_fake_fat64(
            &fat64,
            &[(CPU_TYPE_X86_64, 16_384), (CPU_TYPE_ARM64, 6_144)],
        );
        let saved64 = extract_slice_from_fat(&fat64, CPU_TYPE_ARM64).unwrap();
        assert_eq!(saved64, 4096 + 16_384);
        assert_eq!(fs::metadata(&fat64).unwrap().len(), 6_144);
        assert_eq!(&fs::read(&fat64).unwrap()[0..4], &MH_MAGIC_64_LE);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_code_resources_cdhash_vs_plain_hash2() {
        let dir = std::env::temp_dir().join(format!("tido-thin-cr-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let cr = dir.join("CodeResources");
        fs::write(
            &cr,
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>files2</key>
  <dict>
    <key>Frameworks/Nested.dylib</key>
    <dict>
      <key>cdhash</key>
      <data>AQIDBA==</data>
      <key>hash2</key>
      <data>BQYHCA==</data>
    </dict>
    <key>PlugIns/Sealed.qlgenerator/Contents/MacOS/Sealed</key>
    <dict>
      <key>hash2</key>
      <data>BQYHCA==</data>
    </dict>
  </dict>
</dict>
</plist>"#,
        )
        .unwrap();
        let map = parse_code_resources_files2(&cr).unwrap();
        assert_eq!(map.get("Frameworks/Nested.dylib"), Some(&true));
        assert_eq!(
            map.get("PlugIns/Sealed.qlgenerator/Contents/MacOS/Sealed"),
            Some(&false)
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
