use std::ffi::{CStr, CString, c_char};
use std::path::Path;

use serde_json::json;

use crate::core::config::{
    EntrySource, FileTypeEntry, MenoConfig, TemplateKind, custom_templates_dir, load_config,
};
use crate::core::i18n::{detect_system_lang, localized_submenu_title, localized_type_name};
use crate::core::templates::create_file_in_dir_with_lang;

fn fallback_default_config() -> MenoConfig {
    MenoConfig {
        file_types: vec![
            FileTypeEntry {
                id: "txt".to_string(),
                extension: "txt".to_string(),
                display_name: "纯文本文档".to_string(),
                windows_stem: "新建文本文档".to_string(),
                enabled: true,
                app_name: Some("文本编辑".to_string()),
                app_bundle_id: Some("com.apple.TextEdit".to_string()),
                source: EntrySource::Builtin,
                template_kind: TemplateKind::Empty,
                custom_template_filename: None,
            },
            FileTypeEntry {
                id: "md".to_string(),
                extension: "md".to_string(),
                display_name: "Markdown 文档".to_string(),
                windows_stem: "新建 Markdown 文档".to_string(),
                enabled: true,
                app_name: Some("系统默认".to_string()),
                app_bundle_id: None,
                source: EntrySource::Builtin,
                template_kind: TemplateKind::Empty,
                custom_template_filename: None,
            },
        ],
        ..Default::default()
    }
}

fn load_effective_config() -> MenoConfig {
    load_config()
        .ok()
        .flatten()
        .unwrap_or_else(fallback_default_config)
}

fn to_c_string(s: &str) -> *mut c_char {
    let sanitized = s.replace('\0', "");
    CString::new(sanitized)
        .expect("sanitized string has no interior NUL")
        .into_raw()
}

/// Returns a heap-allocated JSON string describing the active menu layout, watched directories,
/// and enabled file types for `MenoFinderSync.appex`. Caller must free with `meno_ext_free_string`.
#[unsafe(no_mangle)]
pub extern "C" fn meno_ext_menu_config_json() -> *mut c_char {
    let cfg = load_effective_config();
    let lang = cfg.language.resolve(detect_system_lang());
    let items: Vec<_> = cfg
        .enabled_file_types()
        .into_iter()
        .map(|entry| {
            json!({
                "id": entry.id,
                "extension": entry.extension,
                "display_name": localized_type_name(entry, lang),
            })
        })
        .collect();

    let payload = json!({
        "menu_layout": cfg.menu_layout.as_str(),
        "submenu_title": localized_submenu_title(&cfg.submenu_title, lang),
        "flat_prefix": lang.pick("新建 ", "New "),
        "toolbar_title": lang.pick("新建文件", "New File"),
        "toolbar_tooltip": lang.pick("在当前目录快速新建文件", "Quickly create a new file here"),
        "readonly_msg": lang.pick("当前目录为只读，无法新建文件", "This folder is read-only"),
        "no_dir_msg": lang.pick("当前视图没有可新建文件的目录", "No writable folder in this view"),
        "watched_paths": cfg.effective_watched_paths(),
        "items": items,
    });

    let serialized = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_string());
    to_c_string(&serialized)
}

/// Creates a new file of type `type_id_utf8` inside `dir_utf8` using the current Meno config.
/// Returns the created file path as a heap-allocated UTF-8 C string on success, or NULL on error
/// (writing a diagnostic message to `*out_err_utf8` if non-null).
///
/// # Safety
/// `dir_utf8` and `type_id_utf8` must be valid NUL-terminated UTF-8 C strings.
/// `out_err_utf8`, if non-null, must point to writable memory.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn meno_ext_create_file(
    dir_utf8: *const c_char,
    type_id_utf8: *const c_char,
    out_err_utf8: *mut *mut c_char,
) -> *mut c_char {
    if !out_err_utf8.is_null() {
        unsafe { *out_err_utf8 = std::ptr::null_mut() };
    }

    if dir_utf8.is_null() || type_id_utf8.is_null() {
        if !out_err_utf8.is_null() {
            unsafe { *out_err_utf8 = to_c_string("参数为空") };
        }
        return std::ptr::null_mut();
    }

    let dir_str = match unsafe { CStr::from_ptr(dir_utf8) }.to_str() {
        Ok(s) => s,
        Err(_) => {
            if !out_err_utf8.is_null() {
                unsafe { *out_err_utf8 = to_c_string("目标目录路径不是有效 UTF-8") };
            }
            return std::ptr::null_mut();
        }
    };

    let type_id = match unsafe { CStr::from_ptr(type_id_utf8) }.to_str() {
        Ok(s) => s,
        Err(_) => {
            if !out_err_utf8.is_null() {
                unsafe { *out_err_utf8 = to_c_string("文件类型标识不是有效 UTF-8") };
            }
            return std::ptr::null_mut();
        }
    };

    let cfg = load_effective_config();
    let Some(entry) = cfg.file_types.iter().find(|e| e.id == type_id) else {
        if !out_err_utf8.is_null() {
            unsafe {
                *out_err_utf8 = to_c_string(&format!("未找到对应的文件类型: {type_id}"))
            };
        }
        return std::ptr::null_mut();
    };

    let lang = cfg.language.resolve(detect_system_lang());
    match create_file_in_dir_with_lang(
        Path::new(dir_str),
        entry,
        cfg.naming_style,
        lang,
        &custom_templates_dir(),
    ) {
        Ok(created_path) => to_c_string(&created_path.to_string_lossy()),
        Err(err) => {
            if !out_err_utf8.is_null() {
                unsafe { *out_err_utf8 = to_c_string(&err) };
            }
            std::ptr::null_mut()
        }
    }
}

/// Frees a UTF-8 string previously returned by `meno_ext_*` FFI functions.
///
/// # Safety
/// `ptr` must either be NULL or a pointer previously returned by `meno_ext_*` and not yet freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn meno_ext_free_string(ptr: *mut c_char) {
    if !ptr.is_null() {
        let _ = unsafe { CString::from_raw(ptr) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_config_ffi_returns_valid_json() {
        let ptr = meno_ext_menu_config_json();
        assert!(!ptr.is_null());
        let raw = unsafe { CStr::from_ptr(ptr) }.to_str().unwrap().to_string();
        unsafe { meno_ext_free_string(ptr) };

        let parsed: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert!(parsed.get("menu_layout").is_some());
        assert!(parsed.get("items").and_then(|v| v.as_array()).is_some());
        assert!(
            parsed
                .get("watched_paths")
                .and_then(|v| v.as_array())
                .is_some()
        );
    }

    #[test]
    fn create_file_ffi_handles_null_and_missing_type_gracefully() {
        let mut err_ptr: *mut c_char = std::ptr::null_mut();
        let res =
            unsafe { meno_ext_create_file(std::ptr::null(), std::ptr::null(), &raw mut err_ptr) };
        assert!(res.is_null());
        assert!(!err_ptr.is_null());
        unsafe { meno_ext_free_string(err_ptr) };

        let dir = CString::new("/tmp").unwrap();
        let bad_id = CString::new("__nonexistent_type_id__").unwrap();
        let mut err2: *mut c_char = std::ptr::null_mut();
        let res2 = unsafe { meno_ext_create_file(dir.as_ptr(), bad_id.as_ptr(), &raw mut err2) };
        assert!(res2.is_null());
        assert!(!err2.is_null());
        unsafe { meno_ext_free_string(err2) };
    }
}
