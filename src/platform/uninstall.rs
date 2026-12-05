use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use objc2_app_kit::NSRunningApplication;
use objc2_foundation::{NSBundle, NSString};

use crate::platform::icons;

/// A single user-scoped residual file/directory associated with an application.
#[derive(Debug, Clone)]
pub struct RelatedItem {
    pub path: PathBuf,
    pub category: &'static str,
    pub size_bytes: u64,
}

/// On-demand uninstall plan built when the user clicks `×` or "移到废纸篓".
#[derive(Debug, Clone)]
pub struct UninstallPlan {
    pub app_path: PathBuf,
    pub app_size_bytes: u64,
    pub bundle_ids: Vec<String>,
    pub related: Vec<RelatedItem>,
}

impl UninstallPlan {
    pub fn related_total_bytes(&self) -> u64 {
        self.related.iter().map(|r| r.size_bytes).sum()
    }

    pub fn total_bytes(&self) -> u64 {
        self.app_size_bytes.saturating_add(self.related_total_bytes())
    }
}

#[derive(Debug, Clone)]
pub struct UninstallReport {
    pub app_trashed: bool,
    pub related_trashed: usize,
    pub related_skipped: usize,
    pub app_error: Option<String>,
}

/// Formats bytes into crisp human-readable macOS units (`KB`, `MB`, `GB`).
pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", (b / KB).max(1.0))
    } else {
        format!("{bytes} B")
    }
}

fn read_bundle_id(bundle_dir: &Path) -> Option<String> {
    let s = bundle_dir.to_str()?;
    let ns = NSString::from_str(s);
    let bundle = NSBundle::bundleWithPath(&ns)?;
    let bid = bundle.bundleIdentifier()?.to_string();
    let trimmed = bid.trim();
    if is_safe_third_party_bundle_id(trimmed) {
        Some(trimmed.to_string())
    } else {
        None
    }
}

fn read_bundle_display_name(bundle_dir: &Path) -> Option<String> {
    let s = bundle_dir.to_str()?;
    let ns = NSString::from_str(s);
    let bundle = NSBundle::bundleWithPath(&ns)?;
    let info = bundle.infoDictionary()?;
    for key in ["CFBundleName", "CFBundleDisplayName"] {
        let k = NSString::from_str(key);
        if let Some(obj) = info.objectForKey(&k) {
            if let Ok(ns_val) = obj.downcast::<NSString>() {
                let val = ns_val.to_string();
                let trimmed = val.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
    }
    None
}

fn is_safe_third_party_bundle_id(bid: &str) -> bool {
    if bid.len() < 5 || !bid.contains('.') {
        return false;
    }
    let lower = bid.to_ascii_lowercase();
    if lower.starts_with("com.apple.") || lower.starts_with("dev.pano.") {
        return false;
    }
    // Reject path separators or wildcard characters
    !bid.contains('/') && !bid.contains('\\') && !bid.contains("..") && !bid.contains('*')
}

fn is_safe_exact_app_name(name: &str) -> bool {
    let t = name.trim();
    if t.chars().count() < 4 || t.contains('/') || t.contains('\\') || t.contains("..") {
        return false;
    }
    let lower = t.to_ascii_lowercase();
    !matches!(
        lower.as_str(),
        "app"
            | "apps"
            | "apple"
            | "audio"
            | "cache"
            | "caches"
            | "client"
            | "cloud"
            | "code"
            | "data"
            | "desktop"
            | "documents"
            | "downloads"
            | "finder"
            | "google"
            | "helper"
            | "home"
            | "icloud"
            | "launchpad"
            | "library"
            | "logs"
            | "macos"
            | "mail"
            | "manager"
            | "media"
            | "music"
            | "notes"
            | "photos"
            | "preferences"
            | "safari"
            | "service"
            | "settings"
            | "system"
            | "tools"
            | "update"
            | "updater"
            | "utilities"
            | "video"
            | "pano"
    )
}

/// Collects the main `.app` bundle ID plus any embedded `.appex` / LoginItem / `.xpc` child bundle IDs.
fn collect_bundle_ids(app_path: &Path, fallback_bundle_id: Option<&str>) -> Vec<String> {
    let mut ids = Vec::new();
    let mut seen = HashSet::new();
    let mut push_id = |bid: String| {
        let key = bid.to_ascii_lowercase();
        if seen.insert(key) {
            ids.push(bid);
        }
    };

    if let Some(bid) = read_bundle_id(app_path) {
        push_id(bid);
    } else if let Some(fb) = fallback_bundle_id {
        if is_safe_third_party_bundle_id(fb) {
            push_id(fb.to_string());
        }
    }

    let child_dirs = [
        app_path.join("Contents/PlugIns"),
        app_path.join("Contents/Library/LoginItems"),
        app_path.join("Contents/XPCServices"),
    ];
    for dir in child_dirs {
        if let Ok(entries) = fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
                    if matches!(ext, "appex" | "app" | "xpc") {
                        if let Some(child_bid) = read_bundle_id(&p) {
                            push_id(child_bid);
                        }
                    }
                }
            }
        }
    }

    ids
}

