use std::sync::atomic::{AtomicU8, Ordering};

use objc2_foundation::{NSString, NSUserDefaults};

/// Concrete resolved macOS System Appearance (`1 byte`, `Copy`, zero heap allocation),
/// used by floating native panels (`SettingsPanelWindow`, `ProgressHudWindow`) and Sheets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedTheme {
    Light,
    Dark,
}

impl ResolvedTheme {
    #[inline]
    pub const fn is_dark(self) -> bool {
        matches!(self, ResolvedTheme::Dark)
    }

    #[inline]
    pub const fn palette(self) -> &'static ChromePalette {
        match self {
            ResolvedTheme::Dark => &DARK_CHROME,
            ResolvedTheme::Light => &LIGHT_CHROME,
        }
    }
}

/// Adaptive chrome tokens for Pano's native macOS floating cards (Settings & Update HUD)
/// that automatically follow macOS Light / Dark / Auto appearance.
#[derive(Debug, Clone, Copy)]
pub struct ChromePalette {
    /// Outer frosted-glass card hairline border RGBA.
    pub card_border: (f64, f64, f64, f64),
    /// Inner horizontal section divider RGBA.
    pub card_divider: (f64, f64, f64, f64),
}

pub const DARK_CHROME: ChromePalette = ChromePalette {
    card_border: (1.0, 1.0, 1.0, 0.22),
    card_divider: (1.0, 1.0, 1.0, 0.14),
};

pub const LIGHT_CHROME: ChromePalette = ChromePalette {
    card_border: (0.0, 0.0, 0.0, 0.12),
    card_divider: (0.0, 0.0, 0.0, 0.09),
};

pub const LIVE_SCRIM_RGBA: (f64, f64, f64, f64) = (0.12, 0.12, 0.14, 0.10);
pub const IMAGE_SCRIM_RGBA: (f64, f64, f64, f64) = (0.04, 0.05, 0.09, 0.20);
pub const PANEL_DIM_RGBA: (f64, f64, f64, f64) = (0.0, 0.0, 0.0, 0.34);

const THEME_UNSET: u8 = 0;
const THEME_LIGHT: u8 = 1;
const THEME_DARK: u8 = 2;

static ACTIVE_RESOLVED_THEME: AtomicU8 = AtomicU8::new(THEME_UNSET);

/// Reads macOS global `AppleInterfaceStyle` from `NSUserDefaults` (`"Dark"` => `Dark`, absent => `Light`).
pub fn detect_system_theme() -> ResolvedTheme {
    let defaults = NSUserDefaults::standardUserDefaults();
    let key = NSString::from_str("AppleInterfaceStyle");
    if let Some(val) = defaults.stringForKey(&key)
        && val.to_string().eq_ignore_ascii_case("dark")
    {
        return ResolvedTheme::Dark;
    }
    ResolvedTheme::Light
}

/// Refreshes the process-wide resolved system theme (lock-free 1-instruction write).
pub fn refresh_system_theme() -> ResolvedTheme {
    let resolved = detect_system_theme();
    set_resolved_theme(resolved);
    resolved
}

/// Explicitly sets the active resolved theme (used internally & in tests).
pub fn set_resolved_theme(resolved: ResolvedTheme) {
    let encoded = match resolved {
        ResolvedTheme::Light => THEME_LIGHT,
        ResolvedTheme::Dark => THEME_DARK,
    };
    ACTIVE_RESOLVED_THEME.store(encoded, Ordering::Relaxed);
}

/// Returns the active resolved system theme (lock-free 1-instruction read).
#[inline]
pub fn active_theme() -> ResolvedTheme {
    match ACTIVE_RESOLVED_THEME.load(Ordering::Relaxed) {
        THEME_LIGHT => ResolvedTheme::Light,
        THEME_DARK => ResolvedTheme::Dark,
        _ => refresh_system_theme(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolved_theme_palettes_are_sane() {
        assert!(!ResolvedTheme::Light.is_dark());
        assert!(ResolvedTheme::Dark.is_dark());
        assert!(DARK_CHROME.card_border.0 > 0.9);
        assert!(LIGHT_CHROME.card_border.0 < 0.1);
    }
}
