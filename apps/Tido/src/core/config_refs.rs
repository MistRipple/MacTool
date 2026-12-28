//! Strictly read-only post-uninstall audit for lingering references in shell, Git,
//! and MCP configs, plus dangling CLI symlinks or forwarding wrappers. Never edits user files.

use super::i18n::Lang;
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

const MAX_CONFIG_BYTES: u64 = 1_048_576;
const MAX_WRAPPER_BYTES: u64 = 4_096;
const MAX_REF_HITS: usize = 30;

const CONFIG_FILES: &[&str] = &[
    ".zshrc",
    ".zprofile",
    ".zshenv",
    ".bashrc",
    ".bash_profile",
    ".profile",
    ".config/fish/config.fish",
    ".claude/settings.json",
    ".claude.json",
    ".codex/hooks.json",
    ".codex/config.toml",
    ".cursor/hooks.json",
    ".cursor/mcp.json",
    ".gemini/settings.json",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigRefHit {
    pub display_file: String,
    pub line: usize,
    pub matched: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CliLauncherHit {
    pub launcher: PathBuf,
    pub target: PathBuf,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UninstallAudit {
    pub config_refs: Vec<ConfigRefHit>,
    pub cli_launchers: Vec<CliLauncherHit>,
}

impl UninstallAudit {
    pub fn is_empty(&self) -> bool {
        self.config_refs.is_empty() && self.cli_launchers.is_empty()
    }

    pub fn format_report(&self, lang: Lang) -> String {
        let mut lines = Vec::new();
        if !self.config_refs.is_empty() {
            lines.push(
                lang.t(
                    "配置文件引用（仅提示，未自动修改）：",
                    "Configuration references kept (review manually):",
                )
                .to_string(),
            );
            for hit in &self.config_refs {
                lines.push(format!(
                    "• {}:{}  ({})",
                    hit.display_file, hit.line, hit.matched
                ));
            }
        }
        if !self.cli_launchers.is_empty() {
            if !lines.is_empty() {
                lines.push(String::new());
            }
            lines.push(
                lang.t(
                    "失效的命令行启动器（仅提示，未自动删除）：",
                    "Dangling CLI launchers (review manually):",
                )
                .to_string(),
            );
            for hit in &self.cli_launchers {
                lines.push(format!(
                    "• {} → {}",
                    hit.launcher.display(),
                    hit.target.display()
                ));
            }
        }
        lines.join("\n")
    }
}

fn is_left_boundary(ch: Option<char>) -> bool {
    !matches!(ch, Some(c) if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | '-'))
}

fn is_right_boundary(ch: Option<char>) -> bool {
    match ch {
        None => true,
        Some(c) => c.is_whitespace() || matches!(c, '/' | '"' | '\'' | ')' | ']' | ',' | ';' | '}'),
    }
}

fn line_contains_needle(line: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let mut start = 0;
    while let Some(rel) = line[start..].find(needle) {
        let pos = start + rel;
        let end = pos + needle.len();
        let prev = line[..pos].chars().next_back();
        let next = line[end..].chars().next();
        if is_left_boundary(prev) && is_right_boundary(next) {
            return true;
        }
        start = pos + needle.len();
    }
    false
}

fn sanitize_display(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

fn parse_shell_wrapper_target(path: &Path) -> Option<PathBuf> {
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_WRAPPER_BYTES || (meta.permissions().mode() & 0o111) == 0
    {
        return None;
    }
    let f = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let opened = f.metadata().ok()?;
    if !opened.is_file() || opened.len() != meta.len() {
        return None;
    }
    let mut text = String::new();
    f.take(MAX_WRAPPER_BYTES + 1)
        .read_to_string(&mut text)
        .ok()?;
    let mut lines = text.lines();
    let shebang = lines.next()?;
    if !matches!(shebang.trim(), "#!/bin/sh" | "#!/bin/bash" | "#!/bin/zsh") {
        return None;
    }
    let body = lines.next()?.trim();
    if lines.any(|l| !l.trim().is_empty()) {
        return None;
    }
    let body = body
        .strip_prefix("exec")
        .map(str::trim_start)
        .unwrap_or(body);
    let body = body.strip_suffix("\"$@\"")?.trim_end();
    let target = if let Some(rest) = body.strip_prefix('"') {
        rest.strip_suffix('"')?
    } else if let Some(rest) = body.strip_prefix('\'') {
        rest.strip_suffix('\'')?
    } else if body.contains(' ') {
        return None;
    } else {
        body
    };
    target.starts_with('/').then(|| PathBuf::from(target))
}

/// Read-only scan for lingering references to already-removed paths inside user config files
/// and explicit CLI bin directories.
pub fn scan_removed_references(
    home: &Path,
    removed_paths: &[PathBuf],
    cli_bins: &[PathBuf],
) -> UninstallAudit {
    let mut audit = UninstallAudit::default();
    let Ok(canon_home) = home.canonicalize() else {
        return audit;
    };
    let home_str = canon_home.to_string_lossy();

    let mut needles: Vec<(String, String)> = Vec::new();
    let mut removed_apps: Vec<PathBuf> = Vec::new();
    for p in removed_paths {
        // Only flag paths that are actually gone from disk.
        if p.symlink_metadata().is_ok() {
            continue;
        }
        let Some(p_str) = p.to_str() else {
            continue;
        };
        if !p_str.starts_with('/') || p_str.len() <= 1 {
            continue;
        }
        needles.push((p_str.to_string(), p_str.to_string()));
        if let Some(rel) = p_str
            .strip_prefix(&*home_str)
            .and_then(|s| s.strip_prefix('/'))
        {
            for prefix in ["~/", "$HOME/", "${HOME}/"] {
                needles.push((format!("{prefix}{rel}"), format!("~/{rel}")));
            }
        }
        if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("app")) {
            removed_apps.push(p.clone());
        }
    }

    if !needles.is_empty() {
        'files: for rel in CONFIG_FILES {
            let full = canon_home.join(rel);
            let Ok(before) = full.symlink_metadata() else {
                continue;
            };
            if !before.is_file() || before.len() > MAX_CONFIG_BYTES {
                continue;
            }
            let Ok(resolved) = full.canonicalize() else {
                continue;
            };
            if !resolved.starts_with(&canon_home) {
                continue;
            }
            let Ok(mut f) = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(&full)
            else {
                continue;
            };
            let mut bytes = Vec::with_capacity(before.len().min(MAX_CONFIG_BYTES) as usize);
            if f.by_ref()
                .take(MAX_CONFIG_BYTES + 1)
                .read_to_end(&mut bytes)
                .is_err()
                || bytes.len() as u64 > MAX_CONFIG_BYTES
                || bytes.contains(&0)
            {
                continue;
            }
            let Ok(text) = String::from_utf8(bytes) else {
                continue;
            };
            let display = sanitize_display(&format!("~/{rel}"));
            for (idx, raw_line) in text.lines().enumerate() {
                let normalized = raw_line.replace("\\/", "/");
                for (needle, label) in &needles {
                    if line_contains_needle(&normalized, needle) {
                        audit.config_refs.push(ConfigRefHit {
                            display_file: display.clone(),
                            line: idx + 1,
                            matched: sanitize_display(label),
                        });
                        if audit.config_refs.len() >= MAX_REF_HITS {
                            break 'files;
                        }
                        break;
                    }
                }
            }
        }
    }

    if !removed_apps.is_empty() {
        for bin in cli_bins {
            let Ok(meta) = bin.symlink_metadata() else {
                continue;
            };
            if !meta.is_dir() || meta.is_symlink() {
                continue;
            }
            for app in &removed_apps {
                let Some(stem) = app.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                if stem.is_empty() {
                    continue;
                }
                let expected_prefix = app.join("Contents/MacOS");
                let mut seen_inos = Vec::new();
                for cand in [stem.to_ascii_lowercase(), stem.to_string()] {
                    let launcher = bin.join(cand);
                    let Ok(lmeta) = launcher.symlink_metadata() else {
                        continue;
                    };
                    use std::os::unix::fs::MetadataExt;
                    let key = (lmeta.dev(), lmeta.ino());
                    if seen_inos.contains(&key) {
                        continue;
                    }
                    seen_inos.push(key);
                    let target = if lmeta.is_symlink() {
                        fs::read_link(&launcher).ok()
                    } else {
                        parse_shell_wrapper_target(&launcher)
                    };
                    if let Some(t) = target
                        && t.starts_with(&expected_prefix)
                        && !t.exists()
                    {
                        audit.cli_launchers.push(CliLauncherHit {
                            launcher,
                            target: t,
                        });
                    }
                }
            }
        }
    }

    audit
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn finds_shell_and_mcp_refs_and_dangling_cli_launchers_safely() {
        let base = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("tido-cfg-refs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let home = base.join("home");
        let bin = base.join("bin");
        fs::create_dir_all(home.join(".cursor")).unwrap();
        fs::create_dir_all(&bin).unwrap();

        let removed_app = home.join("Applications/DemoTool.app");
        let removed_bin_target = removed_app.join("Contents/MacOS/DemoTool");
        let removed_dir = home.join("Applications/DemoToolExtra");
        let existing_app = home.join("Applications/StillHere.app");
        fs::create_dir_all(&existing_app).unwrap();

        fs::write(
            home.join(".zshrc"),
            format!(
                "export PATH=\"$HOME/Applications/DemoTool.app/Contents/MacOS:$PATH\"\n\
                 alias st=\"{}/Contents/MacOS/StillHere\"\n\
                 alias ex=\"~/Applications/DemoToolExtra/run\"\n",
                existing_app.display()
            ),
        )
        .unwrap();

        // JSON escaped slash
        let escaped = removed_app.to_string_lossy().replace('/', "\\/");
        fs::write(
            home.join(".cursor/mcp.json"),
            format!("{{\n  \"cmd\": \"{escaped}/Contents/MacOS/DemoTool\"\n}}\n"),
        )
        .unwrap();

        // Symlink config outside home must be ignored
        let outside = base.join("outside.profile");
        fs::write(&outside, removed_app.to_string_lossy().as_bytes()).unwrap();
        symlink(&outside, home.join(".profile")).unwrap();

        // Binary config must be skipped
        fs::write(home.join(".bashrc"), b"\0/Applications/DemoTool.app").unwrap();

        // Dangling symlink CLI launcher
        symlink(&removed_bin_target, bin.join("demotool")).unwrap();

        // Dangling shell wrapper CLI launcher
        let wrapper_app = home.join("Applications/WrapApp.app");
        let wrapper = bin.join("wrapapp");
        fs::write(
            &wrapper,
            format!(
                "#!/bin/sh\nexec \"{}/Contents/MacOS/WrapApp\" \"$@\"\n",
                wrapper_app.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();

        let audit = scan_removed_references(
            &home,
            &[removed_app, removed_dir, existing_app, wrapper_app],
            &[bin],
        );

        assert!(
            audit
                .config_refs
                .iter()
                .any(|h| h.display_file == "~/.zshrc" && h.line == 1)
        );
        assert!(
            audit
                .config_refs
                .iter()
                .any(|h| h.display_file == "~/.zshrc" && h.line == 3)
        );
        assert!(
            audit
                .config_refs
                .iter()
                .any(|h| h.display_file == "~/.cursor/mcp.json" && h.line == 2)
        );
        // StillHere exists, .profile is symlink, .bashrc is binary
        assert!(
            !audit
                .config_refs
                .iter()
                .any(|h| h.line == 2 && h.display_file == "~/.zshrc")
        );
        assert!(
            !audit
                .config_refs
                .iter()
                .any(|h| h.display_file == "~/.profile")
        );
        assert!(
            !audit
                .config_refs
                .iter()
                .any(|h| h.display_file == "~/.bashrc")
        );

        assert_eq!(audit.cli_launchers.len(), 2);
        let report = audit.format_report(Lang::Zh);
        assert!(report.contains("~/.zshrc:1"));
        assert!(report.contains("demotool"));

        let _ = fs::remove_dir_all(&base);
    }
}
