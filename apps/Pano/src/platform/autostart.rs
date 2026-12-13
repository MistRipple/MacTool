use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const AGENT_LABEL: &str = "dev.pano.launcher";
const INSTALLED_BINARY: &str = "/Applications/Pano.app/Contents/MacOS/pano";

pub fn launch_agent_plist_path() -> PathBuf {
    if let Some(home) = std::env::var_os("HOME") {
        PathBuf::from(home)
            .join("Library")
            .join("LaunchAgents")
            .join(format!("{AGENT_LABEL}.plist"))
    } else {
        PathBuf::from(format!("/tmp/{AGENT_LABEL}.plist"))
    }
}

pub fn is_autostart_enabled() -> bool {
    launch_agent_plist_path().is_file()
}

/// Installs or removes the user's macOS LaunchAgent so Pano starts silently in the background
/// at login (`--background`) with zero Dock running dot and instant click-to-open readiness.
pub fn set_autostart_enabled(enabled: bool) -> io::Result<()> {
    let plist_path = launch_agent_plist_path();
    if !enabled {
        if plist_path.exists() {
            let _ = fs::remove_file(&plist_path);
        }
        return Ok(());
    }

    if let Some(parent) = plist_path.parent() {
        fs::create_dir_all(parent)?;
    }

    // Prefer /Applications/Pano.app when installed so moving the build directory never breaks autostart.
    let exe_path = if Path::new(INSTALLED_BINARY).is_file() {
        INSTALLED_BINARY.to_string()
    } else {
        std::env::current_exe()
            .ok()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| INSTALLED_BINARY.to_string())
    };

    let plist_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{AGENT_LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{exe_path}</string>
        <string>--background</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <dict>
        <key>SuccessfulExit</key>
        <false/>
    </dict>
    <key>ProcessType</key>
    <string>Interactive</string>
</dict>
</plist>
"#
    );

    fs::write(&plist_path, plist_xml)?;
    Ok(())
}
