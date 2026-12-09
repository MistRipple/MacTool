use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
    NSApplication, NSColor, NSWindow,
};

use crate::core::model::ThemeMode;

/// Semantic color palette resolved for either macOS Dark or Light appearance.
#[derive(Debug, Clone, Copy)]
pub struct ThemePalette {
    pub is_dark: bool,
    pub text_primary: (f64, f64, f64, f64),
    pub text_secondary: (f64, f64, f64, f64),
    pub text_tertiary: (f64, f64, f64, f64),
    pub window_border: (f64, f64, f64, f64),
    pub hairline: (f64, f64, f64, f64),
    pub surface_card: (f64, f64, f64, f64),
    pub surface_card_border: (f64, f64, f64, f64),
    pub surface_hover: (f64, f64, f64, f64),
    pub surface_selected: (f64, f64, f64, f64),
    pub surface_selected_border: (f64, f64, f64, f64),
    pub surface_subtle: (f64, f64, f64, f64),
    pub surface_pill: (f64, f64, f64, f64),
    pub surface_input: (f64, f64, f64, f64),
    pub surface_sidebar: (f64, f64, f64, f64),
    pub accent_bg: (f64, f64, f64, f64),
    pub accent_soft_bg: (f64, f64, f64, f64),
    pub accent_text: (f64, f64, f64, f64),
    pub green_bg: (f64, f64, f64, f64),
    pub green_text: (f64, f64, f64, f64),
    pub amber_bg: (f64, f64, f64, f64),
    pub amber_border: (f64, f64, f64, f64),
    pub amber_text: (f64, f64, f64, f64),
    pub danger_bg: (f64, f64, f64, f64),
    pub danger_text: (f64, f64, f64, f64),
}

impl ThemePalette {
    pub fn resolve(mode: ThemeMode, mtm: MainThreadMarker) -> Self {
        let is_dark = is_effective_dark(mode, mtm);
        if is_dark {
            Self::dark()
        } else {
            Self::light()
        }
    }

    pub const fn dark() -> Self {
        Self {
            is_dark: true,
            text_primary: (0.97, 0.98, 1.0, 0.96),
            text_secondary: (0.90, 0.92, 0.96, 0.64),
            text_tertiary: (0.85, 0.88, 0.94, 0.44),
            window_border: (1.0, 1.0, 1.0, 0.14),
            hairline: (1.0, 1.0, 1.0, 0.09),
            surface_card: (1.0, 1.0, 1.0, 0.055),
            surface_card_border: (1.0, 1.0, 1.0, 0.09),
            surface_hover: (1.0, 1.0, 1.0, 0.10),
            surface_selected: (0.20, 0.50, 0.96, 0.28),
            surface_selected_border: (0.38, 0.68, 1.0, 0.68),
            surface_subtle: (0.0, 0.0, 0.0, 0.22),
            surface_pill: (1.0, 1.0, 1.0, 0.095),
            surface_input: (0.0, 0.0, 0.0, 0.24),
            surface_sidebar: (0.0, 0.0, 0.0, 0.16),
            accent_bg: (0.18, 0.49, 0.96, 0.92),
            accent_soft_bg: (0.20, 0.52, 0.98, 0.22),
            accent_text: (0.58, 0.80, 1.0, 1.0),
            green_bg: (0.16, 0.74, 0.48, 0.20),
            green_text: (0.42, 0.92, 0.66, 1.0),
            amber_bg: (0.95, 0.62, 0.14, 0.20),
            amber_border: (0.98, 0.72, 0.22, 0.58),
            amber_text: (1.0, 0.85, 0.42, 1.0),
            danger_bg: (0.88, 0.26, 0.26, 0.80),
            danger_text: (1.0, 0.64, 0.64, 1.0),
        }
    }

    pub const fn light() -> Self {
        Self {
            is_dark: false,
            text_primary: (0.09, 0.10, 0.13, 0.94),
            text_secondary: (0.14, 0.16, 0.22, 0.64),
            text_tertiary: (0.18, 0.20, 0.26, 0.46),
            window_border: (0.0, 0.0, 0.0, 0.12),
            hairline: (0.0, 0.0, 0.0, 0.08),
            surface_card: (1.0, 1.0, 1.0, 0.62),
            surface_card_border: (0.0, 0.0, 0.0, 0.08),
            surface_hover: (0.0, 0.0, 0.0, 0.05),
            surface_selected: (0.16, 0.48, 0.96, 0.15),
            surface_selected_border: (0.16, 0.48, 0.96, 0.60),
            surface_subtle: (0.0, 0.0, 0.0, 0.045),
            surface_pill: (0.0, 0.0, 0.0, 0.065),
            surface_input: (1.0, 1.0, 1.0, 0.72),
            surface_sidebar: (0.0, 0.0, 0.0, 0.035),
            accent_bg: (0.12, 0.46, 0.96, 0.95),
            accent_soft_bg: (0.12, 0.46, 0.96, 0.13),
            accent_text: (0.08, 0.38, 0.84, 1.0),
            green_bg: (0.10, 0.66, 0.40, 0.15),
            green_text: (0.06, 0.48, 0.28, 1.0),
            amber_bg: (0.94, 0.60, 0.08, 0.15),
            amber_border: (0.86, 0.52, 0.06, 0.48),
            amber_text: (0.64, 0.36, 0.02, 1.0),
            danger_bg: (0.86, 0.22, 0.22, 0.90),
            danger_text: (0.76, 0.14, 0.14, 1.0),
        }
    }

    pub fn color(rgba: (f64, f64, f64, f64)) -> Retained<NSColor> {
        NSColor::colorWithSRGBRed_green_blue_alpha(rgba.0, rgba.1, rgba.2, rgba.3)
    }
}

/// Applies `ThemeMode` to an `NSWindow` (`None` lets macOS track system Light/Dark automatically).
pub fn apply_window_appearance(window: &NSWindow, mode: ThemeMode) {
    match mode {
        ThemeMode::System => window.setAppearance(None),
        ThemeMode::Light => {
            if let Some(aqua) = NSAppearance::appearanceNamed(unsafe { NSAppearanceNameAqua }) {
                window.setAppearance(Some(&aqua));
            }
        }
        ThemeMode::Dark => {
            if let Some(dark) = NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }) {
                window.setAppearance(Some(&dark));
            }
        }
    }
}

/// Determines whether the effective UI appearance is currently dark.
/// Uses `AppleInterfaceStyle` user default as ground truth in `System` mode so
/// live `AppleInterfaceThemeChangedNotification` updates immediately without lag.
pub fn is_effective_dark(mode: ThemeMode, mtm: MainThreadMarker) -> bool {
    match mode {
        ThemeMode::Dark => true,
        ThemeMode::Light => false,
        ThemeMode::System => {
            let defaults = objc2_foundation::NSUserDefaults::standardUserDefaults();
            let key = objc2_foundation::NSString::from_str("AppleInterfaceStyle");
            if let Some(style) = defaults.stringForKey(&key) {
                return style.to_string().eq_ignore_ascii_case("Dark");
            }
            let app = NSApplication::sharedApplication(mtm);
            let name = app.effectiveAppearance().name().to_string();
            name.to_ascii_lowercase().contains("dark")
        }
    }
}
