use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use objc2_foundation::{NSArray, NSDictionary, NSString, NSURL};

use crate::core::config::{EntrySource, FileTypeEntry, TemplateKind, real_home_dir};
use crate::core::naming::normalize_extension;

/// Information extracted from a single installed macOS `.app` bundle.
#[derive(Debug, Clone)]
pub struct InstalledAppInfo {
    pub app_name: String,
    pub bundle_id: String,
    pub editable_extensions: Vec<String>,
}

struct CuratedSpec {
    ext: &'static str,
    display_name: &'static str,
    windows_stem: &'static str,
    template_kind: TemplateKind,
    /// Priority in initial list (lower appears first).
    priority: u32,
    /// Enabled on first scan if an installed editor app supports it.
    enable_by_default_when_detected: bool,
    /// Always included even if no third-party app declares it (macOS ships TextEdit).
    always_include: bool,
}

const CURATED_SPECS: &[CuratedSpec] = &[
    CuratedSpec {
        ext: "txt",
        display_name: "纯文本文档",
        windows_stem: "新建文本文档",
        template_kind: TemplateKind::Empty,
        priority: 10,
        enable_by_default_when_detected: true,
        always_include: true,
    },
    CuratedSpec {
        ext: "md",
        display_name: "Markdown 文档",
        windows_stem: "新建 Markdown 文档",
        template_kind: TemplateKind::Empty,
        priority: 20,
        enable_by_default_when_detected: true,
        always_include: true,
    },
    CuratedSpec {
        ext: "docx",
        display_name: "Word 文档",
        windows_stem: "新建 Word 文档",
        template_kind: TemplateKind::Docx,
        priority: 30,
        enable_by_default_when_detected: true,
        always_include: false,
    },
    CuratedSpec {
        ext: "xlsx",
        display_name: "Excel 工作簿",
        windows_stem: "新建 Excel 工作簿",
        template_kind: TemplateKind::Xlsx,
        priority: 40,
        enable_by_default_when_detected: true,
        always_include: false,
    },
    CuratedSpec {
        ext: "pptx",
        display_name: "PowerPoint 演示文稿",
        windows_stem: "新建 PowerPoint 演示文稿",
        template_kind: TemplateKind::Pptx,
        priority: 50,
        enable_by_default_when_detected: true,
        always_include: false,
    },
    CuratedSpec {
        ext: "rtf",
        display_name: "富文本文档",
        windows_stem: "新建 RTF 文档",
        template_kind: TemplateKind::Rtf,
        priority: 60,
        enable_by_default_when_detected: false,
        always_include: true,
    },
    CuratedSpec {
        ext: "csv",
        display_name: "CSV 表格",
        windows_stem: "新建 CSV 表格",
        template_kind: TemplateKind::Empty,
        priority: 70,
        enable_by_default_when_detected: false,
        always_include: false,
    },
    CuratedSpec {
        ext: "json",
        display_name: "JSON 文件",
        windows_stem: "新建 JSON 文件",
        template_kind: TemplateKind::Json,
        priority: 80,
        enable_by_default_when_detected: false,
        always_include: false,
    },
    CuratedSpec {
        ext: "html",
        display_name: "HTML 网页",
        windows_stem: "新建 HTML 网页",
        template_kind: TemplateKind::Html,
        priority: 90,
        enable_by_default_when_detected: false,
        always_include: false,
    },
    CuratedSpec {
        ext: "yaml",
        display_name: "YAML 配置",
        windows_stem: "新建 YAML 配置",
        template_kind: TemplateKind::Empty,
        priority: 100,
        enable_by_default_when_detected: false,
        always_include: false,
    },
    CuratedSpec {
        ext: "xml",
        display_name: "XML 文档",
        windows_stem: "新建 XML 文档",
        template_kind: TemplateKind::Xml,
        priority: 110,
        enable_by_default_when_detected: false,
        always_include: false,
    },
    CuratedSpec {
        ext: "sh",
        display_name: "Shell 脚本",
        windows_stem: "新建 Shell 脚本",
        template_kind: TemplateKind::Shell,
        priority: 120,
        enable_by_default_when_detected: false,
        always_include: false,
    },
    CuratedSpec {
        ext: "py",
        display_name: "Python 脚本",
        windows_stem: "新建 Python 脚本",
        template_kind: TemplateKind::Empty,
        priority: 130,
        enable_by_default_when_detected: false,
        always_include: false,
    },
    CuratedSpec {
        ext: "js",
        display_name: "JavaScript 脚本",
        windows_stem: "新建 JavaScript 脚本",
        template_kind: TemplateKind::Empty,
        priority: 140,
        enable_by_default_when_detected: false,
        always_include: false,
    },
    CuratedSpec {
        ext: "ts",
        display_name: "TypeScript 文件",
        windows_stem: "新建 TypeScript 文件",
        template_kind: TemplateKind::Empty,
        priority: 150,
        enable_by_default_when_detected: false,
        always_include: false,
    },
    CuratedSpec {
        ext: "rs",
        display_name: "Rust 源文件",
        windows_stem: "新建 Rust 源文件",
        template_kind: TemplateKind::Empty,
        priority: 160,
        enable_by_default_when_detected: false,
        always_include: false,
    },
    CuratedSpec {
        ext: "sql",
        display_name: "SQL 脚本",
        windows_stem: "新建 SQL 脚本",
        template_kind: TemplateKind::Empty,
        priority: 170,
        enable_by_default_when_detected: false,
        always_include: false,
    },
    CuratedSpec {
        ext: "svg",
        display_name: "SVG 矢量图",
        windows_stem: "新建 SVG 矢量图",
        template_kind: TemplateKind::Svg,
        priority: 180,
        enable_by_default_when_detected: false,
        always_include: false,
    },
    CuratedSpec {
        ext: "drawio",
        display_name: "Draw.io 图表",
        windows_stem: "新建 Draw.io 图表",
        template_kind: TemplateKind::Drawio,
        priority: 190,
        enable_by_default_when_detected: false,
        always_include: false,
    },
    CuratedSpec {
        ext: "toml",
        display_name: "TOML 配置",
        windows_stem: "新建 TOML 配置",
        template_kind: TemplateKind::Empty,
        priority: 200,
        enable_by_default_when_detected: false,
        always_include: false,
    },
    CuratedSpec {
        ext: "css",
        display_name: "CSS 样式表",
        windows_stem: "新建 CSS 样式表",
        template_kind: TemplateKind::Empty,
        priority: 210,
        enable_by_default_when_detected: false,
        always_include: false,
    },
    CuratedSpec {
        ext: "tex",
        display_name: "LaTeX 文档",
        windows_stem: "新建 LaTeX 文档",
        template_kind: TemplateKind::Empty,
        priority: 220,
        enable_by_default_when_detected: false,
        always_include: false,
    },
    CuratedSpec {
        ext: "wps",
        display_name: "WPS 文字文档",
        windows_stem: "新建 WPS 文档",
        template_kind: TemplateKind::Docx,
        priority: 230,
        enable_by_default_when_detected: false,
        always_include: false,
    },
    CuratedSpec {
        ext: "et",
        display_name: "WPS 表格",
        windows_stem: "新建 WPS 表格",
        template_kind: TemplateKind::Xlsx,
        priority: 240,
        enable_by_default_when_detected: false,
        always_include: false,
    },
    CuratedSpec {
        ext: "dps",
        display_name: "WPS 演示",
        windows_stem: "新建 WPS 演示",
        template_kind: TemplateKind::Pptx,
        priority: 250,
        enable_by_default_when_detected: false,
        always_include: false,
    },
];

