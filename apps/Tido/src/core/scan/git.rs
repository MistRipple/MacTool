//! Protect version-controlled build output and caches, including committed fixtures. The
//! scan may reuse one index at a time. Execution always starts with a fresh one.
use super::*;
use crate::platform::run_cmd_bounded;
use std::cell::OnceCell;
use std::os::unix::ffi::OsStringExt;
use std::time::Duration;

#[derive(Default)]
pub(super) struct GitCheck {
    tool: OnceCell<Option<PathBuf>>,
    cached: Option<Index>,
}

struct Index {
    root: PathBuf,
    tracked: Option<Vec<Vec<u8>>>,
}

fn git_tool(prog: &Progress) -> Option<PathBuf> {
    // Apple's /usr/bin/git shim can launch the developer tools installer.
    let output = run_cmd_bounded(
        "/usr/bin/xcode-select",
        &["-p"],
        Duration::from_secs(2),
        Some(prog),
    )
    .ok()?;
    if !output.status.success() {
        return None;
    }
    let tool = Path::new(std::str::from_utf8(&output.stdout).ok()?.trim_end()).join("usr/bin/git");
    (tool.is_absolute() && tool.symlink_metadata().ok()?.is_file()).then_some(tool)
}

fn read_index(tool: &Path, root: &Path, prog: &Progress) -> Option<Vec<Vec<u8>>> {
    let repo = root.to_str()?;
    let output = run_cmd_bounded(
        "/usr/bin/env",
        &[
            "-i",
            "GIT_CONFIG_NOSYSTEM=1",
            "GIT_CONFIG_GLOBAL=/dev/null",
            "GIT_OPTIONAL_LOCKS=0",
            "GIT_TERMINAL_PROMPT=0",
            "GIT_ALLOW_PROTOCOL=",
            "GIT_NO_LAZY_FETCH=1",
            tool.to_str()?,
            "-c",
            "core.fsmonitor=false",
            "-C",
            repo,
            "--git-dir=.git",
            "--work-tree=.",
            "ls-files",
            "--cached",
            "-z",
        ],
        Duration::from_secs(3),
        Some(prog),
    )
    .ok()?;
    if !output.status.success() || !output.stderr.is_empty() || prog.stop() {
        return None;
    }
    // NUL separators preserve tabs, newlines and non-UTF8 paths. Fold case so
    // an APFS spelling change cannot hide a tracked descendant.
    let mut names: Vec<_> = output
        .stdout
        .split(|b| *b == 0)
        .filter(|v| !v.is_empty())
        .map(|v| {
            protection_key(Path::new(OsStr::from_bytes(v)))
                .into_os_string()
                .into_vec()
        })
        .collect();
    names.sort_unstable();
    Some(names)
}

impl GitCheck {
    pub(super) fn hold(&mut self, path: &Path, scope: &Scope, prog: &Progress) -> Option<Hold> {
        // A file installer has no children. Probing `file.pkg/.git` would
        // return ENOTDIR and incorrectly lock every single-file installer.
        let first = match path.symlink_metadata() {
            Ok(m) if m.is_dir() => path,
            Ok(m) if m.is_file() && path.parent().is_some() => path.parent().unwrap(),
            _ => return Some(Hold::Incomplete),
        };
        for root in first.ancestors() {
            if prog.stop() {
                return Some(Hold::Incomplete);
            }
            let marker = root.join(".git");
            let meta = match marker.symlink_metadata() {
                Ok(m) => m,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => return Some(Hold::Incomplete),
            };
            if root == path
                || scope.blocked(&marker)
                || cloud(&meta)
                || !(meta.is_file() || meta.is_dir())
            {
                return Some(Hold::Incomplete);
            }
            if self.cached.as_ref().is_none_or(|idx| idx.root != root) {
                let tool = self.tool.get_or_init(|| git_tool(prog));
                self.cached = Some(Index {
                    root: root.to_owned(),
                    tracked: tool.as_deref().and_then(|git| read_index(git, root, prog)),
                });
            }
            let Some(names) = self.cached.as_ref().and_then(|idx| idx.tracked.as_ref()) else {
                return Some(Hold::Incomplete);
            };
            let mut rel = protection_key(path.strip_prefix(root).expect("ancestor"))
                .into_os_string()
                .into_vec();
            if names.binary_search(&rel).is_ok() {
                return Some(Hold::Tracked);
            }
            rel.push(b'/');
            let first = names.partition_point(|name| name < &rel);
            if names.get(first).is_some_and(|name| name.starts_with(&rel)) {
                return Some(Hold::Tracked);
            }
            // A new nested repository does not untrack files in the outer one.
        }
        None
    }
}
