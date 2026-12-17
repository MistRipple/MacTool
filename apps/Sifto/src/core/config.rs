//! Application preferences stored in `NSUserDefaults` (`dev.sifto.app`) and local snapshot paths.

use std::path::PathBuf;

use crate::core::i18n::{LanguagePref, ThemePref};
use crate::core::model::HotKeySpec;

const KEY_LANG: &str = "siftoLanguage";
const KEY_THEME: &str = "siftoTheme";
const KEY_SHOW_HIDDEN: &str = "siftoShowHidden";
const KEY_INSPECTOR_OPEN: &str = "siftoInspectorOpen";
const KEY_PINYIN: &str = "siftoPinyinEnabled";
const KEY_OFFLINE: &str = "siftoSearchOffline";
const KEY_REMOVABLE: &str = "siftoIndexRemovable";
const KEY_HOTKEY_CODE: &str = "siftoHotkeyCode";
const KEY_HOTKEY_MODS: &str = "siftoHotkeyMods";
const KEY_EXCLUDED: &str = "siftoExcludedPaths";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppConfig {
    pub language: LanguagePref,
    pub theme: ThemePref,
    pub show_hidden: bool,
    pub inspector_open: bool,
    pub pinyin_enabled: bool,
    pub index_removable: bool,
    pub search_offline: bool,
    pub hotkey: HotKeySpec,
    pub excluded_paths: Vec<PathBuf>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            language: LanguagePref::Auto,
            theme: ThemePref::Auto,
            show_hidden: false,
            inspector_open: false,
            pinyin_enabled: true,
            index_removable: true,
            search_offline: true,
            hotkey: HotKeySpec::DEFAULT_SUMMON,
            excluded_paths: Vec::new(),
        }
    }
}

// The eight most active exclusions also fit in a macOS stream's filter.
// Keep a single policy for initial scans, replay and ongoing changes.
pub(crate) fn frequent_exclusions() -> Vec<PathBuf> {
    let mut paths = vec![
        PathBuf::from("/private/var/folders"),
        PathBuf::from("/private/var/log"),
        PathBuf::from("/private/var/db"),
        PathBuf::from("/private/tmp"),
    ];
    if let Some(home) = home_dir() {
        paths.push(home.join("Library/Caches"));
        paths.push(home.join("Library/Logs"));
        paths.push(home.join("Library/HTTPStorages"));
        paths.push(home.join("Library/Application Support/Sifto"));
    }
    paths
}

pub fn default_excluded_paths() -> Vec<PathBuf> {
    let mut out = vec![
        PathBuf::from("/dev"),
        PathBuf::from("/private/var/vm"),
        PathBuf::from("/private/var/run"),
        // Sealed Apple internal OS subtrees (~600k internal framework/lproj files).
        // `/System/Applications` is intentionally kept so built-in apps remain searchable.
        PathBuf::from("/System/Library"),
        PathBuf::from("/System/Cryptexes"),
        PathBuf::from("/System/DriverKit"),
        PathBuf::from("/System/iOSSupport"),
        PathBuf::from("/System/Developer"),
        PathBuf::from("/System/Volumes/VM"),
        PathBuf::from("/System/Volumes/Preboot"),
        PathBuf::from("/System/Volumes/Update"),
        PathBuf::from("/System/Volumes/xarts"),
        PathBuf::from("/System/Volumes/iSCPreboot"),
        PathBuf::from("/System/Volumes/Hardware"),
        PathBuf::from("/Library/Caches"),
        PathBuf::from("/Library/Logs"),
        PathBuf::from("/.Spotlight-V100"),
        PathBuf::from("/.fseventsd"),
        PathBuf::from("/.Trashes"),
        PathBuf::from("/.DocumentRevisions-V100"),
        PathBuf::from("/.MobileBackups"),
    ];
    out.extend(frequent_exclusions());
    if let Some(home) = home_dir() {
        out.push(home.join("Library/Saved Application State"));
        out.push(home.join("Library/WebKit"));
        out.push(home.join("Library/Biome"));
        out.push(home.join("Library/Metadata"));
        out.push(home.join("Library/Trial"));
        out.push(home.join("Library/Suggestions"));
        out.push(home.join("Library/Daemon Containers"));
        out.push(home.join("Library/Containers/com.apple.Safari/Data/Library/Caches"));
    }
    out
}

/// High-noise directory basenames skipped by default in live `FSEvents` storms and scans.
pub const DEFAULT_NOISY_DIR_NAMES: &[&str] =
    &[".git", ".hg", ".svn", ".Spotlight-V100", ".fseventsd"];

