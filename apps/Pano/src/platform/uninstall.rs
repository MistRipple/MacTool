use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use objc2_app_kit::NSRunningApplication;
use objc2_foundation::NSString;

use crate::core::scanner;
use crate::platform::icons;

/// A single user-scoped residual file/directory associated with an application.
#[derive(Debug, Clone)]
pub struct RelatedItem {
    pub path: PathBuf,
    reviewed: mistkit::filesystem::Reviewed,
    pub category: &'static str,
    pub size_bytes: u64,
}

/// On-demand uninstall plan built when the user clicks `×` or "移到废纸篓".
#[derive(Debug, Clone)]
pub struct UninstallPlan {
    pub app_path: PathBuf,
    original: Option<mistkit::filesystem::Identity>,
    home: Option<PathBuf>,
    pub app_size_bytes: u64,
    pub bundle_ids: Vec<String>,
    pub related: Vec<RelatedItem>,
}

impl UninstallPlan {
    pub fn related_total_bytes(&self) -> u64 {
        self.related.iter().map(|r| r.size_bytes).sum()
    }

    pub fn total_bytes(&self) -> u64 {
        self.app_size_bytes
            .saturating_add(self.related_total_bytes())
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
    let bid = scanner::read_bundle_identifier_fresh(bundle_dir)?;
    let trimmed = bid.trim();
    if is_safe_third_party_bundle_id(trimmed) {
        Some(trimmed.to_string())
    } else {
        None
    }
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
    } else if let Some(fb) = fallback_bundle_id
        && is_safe_third_party_bundle_id(fb)
    {
        push_id(fb.to_string());
    }

    // A LoginItems or PlugIns symlink can point to a separately installed app.
    let Ok(app_root) = app_path.canonicalize() else {
        return ids;
    };
    let child_dirs = [
        app_root.join("Contents/PlugIns"),
        app_root.join("Contents/Library/LoginItems"),
        app_root.join("Contents/XPCServices"),
    ];
    for dir in child_dirs {
        if let Ok(entries) = fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if let Some(ext) = p.extension().and_then(|e| e.to_str())
                    && matches!(ext, "appex" | "app" | "xpc")
                    && let Ok(child) = p.canonicalize()
                    && child.starts_with(&app_root)
                    && let Some(child_bid) = read_bundle_id(&child)
                {
                    push_id(child_bid);
                }
            }
        }
    }

    ids
}

/// Scans `$HOME/Library` on demand using the app and its embedded bundles' exact identifiers.
/// Display names and group containers can be shared by multiple installed apps.
pub fn scan_app_uninstall(app_path_str: &str, fallback_bundle_id: Option<&str>) -> UninstallPlan {
    let library = std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Library"));
    let path = PathBuf::from(app_path_str);
    let ids = collect_bundle_ids(&path, fallback_bundle_id);
    let allow = library
        .as_deref()
        .and_then(Path::parent)
        .is_some_and(|h| mistkit::bundle::exclusive_owner(&path, &ids, h));
    scan_app_in_library(path, ids, library.as_deref(), allow)
}

fn scan_app_in_library(
    app_path: PathBuf,
    bundle_ids: Vec<String>,
    library: Option<&Path>,
    allow: bool,
) -> UninstallPlan {
    let deadline = Instant::now() + Duration::from_millis(140);
    let mut entry_budget = 14_000usize;
    let app_size_bytes = measure_path_size(&app_path, deadline, &mut entry_budget);

    let home = library.and_then(Path::parent).map(Path::to_owned);
    let original = mistkit::filesystem::Identity::read(&app_path).ok();
    let mut related = if let Some(lib) = library
        && read_bundle_id(&app_path).is_some()
        && allow
        && !bundle_ids.is_empty()
        && lib.is_dir()
    {
        scan_library_residuals(lib, &bundle_ids, deadline, &mut entry_budget)
    } else {
        Vec::new()
    };

    related.sort_by(|a, b| {
        b.size_bytes
            .cmp(&a.size_bytes)
            .then_with(|| a.path.cmp(&b.path))
    });

    UninstallPlan {
        home,
        original,
        app_path,
        app_size_bytes,
        bundle_ids,
        related,
    }
}