/// Extensions that should never be offered as "New empty file" candidates during dynamic app discovery.
const IGNORED_EXTENSIONS: &[&str] = &[
    "*",
    "****",
    "app",
    "appex",
    "dmg",
    "pkg",
    "mpkg",
    "zip",
    "tar",
    "gz",
    "tgz",
    "bz2",
    "xz",
    "7z",
    "rar",
    "iso",
    "img",
    "mp4",
    "mov",
    "m4v",
    "mkv",
    "avi",
    "webm",
    "flv",
    "wmv",
    "mp3",
    "wav",
    "flac",
    "aac",
    "m4a",
    "ogg",
    "jpg",
    "jpeg",
    "png",
    "gif",
    "heic",
    "heif",
    "webp",
    "bmp",
    "tiff",
    "tif",
    "ico",
    "icns",
    "raw",
    "cr2",
    "cr3",
    "nef",
    "arw",
    "dng",
    "pdf",
    "epub",
    "ttf",
    "otf",
    "woff",
    "woff2",
    "dylib",
    "so",
    "a",
    "o",
    "exe",
    "dll",
    "framework",
    "plugin",
    "bundle",
    "prefpane",
    "qlgenerator",
    "ds_store",
    "webloc",
    "url",
    "torrent",
    "crdownload",
    "part",
    "lock",
    "bin",
    "dat",
    "db",
    "sqlite",
    "sqlite3",
    "plist",
    "mobileprovision",
    "cer",
    "crt",
    "p12",
    "keychain",
    // Complex proprietary binary formats that would show "corrupted" if created as 0-byte files:
    "doc",
    "xls",
    "ppt",
    "pages",
    "numbers",
    "key",
    "psd",
    "ai",
    "sketch",
    "fig",
    "blend",
    "xmind",
];

