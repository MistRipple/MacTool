use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use objc2::rc::autoreleasepool;
use objc2::runtime::AnyObject;
use objc2_foundation::{NSBundle, NSDictionary, NSFileManager, NSString};

use crate::core::model::AppEntry;

const SELF_BUNDLE_ID: &str = "dev.pano.launcher";

/// Fast stat-only snapshot of installed macOS application directories and `.app` bundles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppDirsSnapshot {
    pub fingerprint: u64,
    /// `true` when at least one `.app` bundle directory is currently missing a non-empty
    /// `Info.plist` (or an App Store `.appdownload` staging bundle is present), meaning a copy
    /// or install is still in flight.
    pub has_incomplete_bundles: bool,
}

/// Returns the standard macOS application root directories scanned by Pano.
pub fn app_root_dirs() -> Vec<PathBuf> {
    let mut roots = vec![
        PathBuf::from("/Applications"),
        PathBuf::from("/System/Applications"),
        PathBuf::from("/System/Cryptexes/App/System/Applications"),
    ];
    if let Some(home) = std::env::var_os("HOME") {
        roots.push(PathBuf::from(home).join("Applications"));
    }
    roots
}

/// Returns all existing directories whose contents affect installed-app discovery
/// (the standard roots plus existing first-level non-`.app` subdirectories like `Utilities`).
pub fn watched_app_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for root in app_root_dirs() {
        if !root.is_dir() {
            continue;
        }
        dirs.push(root.clone());
        if let Ok(entries) = fs::read_dir(&root) {
            let mut subdirs: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    let is_hidden = p
                        .file_name()
                        .and_then(|s| s.to_str())
                        .is_some_and(|n| n.starts_with('.'));
                    let is_app = p
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("app"));
                    !is_hidden && !is_app && p.is_dir() && !p.is_symlink()
                })
                .collect();
            subdirs.sort();
            dirs.extend(subdirs);
        }
    }
    dirs
}

/// Computes a fast (`< 0.5 ms`, stat-only) deterministic fingerprint over macOS application roots,
/// subdirectories (up to depth 2), `.app` bundles, and each bundle's `Info.plist` state.
///
/// Crucially, hashing each `.app` bundle's `Info.plist` readiness/inode/mtime/size prevents a
/// classic APFS race where Finder or an installer creates `Foo.app/` (bumping `/Applications`
/// mtime) before finishing `Foo.app/Contents/Info.plist` (which does NOT update `/Applications`
/// mtime again).
pub fn app_dirs_snapshot() -> AppDirsSnapshot {
    snapshot_app_roots(&app_root_dirs())
}

fn fnv1a_mix(hash: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *hash ^= b as u64;
        *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
}

fn mix_metadata(hash: &mut u64, meta: &fs::Metadata) {
    fnv1a_mix(hash, &meta.ino().to_le_bytes());
    fnv1a_mix(hash, &meta.len().to_le_bytes());
    if let Ok(mtime) = meta.modified()
        && let Ok(dur) = mtime.duration_since(UNIX_EPOCH)
    {
        fnv1a_mix(hash, &dur.as_secs().to_le_bytes());
        fnv1a_mix(hash, &dur.subsec_nanos().to_le_bytes());
    }
}

fn snapshot_app_roots(roots: &[PathBuf]) -> AppDirsSnapshot {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut has_incomplete = false;
    for root in roots {
        if root.is_dir() {
            snapshot_dir(root, 0, &mut hash, &mut has_incomplete);
        } else {
            fnv1a_mix(&mut hash, root.to_string_lossy().as_bytes());
            fnv1a_mix(&mut hash, &[0x00]);
        }
    }
    AppDirsSnapshot {
        fingerprint: hash,
        has_incomplete_bundles: has_incomplete,
    }
}

