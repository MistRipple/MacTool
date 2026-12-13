/// Persisted macOS appearance preference (follows MistHub's Auto / Light / Dark model).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeMode {
    /// Follow macOS System Appearance dynamically (light by day, dark by night).
    Auto,
    /// Force native macOS Light Aqua appearance and gallery canvas.
    Light,
    /// Force native macOS Dark Aqua appearance and obsidian gallery canvas.
    Dark,
}

impl ThemeMode {
    pub fn from_code(code: &str) -> Self {
        match code.trim().to_ascii_lowercase().as_str() {
            "light" => Self::Light,
            "dark" => Self::Dark,
            _ => Self::Auto,
        }
    }

    pub const fn as_code(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_mode_parses_and_roundtrips() {
        assert_eq!(ThemeMode::from_code("auto"), ThemeMode::Auto);
        assert_eq!(ThemeMode::from_code("light"), ThemeMode::Light);
        assert_eq!(ThemeMode::from_code("DARK"), ThemeMode::Dark);
        assert_eq!(ThemeMode::from_code("anything-else"), ThemeMode::Auto);
        assert_eq!(ThemeMode::Auto.as_code(), "auto");
        assert_eq!(ThemeMode::Light.as_code(), "light");
        assert_eq!(ThemeMode::Dark.as_code(), "dark");
    }
}