/// Map standard macOS UTIs (`LSItemContentTypes`) to common file extensions.
fn extensions_for_uti(uti: &str) -> &'static [&'static str] {
    match uti.trim() {
        "public.plain-text" | "public.text" => &["txt"],
        "public.rtf" => &["rtf"],
        "net.daringfireball.markdown" | "public.markdown" => &["md"],
        "org.openxmlformats.wordprocessingml.document" => &["docx"],
        "org.openxmlformats.spreadsheetml.sheet" => &["xlsx"],
        "org.openxmlformats.presentationml.presentation" => &["pptx"],
        "public.comma-separated-values-text" => &["csv"],
        "public.json" => &["json"],
        "public.html" => &["html"],
        "public.xml" => &["xml"],
        "public.yaml" => &["yaml"],
        "public.shell-script" | "public.bash-script" | "public.zsh-script" => &["sh"],
        "public.python-script" => &["py"],
        "com.netscape.javascript-source" => &["js"],
        "public.typescript-source" => &["ts"],
        "public.svg-image" => &["svg"],
        "public.css" => &["css"],
        "public.source-code" => &["txt"],
        _ => &[],
    }
}

/// Infer well-known editable extensions from an app's bundle ID when its Info.plist
/// relies on dynamic UTIs or omits explicit legacy extension arrays.
fn inferred_extensions_for_bundle(bundle_id: &str) -> &'static [&'static str] {
    let lower = bundle_id.to_ascii_lowercase();
    if lower.contains("wpsoffice") || lower.contains("kingsoft") {
        return &[
            "docx", "xlsx", "pptx", "wps", "et", "dps", "txt", "rtf", "csv",
        ];
    }
    if lower == "com.microsoft.word" {
        return &["docx", "rtf", "txt"];
    }
    if lower == "com.microsoft.excel" {
        return &["xlsx", "csv"];
    }
    if lower == "com.microsoft.powerpoint" {
        return &["pptx"];
    }
    if lower.contains("libreoffice") || lower.contains("onlyoffice") {
        return &["docx", "xlsx", "pptx", "csv", "rtf", "txt"];
    }
    if lower.contains("apple.iwork.pages") {
        return &["docx", "rtf", "txt"];
    }
    if lower.contains("apple.iwork.numbers") {
        return &["xlsx", "csv"];
    }
    if lower.contains("apple.iwork.keynote") {
        return &["pptx"];
    }
    if lower.contains("microsoft.vscode")
        || lower.contains("todesktop.230313mzl4w4u92") // Cursor
        || lower.contains("zed.zed")
        || lower.contains("antigravity")
        || lower.contains("sublimetext")
        || lower.contains("notepadnext")
        || lower.contains("typora")
        || lower.contains("obsidian")
    {
        return &[
            "md", "txt", "json", "yaml", "html", "xml", "sh", "py", "js", "ts", "rs", "sql",
            "toml", "css",
        ];
    }
    if lower == "com.apple.textedit" {
        return &["txt", "rtf", "html"];
    }
    &[]
}