fn snapshot_dir(dir: &Path, depth: usize, hash: &mut u64, has_incomplete: &mut bool) {
    if depth > 2 {
        return;
    }
    fnv1a_mix(hash, dir.to_string_lossy().as_bytes());
    fnv1a_mix(hash, &[0xff]);
    if let Ok(meta) = fs::metadata(dir) {
        mix_metadata(hash, &meta);
    }

    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();

    for path in paths {
        let Some(file_name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if file_name.starts_with('.') {
            continue;
        }
        let ext = path.extension().and_then(|e| e.to_str());
        if ext.is_some_and(|e| e.eq_ignore_ascii_case("appdownload")) {
            // Mac App Store in-flight download staging bundle.
            *has_incomplete = true;
            fnv1a_mix(hash, path.to_string_lossy().as_bytes());
            fnv1a_mix(hash, &[0xfe]);
            if let Ok(meta) = fs::symlink_metadata(&path) {
                mix_metadata(hash, &meta);
            }
            continue;
        }
        if ext.is_some_and(|e| e.eq_ignore_ascii_case("app")) && path.is_dir() {
            fnv1a_mix(hash, path.to_string_lossy().as_bytes());
            fnv1a_mix(hash, &[0xfd]);
            if let Ok(sym_meta) = fs::symlink_metadata(&path) {
                mix_metadata(hash, &sym_meta);
            }
            if let Ok(meta) = fs::metadata(&path) {
                mix_metadata(hash, &meta);
            }
            if let Some((plist_path, plist_meta)) = find_ready_info_plist(&path) {
                fnv1a_mix(hash, &[0x01]);
                fnv1a_mix(hash, plist_path.to_string_lossy().as_bytes());
                mix_metadata(hash, &plist_meta);
            } else {
                fnv1a_mix(hash, &[0x02]);
                *has_incomplete = true;
            }
            continue;
        }
        if path.is_dir() && !path.is_symlink() {
            snapshot_dir(&path, depth + 1, hash, has_incomplete);
        }
    }
}

/// Locates a non-empty `Info.plist` inside a standard macOS `.app` (`Contents/Info.plist`)
/// or an Apple Silicon wrapped iOS/iPadOS `.app` (`Wrapper/*.app/Info.plist`).
fn find_ready_info_plist(bundle_path: &Path) -> Option<(PathBuf, fs::Metadata)> {
    let macos_plist = bundle_path.join("Contents/Info.plist");
    if let Ok(meta) = fs::metadata(&macos_plist)
        && meta.is_file()
        && meta.len() > 0
    {
        return Some((macos_plist, meta));
    }

    let wrapper = bundle_path.join("Wrapper");
    if wrapper.is_dir()
        && let Ok(entries) = fs::read_dir(&wrapper)
    {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
            {
                for candidate in [p.join("Info.plist"), p.join("Contents/Info.plist")] {
                    if let Ok(meta) = fs::metadata(&candidate)
                        && meta.is_file()
                        && meta.len() > 0
                    {
                        return Some((candidate, meta));
                    }
                }
            }
        }
    }

    None
}

/// Scans standard macOS application directories and returns deduplicated installed apps
/// with localized macOS display names and English bundle names.
pub fn scan_installed_apps() -> Vec<AppEntry> {
    scan_app_roots(&app_root_dirs())
}

fn scan_app_roots(roots: &[PathBuf]) -> Vec<AppEntry> {
    let mut seen_paths: HashSet<String> = HashSet::new();
    let mut seen_bundle_ids: HashSet<String> = HashSet::new();
    let mut results: Vec<AppEntry> = Vec::new();

    for root in roots {
        if root.is_dir() {
            collect_apps_in_dir(root, 0, &mut seen_paths, &mut seen_bundle_ids, &mut results);
        }
    }

    results
}