fn collect_safe_app_names(app_path: &Path) -> Vec<String> {
    let mut names = Vec::new();
    let mut seen = HashSet::new();
    let mut push_name = |raw: String| {
        let trimmed = raw.trim().to_string();
        if is_safe_exact_app_name(&trimmed) && seen.insert(trimmed.to_ascii_lowercase()) {
            names.push(trimmed);
        }
    };

    if let Some(stem) = app_path.file_stem().and_then(|s| s.to_str()) {
        push_name(stem.to_string());
    }
    if let Some(bundle_name) = read_bundle_display_name(app_path) {
        push_name(bundle_name);
    }
    names
}

/// Scans `$HOME/Library` on-demand for exact-match residual files belonging to `app_path`.
/// Uses strict `CFBundleIdentifier` + exact non-generic folder name matching only.
pub fn scan_app_uninstall(app_path_str: &str, fallback_bundle_id: Option<&str>) -> UninstallPlan {
    let app_path = PathBuf::from(app_path_str);
    let bundle_ids = collect_bundle_ids(&app_path, fallback_bundle_id);
    let app_names = collect_safe_app_names(&app_path);

    let deadline = Instant::now() + Duration::from_millis(140);
    let mut entry_budget = 14_000usize;
    let app_size_bytes = measure_path_size(&app_path, deadline, &mut entry_budget);

    let mut related = Vec::new();
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        let lib = home.join("Library");
        if lib.is_dir() && (!bundle_ids.is_empty() || !app_names.is_empty()) {
            related = scan_library_residuals(&lib, &bundle_ids, &app_names, deadline, &mut entry_budget);
        }
    }

    related.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes).then_with(|| a.path.cmp(&b.path)));

    UninstallPlan {
        app_path,
        app_size_bytes,
        bundle_ids,
        related,
    }
}