/// Rank which detected app is the best display attribution for an extension.
fn app_attribution_score(ext: &str, bundle_id: &str) -> u32 {
    let lower = bundle_id.to_ascii_lowercase();
    match ext {
        "docx" | "xlsx" | "pptx" => {
            if lower.starts_with("com.microsoft.") {
                100
            } else if lower.contains("wpsoffice") || lower.contains("kingsoft") {
                95
            } else if lower.contains("apple.iwork.") {
                85
            } else if lower.contains("libreoffice") || lower.contains("onlyoffice") {
                80
            } else {
                20
            }
        }
        "md" => {
            if lower.contains("typora") || lower.contains("obsidian") {
                100
            } else if lower.contains("vscode")
                || lower.contains("cursor")
                || lower.contains("antigravity")
                || lower.contains("zed")
            {
                90
            } else if lower.contains("notepadnext") {
                80
            } else {
                30
            }
        }
        "txt" | "rtf" => {
            if lower == "com.apple.textedit" {
                90
            } else if lower.contains("notepadnext") || lower.contains("vscode") {
                85
            } else {
                40
            }
        }
        _ => {
            if lower.contains("vscode")
                || lower.contains("cursor")
                || lower.contains("antigravity")
                || lower.contains("zed")
            {
                85
            } else if lower.starts_with("com.apple.") {
                50
            } else {
                70
            }
        }
    }
}

fn is_valid_creatable_extension(ext: &str) -> bool {
    if ext.is_empty() || ext.len() > 10 {
        return false;
    }
    if !ext.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return false;
    }
    !IGNORED_EXTENSIONS.contains(&ext)
}

/// Scan standard macOS application directories (`/Applications`, `~/Applications`, `/System/Applications`).
pub fn scan_installed_apps() -> Vec<InstalledAppInfo> {
    let mut roots = vec![
        PathBuf::from("/Applications"),
        PathBuf::from("/System/Applications"),
    ];
    if let Some(home) = real_home_dir() {
        roots.push(home.join("Applications"));
    }

    let mut app_bundles = Vec::new();
    for root in roots {
        collect_app_bundles(&root, 0, 2, &mut app_bundles);
    }

    let mut apps = Vec::new();
    let mut seen_ids = HashSet::new();
    for bundle_path in app_bundles {
        let info_opt = objc2::rc::autoreleasepool(|_| inspect_app_bundle(&bundle_path));
        if let Some(info) = info_opt {
            let key = if info.bundle_id.is_empty() {
                info.app_name.clone()
            } else {
                info.bundle_id.clone()
            };
            if seen_ids.insert(key) {
                apps.push(info);
            }
        }
    }
    apps
}

fn collect_app_bundles(dir: &Path, depth: usize, max_depth: usize, out: &mut Vec<PathBuf>) {
    if depth > max_depth {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let is_app = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("app"));
        if is_app {
            out.push(path);
        } else if depth < max_depth && path.is_dir() {
            collect_app_bundles(&path, depth + 1, max_depth, out);
        }
    }
}

/// Normalize raw macOS `CFBundleName` / executable names into clean human-friendly display names.
pub fn friendly_app_name(raw_name: &str, bundle_id: Option<&str>) -> String {
    let bid = bundle_id.unwrap_or("").to_ascii_lowercase();
    if bid.contains("wpsoffice") || bid.contains("kingsoft") {
        return "WPS Office".to_string();
    }
    if bid == "com.microsoft.vscode" {
        return "Visual Studio Code".to_string();
    }
    if bid == "com.apple.textedit" {
        return "文本编辑".to_string();
    }
    if bid == "com.microsoft.word" {
        return "Microsoft Word".to_string();
    }
    if bid == "com.microsoft.excel" {
        return "Microsoft Excel".to_string();
    }
    if bid == "com.microsoft.powerpoint" {
        return "Microsoft PowerPoint".to_string();
    }
    if bid.contains("apple.iwork.pages") {
        return "Pages 文稿".to_string();
    }
    if bid.contains("apple.iwork.numbers") {
        return "Numbers 表格".to_string();
    }
    if bid.contains("apple.iwork.keynote") {
        return "Keynote 讲演".to_string();
    }

    match raw_name.trim().to_ascii_lowercase().as_str() {
        "wpsoffice" => "WPS Office".to_string(),
        "code" => "Visual Studio Code".to_string(),
        "textedit" => "文本编辑".to_string(),
        "notepadnext" => "NotepadNext".to_string(),
        _ => raw_name.trim().to_string(),
    }
}

