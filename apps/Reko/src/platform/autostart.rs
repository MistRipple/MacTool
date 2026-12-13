use std::fs;
use std::io;
use std::path::Path;

use crate::core::blob_store::StagedFile;
use crate::core::model::user_home;

const AGENT_LABEL: &str = "dev.reko.app";

/// Update the user's LaunchAgent for the running copy of Reko. It takes effect at login.
pub fn set_autostart_enabled(enabled: bool) -> io::Result<()> {
    let path = user_home()?
        .join("Library/LaunchAgents")
        .join(format!("{AGENT_LABEL}.plist"));
    if enabled {
        install_agent(&path, &std::env::current_exe()?)
    } else {
        remove_agent(&path)
    }
}

fn remove_agent(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn install_agent(path: &Path, executable: &Path) -> io::Result<()> {
    let exe = executable.to_str().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "Executable path is not valid UTF-8",
        )
    })?;
    // XML text allows tabs, line breaks and carriage returns but no other C0 controls.
    if exe.chars().any(|c| {
        c < ' ' && !matches!(c, '\t' | '\n' | '\r') || matches!(c, '\u{fffe}' | '\u{ffff}')
    }) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Executable path cannot be represented in a plist",
        ));
    }
    let exe = exe
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('\r', "&#13;");
    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key><string>{AGENT_LABEL}</string>
    <key>ProgramArguments</key>
    <array><string>{exe}</string><string>--background</string></array>
    <key>RunAtLoad</key><true/>
    <key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
    <key>ProcessType</key><string>Interactive</string>
</dict>
</plist>
"#
    );
    fs::create_dir_all(path.parent().unwrap_or(Path::new(".")))?;
    if fs::read(path).is_ok_and(|bytes| bytes == plist.as_bytes()) {
        return Ok(());
    }
    StagedFile::write(path, plist.as_bytes())?.replace(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    #[test]
    fn launch_agent_lifecycle_preserves_program_path_and_reports_remove_errors() {
        let root = std::env::temp_dir().join(format!("reko-login-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let plist = root.join("agent.plist");
        let exe = root.join("Reko & <Dev>.app/Contents/MacOS/reko");
        install_agent(&plist, &exe).unwrap();
        let args = std::process::Command::new("/usr/bin/plutil")
            .args(["-extract", "ProgramArguments", "json", "-o", "-"])
            .arg(&plist)
            .output()
            .unwrap();
        assert!(args.status.success());
        let args: Vec<String> = serde_json::from_slice(&args.stdout).unwrap();
        assert_eq!(args, [exe.to_str().unwrap(), "--background"]);
        let ino = fs::metadata(&plist).unwrap().ino();
        install_agent(&plist, &exe).unwrap();
        assert_eq!(fs::metadata(&plist).unwrap().ino(), ino);
        remove_agent(&plist).unwrap();
        remove_agent(&plist).unwrap();
        assert!(remove_agent(&root).is_err());
        fs::remove_dir(root).unwrap();
    }
}
