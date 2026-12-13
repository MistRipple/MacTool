use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
    NSApplication, NSView,
};
use objc2_foundation::{NSString, NSUserDefaults};

use crate::core::i18n::{Lang, LangPref, set_current_lang};
use crate::core::prefs::ThemeMode;

const PREF_OPEN_IN_NEW_WINDOW: &str = "openInNewWindow";
const PREF_AUTO_CHECK_UPDATES: &str = "autoCheckUpdates";
const PREF_LAST_UPDATE_CHECK_TS: &str = "lastUpdateCheckTimestamp";
const PREF_LANGUAGE: &str = "veloLanguage";
const PREF_THEME_MODE: &str = "veloThemeMode";

pub fn detect_system_lang() -> Lang {
    let defaults = NSUserDefaults::standardUserDefaults();
    let key = NSString::from_str("AppleLanguages");
    if let Some(langs) = defaults.stringArrayForKey(&key)
        && let Some(first) = langs.firstObject()
    {
        return Lang::from_locale_tag(&first.to_string());
    }
    Lang::Zh
}

pub fn load_lang_pref() -> LangPref {
    let defaults = NSUserDefaults::standardUserDefaults();
    let key = NSString::from_str(PREF_LANGUAGE);
    if let Some(val) = defaults.stringForKey(&key) {
        return LangPref::from_code(&val.to_string());
    }
    LangPref::System
}

pub fn save_lang_pref(pref: LangPref) -> Lang {
    let defaults = NSUserDefaults::standardUserDefaults();
    let key = NSString::from_str(PREF_LANGUAGE);
    let val = NSString::from_str(pref.as_code());
    unsafe {
        defaults.setObject_forKey(Some(&val), &key);
    }
    let resolved = pref.resolve(detect_system_lang());
    set_current_lang(resolved);
    resolved
}

pub fn init_language_from_defaults() -> (LangPref, Lang) {
    let pref = load_lang_pref();
    let resolved = pref.resolve(detect_system_lang());
    set_current_lang(resolved);
    (pref, resolved)
}

pub fn load_theme_mode() -> ThemeMode {
    let defaults = NSUserDefaults::standardUserDefaults();
    let key = NSString::from_str(PREF_THEME_MODE);
    if let Some(val) = defaults.stringForKey(&key) {
        return ThemeMode::from_code(&val.to_string());
    }
    ThemeMode::Auto
}

pub fn save_theme_mode(mode: ThemeMode) {
    let defaults = NSUserDefaults::standardUserDefaults();
    let key = NSString::from_str(PREF_THEME_MODE);
    let val = NSString::from_str(mode.as_code());
    unsafe {
        defaults.setObject_forKey(Some(&val), &key);
    }
}

/// Applies `ThemeMode` process-wide via `NSApplication::setAppearance`.
/// Passing `None` for `ThemeMode::Auto` lets macOS natively drive Light/Dark mode
/// and automatically fire `viewDidChangeEffectiveAppearance` on every open window.
pub fn apply_app_appearance(mode: ThemeMode, mtm: MainThreadMarker) {
    let app = NSApplication::sharedApplication(mtm);
    let appearance = match mode {
        ThemeMode::Auto => None,
        ThemeMode::Light => unsafe { NSAppearance::appearanceNamed(NSAppearanceNameAqua) },
        ThemeMode::Dark => unsafe { NSAppearance::appearanceNamed(NSAppearanceNameDarkAqua) },
    };
    app.setAppearance(appearance.as_deref());
}

/// Detects whether a view is currently rendering in macOS Dark Mode (identical to MistHub's helper).
pub fn is_dark_appearance(view: &NSView) -> bool {
    let appearance: Retained<NSAppearance> = view.effectiveAppearance();
    let name = appearance.name();
    let is_dark_aqua = unsafe { name.isEqualToString(NSAppearanceNameDarkAqua) };
    is_dark_aqua || name.to_string().to_ascii_lowercase().contains("dark")
}

pub fn load_open_in_new_window_pref() -> bool {
    let defaults = NSUserDefaults::standardUserDefaults();
    let key = NSString::from_str(PREF_OPEN_IN_NEW_WINDOW);
    if defaults.objectForKey(&key).is_none() {
        return true;
    }
    defaults.boolForKey(&key)
}

pub fn save_open_in_new_window_pref(enabled: bool) {
    let defaults = NSUserDefaults::standardUserDefaults();
    let key = NSString::from_str(PREF_OPEN_IN_NEW_WINDOW);
    defaults.setBool_forKey(enabled, &key);
}

pub fn load_auto_check_pref() -> bool {
    let defaults = NSUserDefaults::standardUserDefaults();
    let key = NSString::from_str(PREF_AUTO_CHECK_UPDATES);
    if defaults.objectForKey(&key).is_none() {
        return false;
    }
    defaults.boolForKey(&key)
}

pub fn save_auto_check_pref(enabled: bool) {
    let defaults = NSUserDefaults::standardUserDefaults();
    let key = NSString::from_str(PREF_AUTO_CHECK_UPDATES);
    defaults.setBool_forKey(enabled, &key);
}

pub fn load_last_update_check_ts() -> f64 {
    let defaults = NSUserDefaults::standardUserDefaults();
    let key = NSString::from_str(PREF_LAST_UPDATE_CHECK_TS);
    defaults.doubleForKey(&key)
}

pub fn save_last_update_check_ts(ts: f64) {
    let defaults = NSUserDefaults::standardUserDefaults();
    let key = NSString::from_str(PREF_LAST_UPDATE_CHECK_TS);
    defaults.setDouble_forKey(ts, &key);
}