fn scan_library_residuals(
    library_dir: &Path,
    bundle_ids: &[String],
    deadline: Instant,
    entry_budget: &mut usize,
) -> Vec<RelatedItem> {
    let bids_lower: Vec<String> = bundle_ids.iter().map(|s| s.to_ascii_lowercase()).collect();
    let known_id = |id: &str| bids_lower.iter().any(|bid| bid == id);
    let known_plist = |name: &str| name.strip_suffix(".plist").is_some_and(known_id);

    let mut out = Vec::new();
    let mut seen = HashSet::new();

    let mut push_match = |path: PathBuf, category: &'static str, budget: &mut usize| {
        let key = path.to_string_lossy().to_ascii_lowercase();
        if seen.insert(key) {
            if *budget == 0 || Instant::now() > deadline {
                return;
            }
            let Ok(reviewed) = mistkit::filesystem::Reviewed::capture(&path) else {
                return;
            };
            let size_bytes = reviewed.bytes;
            out.push(RelatedItem {
                reviewed,
                path,
                category,
                size_bytes,
            });
        }
    };

    // 1. ~/Library/Preferences
    scan_dir_entries(&library_dir.join("Preferences"), |name_lower, path| {
        if known_plist(name_lower) {
            push_match(path, "偏好设置", entry_budget);
        }
    });

    // 2. ~/Library/Preferences/ByHost
    scan_dir_entries(
        &library_dir.join("Preferences/ByHost"),
        |name_lower, path| {
            if let Some((id, host)) = name_lower
                .strip_suffix(".plist")
                .and_then(|stem| stem.rsplit_once('.'))
                && known_id(id)
                && is_host_uuid(host)
            {
                push_match(path, "偏好设置", entry_budget);
            }
        },
    );

    // 3. ~/Library/Application Support
    scan_dir_entries(
        &library_dir.join("Application Support"),
        |name_lower, path| {
            if known_id(name_lower) {
                push_match(path, "应用数据", entry_budget);
            }
        },
    );

    // 4. ~/Library/Caches
    scan_dir_entries(&library_dir.join("Caches"), |name_lower, path| {
        if known_id(name_lower) {
            push_match(path, "缓存", entry_budget);
        }
    });

    // 5. ~/Library/Containers (sandboxed app + .appex extensions)
    scan_dir_entries(&library_dir.join("Containers"), |name_lower, path| {
        if known_id(name_lower) {
            push_match(path, "沙盒容器", entry_budget);
        }
    });

    // Skip ~/Library/Group Containers: even a group named after the app can have other members.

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
        let matched = bids_lower
            .iter()
            .any(|bid| name_lower == *bid || name_lower == format!("{bid}.binarycookies"));
        if matched {
            push_match(path, "网络存储", entry_budget);
        }
    });

    // 9. ~/Library/WebKit
    scan_dir_entries(&library_dir.join("WebKit"), |name_lower, path| {
        if known_id(name_lower) {
            push_match(path, "网页缓存", entry_budget);
        }
    });

    // 10. ~/Library/Logs
    scan_dir_entries(&library_dir.join("Logs"), |name_lower, path| {
        if known_id(name_lower) {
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
    scan_dir_entries(
        &library_dir.join("Application Scripts"),
        |name_lower, path| {
            if known_id(name_lower) {
                push_match(path, "扩展脚本", entry_budget);
            }
        },
    );

    // 13. ~/Library/LaunchAgents (user background helpers)
    scan_dir_entries(&library_dir.join("LaunchAgents"), |name_lower, path| {
        if known_plist(name_lower) {
            push_match(path, "后台启动项", entry_budget);
        }
    });

    out
}

fn is_host_uuid(host: &str) -> bool {
    host.len() == 36
        && host.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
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
    let reject = || UninstallReport {
        app_trashed: false,
        related_trashed: 0,
        related_skipped: plan.related.len(),
        app_error: Some(
            crate::core::i18n::active_lang()
                .pick(
                    "应用已变化或仍在运行，请重新检查",
                    "Application changed or is still running. Review again.",
                )
                .into(),
        ),
    };
    let valid = || {
        plan.original.is_some_and(|id| id.matches(&plan.app_path))
            && collect_bundle_ids(&plan.app_path, None) == plan.bundle_ids
    };
    if !valid() || plan.bundle_ids.is_empty() {
        return reject();
    }
    let running = || {
        plan.bundle_ids.iter().any(|id| {
            !NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(id))
                .is_empty()
        })
    };
    if running() {
        if !plan
            .home
            .as_ref()
            .is_some_and(|h| mistkit::bundle::exclusive_owner(&plan.app_path, &plan.bundle_ids, h))
        {
            return reject();
        }
        terminate_running_bundle_ids(&plan.bundle_ids);
        if !mistkit::bundle::wait_for_exit(running) || !valid() {
            return reject();
        }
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
            if plan.app_path.symlink_metadata().is_ok()
                || !item.reviewed.matches(&item.path)
                || !plan.home.as_ref().is_some_and(|h| {
                    mistkit::bundle::exclusive_owner(&plan.app_path, &plan.bundle_ids, h)
                })
                || running()
            {
                related_skipped += 1;
                continue;
            }
            if item.category == "后台启动项" {
                bootout_user_launch_agent(&item.path);
            }
            if let Some(p_str) = item.path.to_str() {
                if item.reviewed.matches(&item.path) && icons::move_app_to_trash(p_str).is_ok() {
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

use crate::core::i18n::{self, Lang};

/// Formats a compact, user-friendly summary of discovered related items for the confirmation Sheet.
pub fn summarize_related_for_alert(plan: &UninstallPlan) -> String {
    let lang = i18n::active_lang();
    if plan.related.is_empty() {
        let size = format_bytes(plan.app_size_bytes);
        return match lang {
            Lang::Zh => format!(
                "应用本体约 {size}。本次只会将应用移入废纸篓，共享容器和仅按应用名称命名的目录会保留。"
            ),
            Lang::En => format!(
                "App bundle size is about {size}. Only the app will be moved to Trash; shared containers and name-only folders will be preserved."
            ),
        };
    }

    let localized_cat = |cat: &'static str| -> &'static str {
        if lang == Lang::Zh {
            return cat;
        }
        match cat {
            "偏好设置" => "Preferences",
            "应用数据" => "App Data",
            "缓存" => "Cache",
            "沙盒容器" => "Container",
            "窗口状态" => "Saved State",
            "网络存储" => "Network Data",
            "网页缓存" => "WebKit Cache",
            "日志" => "Logs",
            "扩展脚本" => "App Scripts",
            "后台启动项" => "Launch Agent",
            other => other,
        }
    };

    let mut categories = Vec::new();
    for item in &plan.related {
        let label = localized_cat(item.category);
        if !categories.contains(&label) {
            categories.push(label);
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
            localized_cat(item.category),
            short,
            format_bytes(item.size_bytes)
        ));
    }
    if plan.related.len() > 5 {
        preview_lines.push(match lang {
            Lang::Zh => format!("• 等共 {} 项关联文件", plan.related.len()),
            Lang::En => format!("• and {} related item(s) in total", plan.related.len()),
        });
    }

    let app_sz = format_bytes(plan.app_size_bytes);
    let rel_sz = format_bytes(plan.related_total_bytes());
    let preview = preview_lines.join("\n");
    match lang {
        Lang::Zh => format!(
            "应用本体 {app_sz}，另检测到 {} 项相关数据（{}，约 {rel_sz}）。\n{preview}\n\n选择“仅删除应用”会保留这些数据。选择清理数据会将这些项目和应用一起移入废纸篓。共享容器和仅按应用名称命名的目录会保留。",
            plan.related.len(),
            categories.join("、"),
        ),
        Lang::En => format!(
            "App bundle: {app_sz}. Found {} related item(s) ({}, about {rel_sz}):\n{preview}\n\n\"App Only\" keeps these files. \"App & Data\" moves both the app and listed files to Trash. Shared containers and name-only folders are preserved.",
            plan.related.len(),
            categories.join(", "),
        ),
    }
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

    fn create_test_app(bundle: &Path, id: &str, name: &str) {
        let contents = bundle.join("Contents");
        fs::create_dir_all(&contents).unwrap();
        fs::write(
            contents.join("Info.plist"),
            format!(
                r#"<plist version="1.0"><dict>
                    <key>CFBundleIdentifier</key><string>{id}</string>
                    <key>CFBundleName</key><string>{name}</string>
                    <key>CFBundlePackageType</key><string>APPL</string>
                </dict></plist>"#
            ),
        )
        .unwrap();
    }

    #[test]
    fn residual_scan_separates_stable_beta_and_embedded_helper() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base =
            std::env::temp_dir().join(format!("pano-uninstall-{}-{nonce}", std::process::id()));
        fs::create_dir(&base).unwrap();
        let lib = base.join("Library");
        let stable = base.join("DemoApp.app");
        let beta = base.join("DemoApp Beta.app");
        create_test_app(&stable, "com.example.DemoApp", "DemoApp");
        create_test_app(&beta, "com.example.DemoApp.beta", "DemoApp");
        create_test_app(
            &stable.join("Contents/Library/LoginItems/Helper.app"),
            "com.example.DemoApp.helper",
            "Helper",
        );
        std::os::unix::fs::symlink(&beta, stable.join("Contents/Library/LoginItems/Beta.app"))
            .unwrap();

        let stable_paths = [
            "Preferences/com.example.DemoApp.plist",
            "Preferences/com.example.DemoApp.helper.plist",
            "Preferences/ByHost/com.example.DemoApp.01234567-89AB-CDEF-0123-456789ABCDEF.plist",
            "Preferences/ByHost/com.example.DemoApp.helper.01234567-89ab-cdef-0123-456789abcdef.plist",
            "Caches/com.example.DemoApp",
            "Caches/com.example.DemoApp.helper",
            "LaunchAgents/com.example.DemoApp.plist",
            "LaunchAgents/com.example.DemoApp.helper.plist",
            "Application Support/com.example.DemoApp",
            "Containers/com.example.DemoApp",
            "Saved Application State/com.example.DemoApp.savedState",
            "HTTPStorages/com.example.DemoApp.binarycookies",
            "WebKit/com.example.DemoApp",
            "Logs/com.example.DemoApp",
            "Cookies/com.example.DemoApp.binarycookies",
            "Application Scripts/com.example.DemoApp.helper",
        ];
        let beta_paths = [
            "Preferences/com.example.DemoApp.beta.plist",
            "Preferences/ByHost/com.example.DemoApp.beta.01234567-89AB-CDEF-0123-456789ABCDEF.plist",
            "Caches/com.example.DemoApp.beta",
            "LaunchAgents/com.example.DemoApp.beta.plist",
            "Application Support/com.example.DemoApp.beta",
            "Logs/com.example.DemoApp.beta",
        ];
        // Both apps declare the same name. Group membership can also span either bundle ID.
        let protected_paths = [
            "Application Support/DemoApp",
            "Caches/DemoApp",
            "Logs/DemoApp",
            "Group Containers/com.example.DemoApp",
            "Group Containers/ABCDE12345.com.example.DemoApp",
            "Group Containers/ABCDE12345.com.example.DemoApp.beta",
            "Preferences/com.example.OtherApp.plist",
            "Preferences/com.example.DemoAppTwo.plist",
            "Preferences/com.example.DemoApp.helper.extra.plist",
            "Preferences/ByHost/com.example.DemoApp.plist",
            "Preferences/ByHost/com.example.DemoApp.extra.plist",
            "Preferences/ByHost/com.example.DemoApp.01234567-89AB-CDEF-0123-456789ABCDEG.plist",
            "Preferences/ByHost/com.example.DemoApp.0123456789ABCDEF0123456789ABCDEF.plist",
            "Caches/com.example.DemoApp.agent",
            "LaunchAgents/com.example.DemoApp.agent.plist",
            "Group Containers/ABCDE12345.com.example.shared",
            "Group Containers/group.shared.com.example.DemoApp",
            "Application Support/DemoApp Extra",
        ];
        for relative in stable_paths
            .iter()
            .chain(&beta_paths)
            .chain(&protected_paths)
        {
            let path = lib.join(relative);
            if relative.ends_with(".plist") || relative.ends_with(".binarycookies") {
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, b"example").unwrap();
            } else {
                fs::create_dir_all(path).unwrap();
            }
        }

        let scan = |app: PathBuf| {
            let ids = collect_bundle_ids(&app, None);
            let allow = mistkit::bundle::sole_installation(&app, &ids, vec![base.clone()]);
            scan_app_in_library(app, ids, Some(&lib), allow)
                .related
                .into_iter()
                .map(|item| item.path.strip_prefix(&lib).unwrap().to_owned())
                .collect::<std::collections::BTreeSet<_>>()
        };
        let stable_result = scan(stable);
        let beta_result = scan(beta);
        fs::remove_dir_all(base).unwrap();
        assert_eq!(
            stable_result,
            stable_paths.map(PathBuf::from).into_iter().collect()
        );
        assert_eq!(
            beta_result,
            beta_paths.map(PathBuf::from).into_iter().collect()
        );
    }

    #[test]
    fn two_installs_do_not_offer_shared_preferences() {
        let d = mistkit::filesystem::Stage::new(&std::env::temp_dir()).unwrap();
        let a = d.path().join("Applications/A.app");
        let b = d.path().join("Applications/B.app");
        let lib = d.path().join("Library");
        for p in [&a, &b] {
            create_test_app(p, "org.example.editor", "Editor");
        }
        fs::create_dir_all(lib.join("Preferences")).unwrap();
        fs::write(lib.join("Preferences/org.example.editor.plist"), "prefs").unwrap();
        for app in [a, b] {
            let ids = collect_bundle_ids(&app, None);
            let allow =
                mistkit::bundle::sole_installation(&app, &ids, vec![d.path().join("Applications")]);
            assert!(!allow);
            assert!(
                scan_app_in_library(app, ids, Some(&lib), allow)
                    .related
                    .is_empty()
            );
        }
    }
}
