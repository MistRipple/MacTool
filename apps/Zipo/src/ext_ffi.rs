use std::ffi::{CStr, CString, c_char};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::core::config::{ZipoConfig, load_config};
use crate::core::formats::ArchiveFormat;
use crate::core::handoff::{HandoffActionKind, write_pending_action};
use crate::core::i18n::detect_system_lang;

fn load_effective_config() -> ZipoConfig {
    load_config().ok().flatten().unwrap_or_default()
}

fn to_c_string(s: &str) -> *mut c_char {
    let sanitized = s.replace('\0', "");
    CString::new(sanitized)
        .expect("sanitized string has no interior NUL")
        .into_raw()
}

/// Returns a heap-allocated JSON string describing Zipo's Finder menu layout, localized labels,
/// and watched directories for `ZipoFinderSync.appex`. Caller frees with `zipo_ext_free_string`.
#[unsafe(no_mangle)]
pub extern "C" fn zipo_ext_menu_config_json() -> *mut c_char {
    let cfg = load_effective_config();
    let lang = cfg.language.resolve(detect_system_lang());
    let payload = json!({
        "menu_layout": cfg.finder_menu_layout.as_str(),
        "watched_paths": cfg.effective_watched_paths(),
        "submenu_title": "Zipo",
        "toolbar_title": "Zipo",
        "toolbar_tooltip": lang.pick("使用 Zipo 压缩或解压所选项目", "Compress or extract with Zipo"),
        "label_preview": lang.pick("在 Zipo 中预览", "Preview in Zipo"),
        "label_smart_extract": lang.pick("智能解压到当前目录", "Smart Extract Here"),
        "label_extract_here": lang.pick("直接解压到当前目录", "Extract Here"),
        "label_extract_to": lang.pick("解压到指定文件夹…", "Extract to Folder…"),
        "label_quick_zip": lang.pick("快速压缩为 ZIP", "Quick Compress to ZIP"),
        "label_compress_options": lang.pick("加密压缩 / 更多选项…", "Compress with Password / Options…"),
        "readonly_msg": lang.pick("当前目录为只读", "This folder is read-only"),
    });
    let serialized = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_string());
    to_c_string(&serialized)
}

/// Returns `1` if `path_utf8` has a supported archive extension, otherwise `0`.
///
/// # Safety
/// `path_utf8` must be NULL or a valid NUL-terminated UTF-8 C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zipo_ext_is_archive_path(path_utf8: *const c_char) -> i32 {
    if path_utf8.is_null() {
        return 0;
    }
    let Ok(s) = unsafe { CStr::from_ptr(path_utf8) }.to_str() else {
        return 0;
    };
    if ArchiveFormat::is_supported_archive(Path::new(s)) {
        1
    } else {
        0
    }
}

/// Writes a pending handoff action JSON for `Zipo.app` and returns the generated `zipo://run?id=...`
/// URL as a heap-allocated C string (caller frees via `zipo_ext_free_string`), or NULL on error.
///
/// # Safety
/// All non-null pointers must be valid NUL-terminated UTF-8 C strings (`paths_json_utf8` is a JSON array of path strings).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zipo_ext_enqueue_action(
    action_utf8: *const c_char,
    paths_json_utf8: *const c_char,
    target_dir_utf8: *const c_char,
    out_err_utf8: *mut *mut c_char,
) -> *mut c_char {
    if !out_err_utf8.is_null() {
        unsafe { *out_err_utf8 = std::ptr::null_mut() };
    }
    if action_utf8.is_null() || paths_json_utf8.is_null() {
        if !out_err_utf8.is_null() {
            unsafe { *out_err_utf8 = to_c_string("参数为空") };
        }
        return std::ptr::null_mut();
    }

    let Ok(action_str) = unsafe { CStr::from_ptr(action_utf8) }.to_str() else {
        if !out_err_utf8.is_null() {
            unsafe { *out_err_utf8 = to_c_string("无效的任务名称") };
        }
        return std::ptr::null_mut();
    };
    let Some(kind) = HandoffActionKind::from_str_lossy(action_str) else {
        if !out_err_utf8.is_null() {
            unsafe { *out_err_utf8 = to_c_string(&format!("未知的任务类型: {action_str}")) };
        }
        return std::ptr::null_mut();
    };

    let Ok(paths_raw) = unsafe { CStr::from_ptr(paths_json_utf8) }.to_str() else {
        if !out_err_utf8.is_null() {
            unsafe { *out_err_utf8 = to_c_string("无效的路径 JSON") };
        }
        return std::ptr::null_mut();
    };
    let parsed: Value = match serde_json::from_str(paths_raw) {
        Ok(v) => v,
        Err(e) => {
            if !out_err_utf8.is_null() {
                unsafe { *out_err_utf8 = to_c_string(&format!("解析路径 JSON 失败: {e}")) };
            }
            return std::ptr::null_mut();
        }
    };
    let paths: Vec<PathBuf> = parsed
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .collect()
        })
        .unwrap_or_default();

    let target_dir = if target_dir_utf8.is_null() {
        None
    } else {
        unsafe { CStr::from_ptr(target_dir_utf8) }
            .to_str()
            .ok()
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
    };

    match write_pending_action(kind, &paths, target_dir.as_deref()) {
        Ok(id) => to_c_string(&format!("zipo://run?id={id}")),
        Err(err) => {
            if !out_err_utf8.is_null() {
                unsafe { *out_err_utf8 = to_c_string(&err) };
            }
            std::ptr::null_mut()
        }
    }
}

/// Frees a UTF-8 C string returned by `zipo_ext_*`.
///
/// # Safety
/// `ptr` must be NULL or a pointer previously returned by `zipo_ext_*` and not yet freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zipo_ext_free_string(ptr: *mut c_char) {
    if !ptr.is_null() {
        let _ = unsafe { CString::from_raw(ptr) };
    }
}