fn inspect_app_bundle(bundle_path: &Path) -> Option<InstalledAppInfo> {
    let plist_path = bundle_path.join("Contents/Info.plist");
    if !plist_path.is_file() {
        return None;
    }

    let ns_path = NSString::from_str(&plist_path.to_string_lossy());
    let url = NSURL::fileURLWithPath(&ns_path);
    #[allow(deprecated)]
    let dict = unsafe { NSDictionary::dictionaryWithContentsOfURL(&url) }?;

    let bundle_id = plist_string(&dict, "CFBundleIdentifier").unwrap_or_default();
    if bundle_id == "dev.meno.app" {
        return None;
    }

    let fallback_name = bundle_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Unknown")
        .to_string();
    let raw_name = plist_string(&dict, "CFBundleDisplayName")
        .or_else(|| plist_string(&dict, "CFBundleName"))
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(fallback_name);
    let app_name = friendly_app_name(&raw_name, Some(&bundle_id));

    let mut ext_set: HashSet<String> = HashSet::new();

    for &inferred in inferred_extensions_for_bundle(&bundle_id) {
        ext_set.insert(inferred.to_string());
    }

    let doc_key = NSString::from_str("CFBundleDocumentTypes");
    if let Some(doc_types_obj) = dict.objectForKey(&doc_key)
        && let Ok(doc_types) = doc_types_obj.downcast::<NSArray>()
    {
        for item in doc_types.iter() {
            let Ok(doc_dict) = item.downcast::<NSDictionary>() else {
                continue;
            };
            let role = plist_string(&doc_dict, "CFBundleTypeRole").unwrap_or_default();
            if !role.is_empty()
                && !role.eq_ignore_ascii_case("Editor")
                && !role.eq_ignore_ascii_case("Shell")
            {
                continue;
            }

            for ext in plist_string_array(&doc_dict, "CFBundleTypeExtensions") {
                let norm = normalize_extension(&ext);
                if is_valid_creatable_extension(&norm) {
                    ext_set.insert(norm);
                }
            }

            for uti in plist_string_array(&doc_dict, "LSItemContentTypes") {
                for &mapped in extensions_for_uti(&uti) {
                    if is_valid_creatable_extension(mapped) {
                        ext_set.insert(mapped.to_string());
                    }
                }
            }
        }
    }

    if ext_set.is_empty() {
        return None;
    }

    let mut editable_extensions: Vec<String> = ext_set.into_iter().collect();
    editable_extensions.sort();

    Some(InstalledAppInfo {
        app_name,
        bundle_id,
        editable_extensions,
    })
}

fn plist_string(dict: &NSDictionary, key: &str) -> Option<String> {
    let k = NSString::from_str(key);
    let obj = dict.objectForKey(&k)?;
    obj.downcast::<NSString>().ok().map(|s| s.to_string())
}

fn plist_string_array(dict: &NSDictionary, key: &str) -> Vec<String> {
    let k = NSString::from_str(key);
    let Some(obj) = dict.objectForKey(&k) else {
        return Vec::new();
    };
    let Ok(arr) = obj.downcast::<NSArray>() else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| item.downcast::<NSString>().ok().map(|s| s.to_string()))
        .collect()
}