fn scan_library_residuals(
    library_dir: &Path,
    bundle_ids: &[String],
    app_names: &[String],
    deadline: Instant,
    entry_budget: &mut usize,
) -> Vec<RelatedItem> {
    let bids_lower: Vec<String> = bundle_ids.iter().map(|s| s.to_ascii_lowercase()).collect();
    let names_lower: Vec<String> = app_names.iter().map(|s| s.to_ascii_lowercase()).collect();

    let mut out = Vec::new();
    let mut seen = HashSet::new();

    let mut push_match = |path: PathBuf, category: &'static str, budget: &mut usize| {
        let key = path.to_string_lossy().to_ascii_lowercase();
        if seen.insert(key) {
            let size_bytes = measure_path_size(&path, deadline, budget);
            out.push(RelatedItem {
                path,
                category,
                size_bytes,
            });
        }
    };

    // 1. ~/Library/Preferences
    scan_dir_entries(&library_dir.join("Preferences"), |name_lower, path| {
        let matched = bids_lower.iter().any(|bid| {
            name_lower == format!("{bid}.plist")
                || (name_lower.starts_with(&format!("{bid}.")) && name_lower.ends_with(".plist"))
        });
        if matched {
            push_match(path, "偏好设置", entry_budget);
        }
    });

    // 2. ~/Library/Preferences/ByHost
    scan_dir_entries(&library_dir.join("Preferences/ByHost"), |name_lower, path| {
        let matched = bids_lower.iter().any(|bid| {
            name_lower.starts_with(&format!("{bid}.")) && name_lower.ends_with(".plist")
        });
        if matched {
            push_match(path, "偏好设置", entry_budget);
        }
    });

    // 3. ~/Library/Application Support
    scan_dir_entries(&library_dir.join("Application Support"), |name_lower, path| {
        let matched = bids_lower.iter().any(|bid| name_lower == *bid)
            || names_lower.iter().any(|n| name_lower == *n);
        if matched {
            push_match(path, "应用数据", entry_budget);
        }
    });

    // 4. ~/Library/Caches
    scan_dir_entries(&library_dir.join("Caches"), |name_lower, path| {
        let matched = bids_lower
            .iter()
            .any(|bid| name_lower == *bid || name_lower.starts_with(&format!("{bid}.")))
            || names_lower.iter().any(|n| name_lower == *n);
        if matched {
            push_match(path, "缓存", entry_budget);
        }
    });

    // 5. ~/Library/Containers (sandboxed app + .appex extensions)
    scan_dir_entries(&library_dir.join("Containers"), |name_lower, path| {
        if bids_lower.iter().any(|bid| name_lower == *bid) {
            push_match(path, "沙盒容器", entry_budget);
        }
    });

    // 6. ~/Library/Group Containers (ONLY exact `.<bundle_id>` suffix; never shared suite containers)
    scan_dir_entries(&library_dir.join("Group Containers"), |name_lower, path| {
        let matched = bids_lower
            .iter()
            .any(|bid| name_lower == *bid || name_lower.ends_with(&format!(".{bid}")));
        if matched {
            push_match(path, "沙盒容器", entry_budget);
        }
    });

    // 7. ~/Library/Saved Application State
    scan_dir_entries(
        &library_dir.join("Saved Application State"),
        |name_lower, path| {
            if bids_lower
                .iter()
                .any(|bid| name_lower == format!("{bid}.savedstate"))
            {
                push_match(path, "窗口状态", entry_budget);
            }
        },
    );

    // 8. ~/Library/HTTPStorages
    scan_dir_entries(&library_dir.join("HTTPStorages"), |name_lower, path| {
        let matched = bids_lower.iter().any(|bid| {
            name_lower == *bid || name_lower == format!("{bid}.binarycookies")
        });
        if matched {
            push_match(path, "网络存储", entry_budget);
        }
    });

    // 9. ~/Library/WebKit
    scan_dir_entries(&library_dir.join("WebKit"), |name_lower, path| {
        if bids_lower.iter().any(|bid| name_lower == *bid) {
            push_match(path, "网页缓存", entry_budget);
        }
    });

    // 10. ~/Library/Logs
    scan_dir_entries(&library_dir.join("Logs"), |name_lower, path| {
        let matched = bids_lower.iter().any(|bid| name_lower == *bid)
            || names_lower.iter().any(|n| name_lower == *n);
        if matched {
            push_match(path, "日志", entry_budget);
        }
    });

    // 11. ~/Library/Cookies
    scan_dir_entries(&library_dir.join("Cookies"), |name_lower, path| {
        if bids_lower
            .iter()
            .any(|bid| name_lower == format!("{bid}.binarycookies"))
        {
            push_match(path, "网络存储", entry_budget);
        }
    });

    // 12. ~/Library/Application Scripts
    scan_dir_entries(&library_dir.join("Application Scripts"), |name_lower, path| {
        if bids_lower.iter().any(|bid| name_lower == *bid) {
            push_match(path, "扩展脚本", entry_budget);
        }
    });

    // 13. ~/Library/LaunchAgents (user background helpers)
    scan_dir_entries(&library_dir.join("LaunchAgents"), |name_lower, path| {
        let matched = bids_lower.iter().any(|bid| {
            name_lower == format!("{bid}.plist")
                || (name_lower.starts_with(&format!("{bid}.")) && name_lower.ends_with(".plist"))
        });
        if matched {
            push_match(path, "后台启动项", entry_budget);
        }
    });

    out
}

