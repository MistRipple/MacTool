use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::core::settings::write_atomic;

const AGENT_LABEL: &str = "dev.capo.app";

fn launch_agent_plist_path() -> io::Result<PathBuf> {
    let home = std::env::var_os("HOME")
        .filter(|s| Path::new(s).is_absolute())
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Home directory unavailable"))?;
    Ok(PathBuf::from(home)
        .join("Library/LaunchAgents")
        .join(format!("{AGENT_LABEL}.plist")))
}

pub fn is_autostart_enabled() -> bool {
    launch_agent_plist_path().is_ok_and(|p| p.is_file())
}

pub fn set_autostart_enabled(enabled: bool) -> io::Result<()> {
    let plist = launch_agent_plist_path()?;
    if enabled {
        install_at(&plist, &std::env::current_exe()?)
    } else {
        match fs::remove_file(plist) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }
}

fn install_at(plist: &Path, executable: &Path) -> io::Result<()> {
    let executable = executable
        .to_str()
        .filter(|s| {
            !s.chars()
                .any(|c| c < ' ' || c == '\u{fffe}' || c == '\u{ffff}')
        })
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "Application path cannot be represented in the login item",
            )
        })?;
    let escaped = executable
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
    <key>Label</key><string>{AGENT_LABEL}</string>
    <key>ProgramArguments</key><array><string>{escaped}</string><string>--background</string></array>
    <key>RunAtLoad</key><true/>
    <key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
    <key>ProcessType</key><string>Interactive</string>
</dict></plist>
"#
    );
    write_atomic(plist, xml.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    #[test]
    fn login_item_preserves_running_binary_path_and_arguments() {
        let dir = std::env::temp_dir().join(format!("capo-login-item-test-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let plist = dir.join("login.plist");
        let exe = "/tmp/Example & <Other>/Capo.app/Contents/MacOS/capo";
        install_at(&plist, Path::new(exe)).unwrap();
        for (index, argument) in [(0, exe), (1, "--background")] {
            let value = Command::new("/usr/bin/plutil")
                .args([
                    "-extract",
                    &format!("ProgramArguments.{index}"),
                    "raw",
                    "-n",
                    "-o",
                    "-",
                ])
                .arg(&plist)
                .output()
                .unwrap();
            assert!(value.status.success());
            assert_eq!(value.stdout, argument.as_bytes());
        }
        assert!(install_at(&plist, Path::new("/bad\u{1}")).is_err());
        fs::remove_file(plist).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