/// Build the deduplicated, prioritized list of creatable file types from scanned apps.
pub fn build_file_types_from_apps(apps: &[InstalledAppInfo]) -> Vec<FileTypeEntry> {
    // Map extension -> best supporting (score, app_name, bundle_id)
    let mut best_app: HashMap<String, (u32, String, String)> = HashMap::new();
    for app in apps {
        for ext in &app.editable_extensions {
            let norm = normalize_extension(ext);
            if !is_valid_creatable_extension(&norm) {
                continue;
            }
            let score = app_attribution_score(&norm, &app.bundle_id);
            let replace = match best_app.get(&norm) {
                None => true,
                Some((prev_score, _, _)) => score > *prev_score,
            };
            if replace {
                best_app.insert(norm, (score, app.app_name.clone(), app.bundle_id.clone()));
            }
        }
    }

    let mut results: Vec<(u32, FileTypeEntry)> = Vec::new();
    let mut handled_exts: HashSet<String> = HashSet::new();

    for spec in CURATED_SPECS {
        let detected = best_app.get(spec.ext);
        if detected.is_none() && !spec.always_include {
            continue;
        }
        handled_exts.insert(spec.ext.to_string());

        let (app_name, app_bundle_id) = match detected {
            Some((_, name, bid)) => (Some(name.clone()), Some(bid.clone())),
            None => (Some("系统默认".to_string()), None),
        };

        let enabled = if spec.ext == "txt" {
            true
        } else if spec.ext == "md" {
            // Enable Markdown by default if an editor app is detected or as a clean second default
            true
        } else {
            detected.is_some() && spec.enable_by_default_when_detected
        };

        results.push((
            spec.priority,
            FileTypeEntry {
                id: spec.ext.to_string(),
                extension: spec.ext.to_string(),
                display_name: spec.display_name.to_string(),
                windows_stem: spec.windows_stem.to_string(),
                enabled,
                app_name,
                app_bundle_id,
                source: EntrySource::Builtin,
                template_kind: spec.template_kind,
                custom_template_filename: None,
            },
        ));
    }

    // Add curated/clean discovered extensions from installed apps (unchecked by default to keep menu tidy).
    // Cap dynamic extras to concise text/code/document formats to avoid cluttering Settings with 200 obscure IDE extensions.
    let mut extras: Vec<(String, String, String)> = best_app
        .into_iter()
        .filter(|(ext, _)| !handled_exts.contains(ext) && is_friendly_discovered_ext(ext))
        .map(|(ext, (_, app_name, bid))| (ext, app_name, bid))
        .collect();
    extras.sort_by(|a, b| a.0.cmp(&b.0));

    for (idx, (ext, app_name, bid)) in extras.into_iter().enumerate() {
        let upper = ext.to_ascii_uppercase();
        results.push((
            1000 + idx as u32,
            FileTypeEntry {
                id: format!("ext-{ext}"),
                extension: ext.clone(),
                display_name: format!("{upper} 文件"),
                windows_stem: format!("新建 {upper} 文件"),
                enabled: false,
                app_name: Some(app_name),
                app_bundle_id: Some(bid),
                source: EntrySource::Discovered,
                template_kind: TemplateKind::Empty,
                custom_template_filename: None,
            },
        ));
    }

    results.sort_by_key(|(prio, _)| *prio);
    results.into_iter().map(|(_, entry)| entry).collect()
}

/// Allow useful plain-text / developer / markup extensions from dynamic discovery while avoiding
/// obscure vendor-internal suffixes.
fn is_friendly_discovered_ext(ext: &str) -> bool {
    matches!(
        ext,
        "c" | "cc"
            | "cpp"
            | "h"
            | "hpp"
            | "m"
            | "mm"
            | "swift"
            | "go"
            | "java"
            | "kt"
            | "rb"
            | "php"
            | "lua"
            | "r"
            | "vue"
            | "jsx"
            | "tsx"
            | "scss"
            | "less"
            | "ini"
            | "cfg"
            | "conf"
            | "env"
            | "log"
            | "yml"
            | "graphql"
            | "proto"
            | "dockerfile"
            | "makefile"
            | "org"
            | "rst"
            | "adoc"
            | "tsv"
            | "ics"
            | "vcf"
            | "srt"
            | "vtt"
    )
}