fn scan_dir_entries<F: FnMut(&str, PathBuf)>(dir: &Path, mut visit: F) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if let Some(s) = name.to_str() {
            let lower = s.to_ascii_lowercase();
            visit(&lower, entry.path());
        }
    }
}

fn measure_path_size(root: &Path, deadline: Instant, budget: &mut usize) -> u64 {
    let Ok(meta) = fs::symlink_metadata(root) else {
        return 0;
    };
    if !meta.is_dir() {
        return meta.len();
    }
    let mut total = 0u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if *budget == 0 || Instant::now() >= deadline {
            break;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if *budget == 0 {
                break;
            }
            *budget -= 1;
            let Ok(m) = entry.metadata() else {
                continue;
            };
            let ft = m.file_type();
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                stack.push(entry.path());
            } else {
                total = total.saturating_add(m.len());
            }
        }
    }
    total
}

/// Gracefully asks any running instances of the app to quit before trashing its data.
fn terminate_running_bundle_ids(bundle_ids: &[String]) {
    for bid in bundle_ids {
        let ns_bid = NSString::from_str(bid);
        let running = NSRunningApplication::runningApplicationsWithBundleIdentifier(&ns_bid);
        for app in running.iter() {
            let _ = app.terminate();
        }
    }
}

/// Best-effort unload of a user `~/Library/LaunchAgents/*.plist` before moving it to Trash.
fn bootout_user_launch_agent(plist_path: &Path) {
    unsafe extern "C" {
        fn getuid() -> u32;
    }
    let Some(path_str) = plist_path.to_str() else {
        return;
    };
    let uid = unsafe { getuid() };
    let _ = Command::new("/bin/launchctl")
        .args(["bootout", &format!("gui/{uid}"), path_str])
        .output();
}

/// Executes uninstall safely by moving items to the macOS Trash (never `rm -rf`).
/// If moving the `.app` itself fails, stops immediately without touching any related files.
pub fn execute_uninstall(plan: &UninstallPlan, clean_related: bool) -> UninstallReport {
    if clean_related {
        terminate_running_bundle_ids(&plan.bundle_ids);
    }

    let Some(app_str) = plan.app_path.to_str() else {
        return UninstallReport {
            app_trashed: false,
            related_trashed: 0,
            related_skipped: 0,
            app_error: Some("应用路径无效".to_string()),
        };
    };

    if let Err(err) = icons::move_app_to_trash(app_str) {
        return UninstallReport {
            app_trashed: false,
            related_trashed: 0,
            related_skipped: 0,
            app_error: Some(err),
        };
    }

    let mut related_trashed = 0usize;
    let mut related_skipped = 0usize;
    if clean_related {
        for item in &plan.related {
            if item.category == "后台启动项" {
                bootout_user_launch_agent(&item.path);
            }
            if let Some(p_str) = item.path.to_str() {
                if icons::move_app_to_trash(p_str).is_ok() {
                    related_trashed += 1;
                } else {
                    related_skipped += 1;
                }
            }
        }
    }

    UninstallReport {
        app_trashed: true,
        related_trashed,
        related_skipped,
        app_error: None,
    }
}