pub fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

pub fn support_dir() -> PathBuf {
    home_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("Library/Application Support/Sifto")
}

pub fn volumes_dir() -> PathBuf {
    support_dir().join("volumes")
}

impl AppConfig {
    pub fn effective_exclusions(&self) -> Vec<PathBuf> {
        let mut paths = default_excluded_paths();
        paths.extend_from_slice(&self.excluded_paths);
        paths.sort();
        paths.dedup();
        paths
    }
    pub fn load() -> Self {
        #[cfg(target_os = "macos")]
        {
            use objc2_foundation::{NSString, NSUserDefaults};

            let d = NSUserDefaults::standardUserDefaults();
            let ns = |s: &str| NSString::from_str(s);
            let mut cfg = Self {
                language: LanguagePref::from_int(d.integerForKey(&ns(KEY_LANG))),
                theme: ThemePref::from_int(d.integerForKey(&ns(KEY_THEME))),
                ..Self::default()
            };
            if d.objectForKey(&ns(KEY_SHOW_HIDDEN)).is_some() {
                cfg.show_hidden = d.boolForKey(&ns(KEY_SHOW_HIDDEN));
            }
            if d.objectForKey(&ns(KEY_INSPECTOR_OPEN)).is_some() {
                cfg.inspector_open = d.boolForKey(&ns(KEY_INSPECTOR_OPEN));
            }
            if d.objectForKey(&ns(KEY_PINYIN)).is_some() {
                cfg.pinyin_enabled = d.boolForKey(&ns(KEY_PINYIN));
            }
            if d.objectForKey(&ns(KEY_OFFLINE)).is_some() {
                cfg.search_offline = d.boolForKey(&ns(KEY_OFFLINE));
            }
            if d.objectForKey(&ns(KEY_REMOVABLE)).is_some() {
                cfg.index_removable = d.boolForKey(&ns(KEY_REMOVABLE));
            }
            if d.objectForKey(&ns(KEY_HOTKEY_CODE)).is_some()
                && d.objectForKey(&ns(KEY_HOTKEY_MODS)).is_some()
            {
                let code = d.integerForKey(&ns(KEY_HOTKEY_CODE));
                let mods = d.integerForKey(&ns(KEY_HOTKEY_MODS));
                if code >= 0 && mods > 0 {
                    cfg.hotkey = HotKeySpec {
                        key_code: code as u32,
                        modifiers: mods as u32,
                    };
                }
            }
            if let Some(raw) = d.stringForKey(&ns(KEY_EXCLUDED))
                && let Ok(parsed) = serde_json::from_str::<Vec<String>>(&raw.to_string())
            {
                let builtins = default_excluded_paths();
                cfg.excluded_paths = parsed
                    .into_iter()
                    .map(PathBuf::from)
                    .filter(|p| p.is_absolute() && !builtins.contains(p))
                    .collect();
            }
            cfg
        }
        #[cfg(not(target_os = "macos"))]
        {
            Self::default()
        }
    }

    pub fn save(&self) {
        #[cfg(target_os = "macos")]
        {
            use objc2_foundation::{NSString, NSUserDefaults};

            let d = NSUserDefaults::standardUserDefaults();
            let ns = |s: &str| NSString::from_str(s);
            d.setInteger_forKey(self.language.to_int(), &ns(KEY_LANG));
            d.setInteger_forKey(self.theme.to_int(), &ns(KEY_THEME));
            d.setBool_forKey(self.show_hidden, &ns(KEY_SHOW_HIDDEN));
            d.setBool_forKey(self.inspector_open, &ns(KEY_INSPECTOR_OPEN));
            d.setBool_forKey(self.pinyin_enabled, &ns(KEY_PINYIN));
            d.setBool_forKey(self.search_offline, &ns(KEY_OFFLINE));
            d.setBool_forKey(self.index_removable, &ns(KEY_REMOVABLE));
            d.setInteger_forKey(self.hotkey.key_code as isize, &ns(KEY_HOTKEY_CODE));
            d.setInteger_forKey(self.hotkey.modifiers as isize, &ns(KEY_HOTKEY_MODS));
            let strings: Vec<String> = self
                .excluded_paths
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect();
            if let Ok(json) = serde_json::to_string(&strings) {
                unsafe {
                    d.setObject_forKey(Some(&ns(&json)), &ns(KEY_EXCLUDED));
                }
            }
        }
    }
}