/// Merge newly scanned file types into an existing user list, preserving user ordering,
/// enabled flags, and custom entries.
pub fn merge_scanned_types(
    existing: &[FileTypeEntry],
    scanned: Vec<FileTypeEntry>,
) -> Vec<FileTypeEntry> {
    if existing.is_empty() {
        return scanned;
    }

    let mut scanned_by_ext: HashMap<String, FileTypeEntry> = scanned
        .into_iter()
        .map(|e| (e.extension.clone(), e))
        .collect();

    let mut merged = Vec::with_capacity(existing.len() + scanned_by_ext.len());
    let mut seen_exts = HashSet::new();

    for entry in existing {
        seen_exts.insert(entry.extension.clone());
        if entry.source == EntrySource::Custom {
            merged.push(entry.clone());
            continue;
        }
        let mut updated = entry.clone();
        if let Some(fresh) = scanned_by_ext.remove(&entry.extension) {
            updated.app_name = fresh.app_name;
            updated.app_bundle_id = fresh.app_bundle_id;
            if updated.template_kind == TemplateKind::Empty
                && fresh.template_kind != TemplateKind::Empty
            {
                updated.template_kind = fresh.template_kind;
            }
        }
        merged.push(updated);
    }

    // Append genuinely new discovered types (unchecked so existing menu layout isn't disrupted)
    let mut new_items: Vec<FileTypeEntry> = scanned_by_ext
        .into_values()
        .filter(|e| !seen_exts.contains(&e.extension))
        .map(|mut e| {
            e.enabled = false;
            e
        })
        .collect();
    new_items.sort_by(|a, b| a.extension.cmp(&b.extension));
    merged.extend(new_items);

    merged
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enables_office_types_when_wps_installed_and_keeps_clean_defaults() {
        let apps = vec![
            InstalledAppInfo {
                app_name: "WPS Office".to_string(),
                bundle_id: "com.kingsoft.wpsoffice.mac".to_string(),
                editable_extensions: vec![
                    "docx".into(),
                    "xlsx".into(),
                    "pptx".into(),
                    "csv".into(),
                    "pdf".into(),
                ],
            },
            InstalledAppInfo {
                app_name: "Visual Studio Code".to_string(),
                bundle_id: "com.microsoft.VSCode".to_string(),
                editable_extensions: vec!["md".into(), "json".into(), "py".into(), "go".into()],
            },
        ];

        let types = build_file_types_from_apps(&apps);
        let enabled_exts: Vec<&str> = types
            .iter()
            .filter(|t| t.enabled)
            .map(|t| t.extension.as_str())
            .collect();

        assert_eq!(enabled_exts, vec!["txt", "md", "docx", "xlsx", "pptx"]);
        // Ignored binary extension `.pdf` is excluded
        assert!(!types.iter().any(|t| t.extension == "pdf"));
        // Discovered `.go` is included but unchecked by default
        let go_entry = types.iter().find(|t| t.extension == "go").unwrap();
        assert!(!go_entry.enabled);
        assert_eq!(go_entry.source, EntrySource::Discovered);
    }

    #[test]
    fn merges_without_overwriting_user_toggles_or_custom_types() {
        let existing = vec![
            FileTypeEntry {
                id: "txt".into(),
                extension: "txt".into(),
                display_name: "纯文本文档".into(),
                windows_stem: "新建文本文档".into(),
                enabled: false, // user explicitly turned off txt
                app_name: Some("文本编辑".into()),
                app_bundle_id: None,
                source: EntrySource::Builtin,
                template_kind: TemplateKind::Empty,
                custom_template_filename: None,
            },
            FileTypeEntry {
                id: "custom-note".into(),
                extension: "note".into(),
                display_name: "自定义笔记".into(),
                windows_stem: "新建自定义笔记".into(),
                enabled: true,
                app_name: None,
                app_bundle_id: None,
                source: EntrySource::Custom,
                template_kind: TemplateKind::Empty,
                custom_template_filename: None,
            },
        ];

        let scanned = vec![
            FileTypeEntry {
                id: "txt".into(),
                extension: "txt".into(),
                display_name: "纯文本文档".into(),
                windows_stem: "新建文本文档".into(),
                enabled: true,
                app_name: Some("TextEdit".into()),
                app_bundle_id: Some("com.apple.TextEdit".into()),
                source: EntrySource::Builtin,
                template_kind: TemplateKind::Empty,
                custom_template_filename: None,
            },
            FileTypeEntry {
                id: "docx".into(),
                extension: "docx".into(),
                display_name: "Word 文档".into(),
                windows_stem: "新建 Word 文档".into(),
                enabled: true,
                app_name: Some("WPS Office".into()),
                app_bundle_id: None,
                source: EntrySource::Builtin,
                template_kind: TemplateKind::Docx,
                custom_template_filename: None,
            },
        ];

        let merged = merge_scanned_types(&existing, scanned);
        assert_eq!(merged.len(), 3);
        assert!(!merged[0].enabled); // preserved user toggle
        assert_eq!(merged[0].app_name.as_deref(), Some("TextEdit")); // refreshed app attribution
        assert_eq!(merged[1].id, "custom-note"); // preserved custom type
        assert_eq!(merged[2].extension, "docx");
        assert!(!merged[2].enabled); // newly appended stays unchecked
    }
}