/// Formats a compact, user-friendly summary of discovered related items for the confirmation Sheet.
pub fn summarize_related_for_alert(plan: &UninstallPlan) -> String {
    if plan.related.is_empty() {
        return format!(
            "应用本体约 {}，未在用户资源库发现额外关联数据。\n移除后将放入系统废纸篓，随时可还原。",
            format_bytes(plan.app_size_bytes)
        );
    }

    let mut categories = Vec::new();
    for item in &plan.related {
        if !categories.contains(&item.category) {
            categories.push(item.category);
        }
    }

    let home = std::env::var("HOME").unwrap_or_default();
    let mut preview_lines = Vec::new();
    for item in plan.related.iter().take(5) {
        let display_path = item.path.to_string_lossy();
        let short = if !home.is_empty() && display_path.starts_with(&home) {
            format!("~{}", &display_path[home.len()..])
        } else {
            display_path.into_owned()
        };
        preview_lines.push(format!(
            "• [{}] {} ({})",
            item.category,
            short,
            format_bytes(item.size_bytes)
        ));
    }
    if plan.related.len() > 5 {
        preview_lines.push(format!("• 等共 {} 项关联文件", plan.related.len()));
    }

    format!(
        "应用本体 {}，另检测到 {} 项相关数据（{}，约 {}）：\n{}\n\n• 仅删除应用：保留配置与数据，重装后可继续使用\n• 彻底清理：将应用与上述全部残留一起移入系统废纸篓（仍可从废纸篓恢复）",
        format_bytes(plan.app_size_bytes),
        plan.related.len(),
        categories.join("、"),
        format_bytes(plan.related_total_bytes()),
        preview_lines.join("\n"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_bytes_human_readable() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2 KB");
        assert_eq!(format_bytes(15 * 1024 * 1024), "15.0 MB");
        assert_eq!(format_bytes(2 * 1024 * 1024 * 1024), "2.00 GB");
    }

    #[test]
    fn exact_residual_scan_matches_only_target_app() {
        let base = std::env::temp_dir().join(format!("pano_uninstall_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let lib = base.join("Library");
        for sub in [
            "Preferences",
            "Caches",
            "Application Support",
            "Containers",
            "Group Containers",
            "Saved Application State",
            "LaunchAgents",
            "HTTPStorages",
            "Logs",
        ] {
            fs::create_dir_all(lib.join(sub)).unwrap();
        }

        // Target files (MUST match)
        fs::write(lib.join("Preferences/com.example.DemoApp.plist"), b"1234").unwrap();
        fs::write(lib.join("Preferences/com.example.DemoApp.helper.plist"), b"12").unwrap();
        fs::create_dir_all(lib.join("Caches/com.example.DemoApp")).unwrap();
        fs::write(lib.join("Caches/com.example.DemoApp/cache.bin"), b"abcdef").unwrap();
        fs::create_dir_all(lib.join("Application Support/DemoApp")).unwrap();
        fs::create_dir_all(lib.join("Containers/com.example.DemoApp")).unwrap();
        fs::create_dir_all(lib.join("Group Containers/ABCDE12345.com.example.DemoApp")).unwrap();
        fs::create_dir_all(lib.join("Saved Application State/com.example.DemoApp.savedState")).unwrap();
        fs::write(lib.join("LaunchAgents/com.example.DemoApp.agent.plist"), b"x").unwrap();

        // Unrelated files (MUST NOT match!)
        fs::write(lib.join("Preferences/com.example.OtherApp.plist"), b"no").unwrap();
        fs::write(lib.join("Preferences/com.example.DemoAppTwo.plist"), b"no").unwrap();
        fs::create_dir_all(lib.join("Group Containers/ABCDE12345.com.example.shared")).unwrap();
        fs::create_dir_all(lib.join("Application Support/DemoApp Extra")).unwrap();

        let mut budget = 10_000;
        let items = scan_library_residuals(
            &lib,
            &["com.example.DemoApp".to_string()],
            &["DemoApp".to_string()],
            Instant::now() + Duration::from_secs(2),
            &mut budget,
        );

        let names: Vec<String> = items
            .iter()
            .map(|i| i.path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();

        assert_eq!(items.len(), 8, "unexpected matches: {names:?}");
        assert!(names.iter().any(|n| n == "com.example.DemoApp.plist"));
        assert!(names.iter().any(|n| n == "com.example.DemoApp.helper.plist"));
        assert!(names.iter().any(|n| n == "ABCDE12345.com.example.DemoApp"));
        assert!(names.iter().any(|n| n == "DemoApp"));
        assert!(!names.iter().any(|n| n.contains("OtherApp")));
        assert!(!names.iter().any(|n| n.contains("DemoAppTwo")));
        assert!(!names.iter().any(|n| n.contains("shared")));
        assert!(!names.iter().any(|n| n.contains("Extra")));

        let _ = fs::remove_dir_all(&base);
    }
}
