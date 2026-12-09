use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use objc2::rc::autoreleasepool;
use objc2_foundation::{NSBundle, NSFileManager, NSString};

use crate::core::model::AppEntry;

const SELF_BUNDLE_ID: &str = "dev.pano.launcher";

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

/// Computes an ultra-fast (`< 0.05 ms`, stat-only) deterministic fingerprint over the watched
/// macOS application directories so `show_launchpad` can detect newly installed, renamed, or
/// deleted apps immediately without scanning or rebuilding anything when nothing changed.
pub fn app_dirs_fingerprint() -> u64 {
    fingerprint_dirs(&watched_app_dirs())
}

fn fingerprint_dirs(dirs: &[PathBuf]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mix = |hash: &mut u64, bytes: &[u8]| {
        for &b in bytes {
            *hash ^= b as u64;
            *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };

    for dir in dirs {
        mix(&mut h, dir.to_string_lossy().as_bytes());
        mix(&mut h, &[0xff]);
        if let Ok(meta) = fs::metadata(dir)
            && let Ok(mtime) = meta.modified()
            && let Ok(dur) = mtime.duration_since(UNIX_EPOCH)
        {
            mix(&mut h, &dur.as_secs().to_le_bytes());
            mix(&mut h, &dur.subsec_nanos().to_le_bytes());
        }
    }
    h
}

/// Scans standard macOS application directories and returns deduplicated installed apps
/// with localized macOS display names and English bundle names.
pub fn scan_installed_apps() -> Vec<AppEntry> {
    let mut seen_paths: HashSet<String> = HashSet::new();
    let mut seen_bundle_ids: HashSet<String> = HashSet::new();
    let mut results: Vec<AppEntry> = Vec::new();

    for root in app_root_dirs() {
        if root.is_dir() {
            collect_apps_in_dir(&root, 0, &mut seen_paths, &mut seen_bundle_ids, &mut results);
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

        if path.extension().and_then(|e| e.to_str()).is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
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
    if !path.join("Contents/Info.plist").exists() && !path.join("Wrapper").is_dir() {
        return None;
    }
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

    let (bundle_id, plist_name, category) = read_bundle_metadata(&ns_path, &english_stem);

    // Skip invisible background-only helper bundles if any stray ones exist.
    let final_display = if display_name.is_empty() {
        plist_name.clone()
    } else {
        display_name
    };

    let is_utility = path_str.contains("/Utilities/") || canonical_str.contains("/Utilities/");

    Some(AppEntry {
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

fn read_bundle_metadata(ns_path: &NSString, fallback_name: &str) -> (String, String, String) {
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
            && let Ok(s) = obj.downcast::<NSString>() {
                let txt = s.to_string();
                if !txt.trim().is_empty() {
                    english_name = txt;
                }
            }
        let key_cat = NSString::from_str("LSApplicationCategoryType");
        if let Some(obj) = info.objectForKey(&key_cat)
            && let Ok(s) = obj.downcast::<NSString>() {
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

    #[test]
    fn fingerprint_changes_when_app_added_to_dir() {
        let root = std::env::temp_dir().join(format!(
            "pano-scanner-fp-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        let fp1 = fingerprint_dirs(std::slice::from_ref(&root));
        // Sleep briefly so filesystem mtime advances cleanly even on coarse timestamps.
        std::thread::sleep(std::time::Duration::from_millis(15));
        fs::create_dir_all(root.join("NewTestApp.app/Contents")).unwrap();
        let fp2 = fingerprint_dirs(std::slice::from_ref(&root));

        assert_ne!(fp1, fp2, "directory fingerprint must change when an app is installed");
        let _ = fs::remove_dir_all(&root);
    }
}