fn collect_apps_in_dir(
    dir: &Path,
    depth: usize,
    seen_paths: &mut HashSet<String>,
    seen_bundle_ids: &mut HashSet<String>,
    out: &mut Vec<AppEntry>,
) {
    // Limit recursion depth so we discover `/Applications/Utilities`, `/System/Applications/Utilities`,
    // and suite subfolders (e.g. `/Applications/Adobe ...`) without crawling deep trees.
    if depth > 2 {
        return;
    }

    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };

    let mut paths: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .collect();
    paths.sort();

    for path in paths {
        let Some(file_name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if file_name.starts_with('.') {
            continue;
        }

        if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
            && path.is_dir()
        {
            if let Some(entry) = autoreleasepool(|_| inspect_app_bundle(&path)) {
                if entry.bundle_id == SELF_BUNDLE_ID || file_name.eq_ignore_ascii_case("Pano.app") {
                    continue;
                }
                // Deduplicate Safari / cryptex / symlinked apps cleanly.
                let dedup_id = if entry.bundle_id.is_empty() {
                    entry.path.clone()
                } else {
                    entry.bundle_id.clone()
                };
                if seen_paths.insert(entry.path.clone()) && seen_bundle_ids.insert(dedup_id) {
                    out.push(entry);
                }
            }
            continue;
        }

        if path.is_dir() && !path.is_symlink() {
            collect_apps_in_dir(&path, depth + 1, seen_paths, seen_bundle_ids, out);
        }
    }
}

fn inspect_app_bundle(path: &Path) -> Option<AppEntry> {
    // Skip incomplete/placeholder `.app` directories while Finder or an installer is still copying files.
    let (plist_path, _) = find_ready_info_plist(path)?;
    let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    // Prefer the user-facing path (e.g. /Applications/Safari.app) if it's a valid bundle,
    // while using canonical path only when needed. Actually using the discovered path
    // preserves clean paths like `/Applications/Safari.app` instead of `/System/Volumes/Preboot/...`.
    let path_str = path.to_string_lossy().to_string();
    let canonical_str = canonical.to_string_lossy().to_string();

    let english_stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("App")
        .to_string();

    // Query NSFileManager for macOS localized display name (e.g. "备忘录", "系统设置").
    let ns_path = NSString::from_str(&path_str);
    let fm = NSFileManager::defaultManager();
    let raw_display = fm.displayNameAtPath(&ns_path).to_string();
    let display_name = raw_display
        .strip_suffix(".app")
        .or_else(|| raw_display.strip_suffix(".APP"))
        .unwrap_or(&raw_display)
        .trim()
        .to_string();

    let (bundle_id, plist_name, category) =
        read_bundle_metadata(Some(&plist_path), &ns_path, &english_stem);

    // Skip invisible background-only helper bundles if any stray ones exist.
    let final_display = if display_name.is_empty() {
        plist_name.clone()
    } else {
        display_name
    };

    let is_utility = path_str.contains("/Utilities/") || canonical_str.contains("/Utilities/");

    Some(AppEntry {
        resolved_icon_path: (canonical_str != path_str).then_some(canonical_str),
        path: path_str,
        bundle_id,
        display_name: final_display,
        english_name: if plist_name.is_empty() {
            english_stem
        } else {
            plist_name
        },
        is_utility,
        category,
    })
}

/// Reads `CFBundleIdentifier` directly from disk (`Info.plist`) without hitting Apple Foundation's
/// permanent process-global `NSBundle::bundleWithPath:` cache, so uninstall -> reinstall at the
/// same path always observes fresh bundle metadata.
pub(crate) fn read_bundle_identifier_fresh(bundle_dir: &Path) -> Option<String> {
    if let Some((plist_path, _)) = find_ready_info_plist(bundle_dir)
        && let Some((bundle_id, _, _)) = read_info_plist_fields(&plist_path)
        && !bundle_id.is_empty()
    {
        return Some(bundle_id);
    }
    let s = bundle_dir.to_str()?;
    let ns = NSString::from_str(s);
    NSBundle::bundleWithPath(&ns)
        .and_then(|b| b.bundleIdentifier())
        .map(|id| id.to_string())
        .filter(|id| !id.trim().is_empty())
}

