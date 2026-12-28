//! Inspect stored user overrides only. These may be deliberate settings and
//! need not reflect the effective policy on a managed Mac.
use super::*;

const GLOBAL: &str = ".GlobalPreferences.plist";
const DISK_IMAGES: &str = "com.apple.frameworks.diskimages.plist";
const VERIFY_KEYS: [&str; 3] = ["skip-verify", "skip-verify-locked", "skip-verify-remote"];

fn stored<const N: usize>(
    scope: &Scope,
    prog: &Progress,
    name: &str,
    keys: [&str; N],
) -> Option<[bool; N]> {
    let dir = scope.home.join("Library/Preferences");
    let path = dir.join(name);
    if prog.stop() || scope.blocked(&path) || !exact(&dir) {
        return None;
    }
    match path.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some([false; N]),
        Err(_) => None,
        Ok(_) => {
            let (_, bytes) = preference_bytes(&path).ok()?;
            preference_flags(&bytes, keys).map(|values| values.map(Option::unwrap_or_default))
        }
    }
}

pub(super) fn audit(scope: &Scope, prog: &Progress) -> OptimizeItem {
    let nap = stored(scope, prog, GLOBAL, ["NSAppSleepDisabled"]);
    let images = stored(scope, prog, DISK_IMAGES, VERIFY_KEYS);
    let incomplete = nap.is_none() || images.is_none() || prog.stop();
    let mut findings = Vec::new();
    if nap == Some([true]) {
        findings.push("NSAppSleepDisabled");
    }
    if let Some(enabled) = images {
        for (key, on) in VERIFY_KEYS.into_iter().zip(enabled) {
            if on {
                findings.push(key);
            }
        }
    }
    let (mut zh, mut en) = if !findings.is_empty() {
        let keys = findings.join(", ");
        (
            format!("已启用的自定义偏好（仅供查看） {keys}"),
            format!("Enabled overrides (read-only) · {keys}"),
        )
    } else if incomplete {
        (String::new(), String::new())
    } else {
        (
            "未发现停用 App Nap 或跳过磁盘映像验证的用户偏好".into(),
            "No stored preferences disabling App Nap or disk image verification".into(),
        )
    };
    if incomplete {
        if !findings.is_empty() {
            zh.push_str(" · ");
            en.push_str(" · ");
        }
        zh.push_str("部分偏好无法核实");
        en.push_str("Some preferences could not be verified");
    }
    OptimizeItem {
        id: OptimizeId::LegacyOverridesAudit,
        state: if incomplete || !findings.is_empty() {
            TaskState::ReadOnlyFinding
        } else {
            TaskState::Healthy
        },
        title_zh: "App Nap 与磁盘映像验证偏好".into(),
        title_en: "App Nap and Disk Image Verification".into(),
        detail_zh: zh,
        detail_en: en,
        count: findings.len(),
        bytes: 0,
        reveal_path: None,
        terminal_command: None,
        reviewed: HashMap::new(),
        mounts: HashMap::new(),
        target_paths: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_preferences_are_read_only_and_never_produce_an_apply_plan() {
        let tmp =
            mistkit::filesystem::Stage::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let mut scope = Scope::local(tmp.path().to_owned(), crate::core::Mode::Optimize);
        let dir = tmp.path().join("Library/Preferences");
        fs::create_dir_all(&dir).unwrap();
        let prog = Progress::default();
        assert_eq!(audit(&scope, &prog).state, TaskState::Healthy);
        let global = dir.join(GLOBAL);
        let disk = dir.join(DISK_IMAGES);
        let bytes =
            br#"<plist version="1.0"><dict><key>NSAppSleepDisabled</key><true/></dict></plist>"#;
        fs::write(&global, bytes).unwrap();
        fs::write(&disk, br#"<plist version="1.0"><dict><key>skip-verify</key><false/><key>skip-verify-locked</key><true/><key>skip-verify-remote</key><integer>1</integer></dict></plist>"#).unwrap();
        let item = audit(&scope, &prog);
        assert_eq!(item.state, TaskState::ReadOnlyFinding);
        assert_eq!(item.count, 3);
        assert!(item.detail_zh.contains("skip-verify-remote"));
        assert!(item.target_paths.is_empty() && item.terminal_command.is_none());
        let mut report = OptimizeReport {
            items: vec![item],
            scanned_at: 1,
        };
        let result = apply(
            &[OptimizeId::LegacyOverridesAudit],
            &mut report,
            &scope,
            &prog,
        );
        assert_eq!((result.applied, result.skipped), (0, 1));
        assert_eq!(fs::read(&global).unwrap(), bytes);

        scope.ignored.push(global.clone());
        fs::write(&disk, b"<broken>").unwrap();
        let unknown = audit(&scope, &prog);
        assert_eq!(unknown.state, TaskState::ReadOnlyFinding);
        assert_eq!(unknown.count, 0);
        assert!(unknown.detail_en.contains("could not be verified"));
        scope.ignored.clear();
        assert_eq!(audit(&scope, &prog).count, 1);
        prog.cancel();
        assert_eq!(audit(&scope, &prog).state, TaskState::ReadOnlyFinding);
    }
}