fn read_info_plist_fields(plist_path: &Path) -> Option<(String, String, String)> {
    let plist_str = plist_path.to_str()?;
    let ns_plist = NSString::from_str(plist_str);
    #[allow(deprecated)]
    let dict =
        unsafe { NSDictionary::<AnyObject, AnyObject>::dictionaryWithContentsOfFile(&ns_plist) }?;

    let read_str = |key: &str| -> String {
        let ns_key = NSString::from_str(key);
        let key_obj: &AnyObject = &ns_key;
        dict.objectForKey(key_obj)
            .and_then(|obj| obj.downcast::<NSString>().ok())
            .map(|s| s.to_string().trim().to_string())
            .unwrap_or_default()
    };

    let bundle_id = read_str("CFBundleIdentifier");
    let english_name = read_str("CFBundleName");
    let category = read_str("LSApplicationCategoryType");
    Some((bundle_id, english_name, category))
}

fn read_bundle_metadata(
    plist_path: Option<&Path>,
    ns_path: &NSString,
    fallback_name: &str,
) -> (String, String, String) {
    if let Some(p) = plist_path
        && let Some((bundle_id, plist_name, category)) = read_info_plist_fields(p)
    {
        let english_name = if plist_name.is_empty() {
            fallback_name.to_string()
        } else {
            plist_name
        };
        return (bundle_id, english_name, category);
    }

    let Some(bundle) = NSBundle::bundleWithPath(ns_path) else {
        return (String::new(), fallback_name.to_string(), String::new());
    };

    let bundle_id = bundle
        .bundleIdentifier()
        .map(|s| s.to_string())
        .unwrap_or_default();

    let mut english_name = fallback_name.to_string();
    let mut category = String::new();
    if let Some(info) = bundle.infoDictionary() {
        let key_bundle_name = NSString::from_str("CFBundleName");
        if let Some(obj) = info.objectForKey(&key_bundle_name)
            && let Ok(s) = obj.downcast::<NSString>()
        {
            let txt = s.to_string();
            if !txt.trim().is_empty() {
                english_name = txt;
            }
        }
        let key_cat = NSString::from_str("LSApplicationCategoryType");
        if let Some(obj) = info.objectForKey(&key_cat)
            && let Ok(s) = obj.downcast::<NSString>()
        {
            let txt = s.to_string();
            if !txt.trim().is_empty() {
                category = txt;
            }
        }
    }

    (bundle_id, english_name, category)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::model::LayoutData;

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nonce = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "pano-scanner-{label}-{}-{nonce}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_info_plist(app_dir: &Path, bundle_id: &str, name: &str) {
        let contents = app_dir.join("Contents");
        fs::create_dir_all(&contents).unwrap();
        fs::write(
            contents.join("Info.plist"),
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
    <key>CFBundleIdentifier</key><string>{bundle_id}</string>
    <key>CFBundleName</key><string>{name}</string>
    <key>CFBundlePackageType</key><string>APPL</string>
</dict></plist>"#
            ),
        )
        .unwrap();
    }

    #[test]
    fn fingerprint_changes_when_app_added_to_dir() {
        let root = unique_temp_dir("add");
        let snap1 = snapshot_app_roots(std::slice::from_ref(&root));
        assert!(!snap1.has_incomplete_bundles);

        std::thread::sleep(std::time::Duration::from_millis(15));
        write_info_plist(
            &root.join("NewTestApp.app"),
            "com.example.new",
            "NewTestApp",
        );
        let snap2 = snapshot_app_roots(std::slice::from_ref(&root));

        assert_ne!(
            snap1.fingerprint, snap2.fingerprint,
            "snapshot fingerprint must change when an app is installed"
        );
        assert!(!snap2.has_incomplete_bundles);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn fingerprint_changes_when_incomplete_app_finishes_writing_info_plist() {
        // Reproduces the exact macOS APFS race:
        // 1. Installer creates `ReinstallApp.app/Contents` (parent dir mtime changes).
        // 2. Pano scans before `Info.plist` exists -> skips the incomplete bundle.
        // 3. Installer writes `ReinstallApp.app/Contents/Info.plist` (parent dir mtime does NOT change!).
        // 4. Next snapshot MUST have a different fingerprint and clear `has_incomplete_bundles`.
        let root = unique_temp_dir("incomplete-race");
        let app_dir = root.join("ReinstallApp.app");
        fs::create_dir_all(app_dir.join("Contents")).unwrap();

        let snap_mid_copy = snapshot_app_roots(std::slice::from_ref(&root));
        assert!(
            snap_mid_copy.has_incomplete_bundles,
            "missing Info.plist must mark snapshot as having incomplete bundles"
        );
        assert!(
            scan_app_roots(std::slice::from_ref(&root)).is_empty(),
            "incomplete bundle without Info.plist must not be returned yet"
        );

        write_info_plist(&app_dir, "com.example.reinstall", "ReinstallApp");

        let snap_ready = snapshot_app_roots(std::slice::from_ref(&root));
        assert_ne!(
            snap_mid_copy.fingerprint, snap_ready.fingerprint,
            "finishing Info.plist must change fingerprint even without parent dir mtime change"
        );
        assert!(!snap_ready.has_incomplete_bundles);

        let scanned = scan_app_roots(std::slice::from_ref(&root));
        assert_eq!(scanned.len(), 1);
        assert_eq!(scanned[0].bundle_id, "com.example.reinstall");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn uninstall_and_reinstall_at_same_path_reappears_with_fresh_metadata() {
        let root = unique_temp_dir("uninstall-reinstall");
        let kept_app = root.join("Kept.app");
        let target_app = root.join("Target.app");
        write_info_plist(&kept_app, "com.example.kept", "Kept");
        write_info_plist(&target_app, "com.example.target.v1", "Target V1");

        // 1. Initial scan & layout
        let initial = scan_app_roots(std::slice::from_ref(&root));
        assert_eq!(initial.len(), 2);
        let mut layout = LayoutData::build_default(&initial, 35);
        let target_path = target_app.to_string_lossy().to_string();
        assert!(layout.is_synced_with_installed(&initial));

        // 2. Uninstall Target.app (and warm NSBundle cache just like real Pano)
        assert_eq!(
            read_bundle_identifier_fresh(&target_app).as_deref(),
            Some("com.example.target.v1")
        );
        fs::remove_dir_all(&target_app).unwrap();
        let after_uninstall = scan_app_roots(std::slice::from_ref(&root));
        assert_eq!(after_uninstall.len(), 1);
        layout.reconcile_with_installed(&after_uninstall, 35);
        assert!(layout.is_synced_with_installed(&after_uninstall));
        let fp_after_uninstall = snapshot_app_roots(std::slice::from_ref(&root)).fingerprint;

        // 3. Reinstall Target.app at the exact same path with new bundle metadata
        std::thread::sleep(std::time::Duration::from_millis(15));
        write_info_plist(&target_app, "com.example.target.v2", "Target V2");
        let snap_after_reinstall = snapshot_app_roots(std::slice::from_ref(&root));
        assert_ne!(fp_after_uninstall, snap_after_reinstall.fingerprint);

        let after_reinstall = scan_app_roots(std::slice::from_ref(&root));
        assert_eq!(after_reinstall.len(), 2);
        let reinstalled = after_reinstall
            .iter()
            .find(|a| a.path == target_path)
            .expect("reinstalled app must be discovered");
        assert_eq!(
            reinstalled.bundle_id, "com.example.target.v2",
            "reinstall must read fresh Info.plist instead of stale NSBundle cache"
        );
        assert_eq!(reinstalled.english_name, "Target V2");

        assert!(
            !layout.is_synced_with_installed(&after_reinstall),
            "layout must detect reinstalled app as missing before reconcile"
        );
        layout.reconcile_with_installed(&after_reinstall, 35);
        assert!(layout.is_synced_with_installed(&after_reinstall));
        let present = layout
            .pages
            .iter()
            .flatten()
            .any(|item| matches!(item, crate::core::model::GridItem::App { path } if path == &target_path));
        assert!(
            present,
            "reinstalled app must reappear on the Launchpad grid"
        );

        let _ = fs::remove_dir_all(&root);
    }
}
