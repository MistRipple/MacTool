pub mod macho;
pub mod origin;
use crate::filesystem::Identity;
use objc2_foundation::{
    NSBundle, NSData, NSDictionary, NSNumber, NSProcessInfo, NSPropertyListMutabilityOptions,
    NSPropertyListSerialization, NSString,
};
use std::{
    fs,
    io::{self, Read},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// Read the running product's version, build number and path. The fallback
/// belongs to the caller, never to the statically linked MistKit crate.
pub fn current_bundle_info(fallback_version: &str) -> (String, u32, PathBuf) {
    let bundle = NSBundle::mainBundle();
    let value = |key: &str| {
        let item = bundle.objectForInfoDictionaryKey(&NSString::from_str(key))?;
        item.downcast::<NSString>().ok().map(|s| s.to_string())
    };
    let version = value("CFBundleShortVersionString")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| fallback_version.to_owned());
    let build = value("CFBundleVersion")
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(1);
    (
        version,
        build,
        PathBuf::from(bundle.bundlePath().to_string()),
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Info {
    pub id: String,
    pub version: String,
    pub build: Option<u32>,
    pub minimum: String,
    pub executable: String,
}
pub fn inspect(path: &Path) -> Option<Info> {
    objc2::rc::autoreleasepool(|_| {
        let contents = path.join("Contents");
        if !contents.symlink_metadata().ok()?.is_dir() {
            return None;
        }
        let f = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
            .open(contents.join("Info.plist"))
            .ok()?;
        let meta = f.metadata().ok()?;
        const LIMIT: u64 = 4 << 20;
        if !meta.is_file() || meta.len() > LIMIT {
            return None;
        }
        let mut bytes = Vec::with_capacity(meta.len() as usize);
        f.take(LIMIT + 1).read_to_end(&mut bytes).ok()?;
        if bytes.len() as u64 > LIMIT {
            return None;
        }
        let data = NSData::with_bytes(&bytes);
        let raw = unsafe {
            NSPropertyListSerialization::propertyListWithData_options_format_error(
                &data,
                NSPropertyListMutabilityOptions::Immutable,
                std::ptr::null_mut(),
            )
        }
        .ok()?;
        let dict = raw.downcast::<NSDictionary>().ok()?;
        let get = |key: &str| {
            let value = dict.objectForKey(&NSString::from_str(key))?;
            if let Ok(s) = value.clone().downcast::<NSString>() {
                Some(s.to_string())
            } else {
                Some(value.downcast::<NSNumber>().ok()?.stringValue().to_string())
            }
        };
        let id = get("CFBundleIdentifier")?;
        if id.trim().is_empty() {
            return None;
        }
        Some(Info {
            id,
            version: get("CFBundleShortVersionString").unwrap_or_default(),
            build: get("CFBundleVersion").and_then(|b| b.parse().ok()),
            minimum: get("LSMinimumSystemVersion").unwrap_or_default(),
            executable: get("CFBundleExecutable").unwrap_or_default(),
        })
    })
}
fn os_version() -> u32 {
    let v = NSProcessInfo::processInfo().operatingSystemVersion();
    (v.majorVersion as u32) << 16 | (v.minorVersion as u32) << 8 | v.patchVersion as u32
}
pub fn platform(arch: &str, minimum: &str) -> Result<(), String> {
    if !macho::supports(arch, macho::HOST) {
        return Err(format!("Unsupported CPU: {arch}"));
    }
    minimum_version(minimum).map(|_| ())
}

fn minimum_version(minimum: &str) -> Result<u32, String> {
    if minimum.is_empty() {
        return Ok(os_version());
    }
    let mut fields = minimum.split('.');
    let mut value = 0;
    for bits in [16, 8, 0] {
        let n = fields
            .next()
            .unwrap_or("0")
            .parse::<u8>()
            .map_err(|_| "Invalid macOS version")?;
        value |= (n as u32) << bits;
    }
    if fields.next().is_some() || value > os_version() {
        return Err(format!("Requires macOS {minimum}"));
    }
    Ok(value)
}

fn inspect_executable(path: &Path, arch: &str, ceiling: u32) -> Result<Info, String> {
    if !path.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return Err("Expected a regular bundle directory".into());
    }
    let info = inspect(path).ok_or_else(|| format!("Invalid Info.plist: {}", path.display()))?;
    let minimum = if info.minimum.is_empty() {
        ceiling
    } else {
        minimum_version(&info.minimum)?
    };
    if minimum > ceiling {
        return Err(format!(
            "Bundle exceeds the declared minimum macOS: {}",
            path.display()
        ));
    }
    let macos = path.join("Contents/MacOS");
    let exe = macos.join(&info.executable);
    if Path::new(&info.executable).file_name() != Some(info.executable.as_ref())
        || !macos.symlink_metadata().is_ok_and(|m| m.is_dir())
        || !exe.symlink_metadata().is_ok_and(|m| m.is_file())
    {
        return Err("Invalid bundle executable".into());
    }
    macho::check(&exe, arch, minimum)?;
    Ok(info)
}
pub fn verify(
    path: &Path,
    id: &str,
    arch: &str,
    version: &str,
    build: Option<u32>,
    minimum: &str,
) -> Result<Info, String> {
    verify_inner(path, id, arch, minimum, Some((version, build)))
}

/// Verifies a community SHA-256-pinned archive: requires a regular bundle, exact
/// `CFBundleIdentifier`, matching Mach-O architecture runnable on this macOS version,
/// valid PlugIns (if any), and strict `codesign --verify --deep --strict --all-architectures`.
/// Unlike [`verify`], tolerates upstream GitHub tag/version formatting differences and
/// omitted or lower `LSMinimumSystemVersion` in `Info.plist`.
pub fn verify_community(path: &Path, id: &str, arch: &str, minimum: &str) -> Result<Info, String> {
    verify_inner(path, id, arch, minimum, None)
}

fn verify_inner(
    path: &Path,
    id: &str,
    arch: &str,
    minimum: &str,
    strict_release: Option<(&str, Option<u32>)>,
) -> Result<Info, String> {
    let declared_min = minimum_version(minimum)?;
    let ceiling = if strict_release.is_some() {
        declared_min
    } else {
        os_version()
    };
    let info = inspect_executable(path, arch, ceiling)?;
    if let Some((version, build)) = strict_release {
        if !minimum.is_empty()
            && (info.minimum.is_empty() || minimum_version(&info.minimum)? != declared_min)
        {
            return Err("System requirement mismatch".into());
        }
        if info.id != id || info.version != version || build.is_some_and(|b| info.build != Some(b))
        {
            return Err(format!(
                "Unexpected application identity, version or build: {}",
                path.display()
            ));
        }
    } else if info.id != id {
        return Err(format!(
            "Unexpected application identity: {}",
            path.display()
        ));
    }
    let plugins = path.join("Contents/PlugIns");
    if plugins.try_exists().map_err(|e| e.to_string())? {
        if !plugins.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            return Err("Invalid plug-ins folder".into());
        }
        let plugin_ceiling = if info.minimum.is_empty() {
            ceiling
        } else {
            minimum_version(&info.minimum)?
        };
        for e in fs::read_dir(plugins).map_err(|e| e.to_string())? {
            let p = e.map_err(|e| e.to_string())?.path();
            if p.extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("appex"))
            {
                if !p.symlink_metadata().is_ok_and(|m| m.is_dir()) {
                    return Err("Invalid extension".into());
                }
                inspect_executable(&p, arch, plugin_ceiling)?;
            }
        }
    }
    if !std::process::Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict", "--all-architectures"])
        .arg(path)
        .status()
        .is_ok_and(|s| s.success())
    {
        return Err("应用签名校验失败 / Code signature check failed".into());
    }
    Ok(info)
}

fn single_app_in_level(dir: &Path) -> Result<(Option<PathBuf>, Vec<PathBuf>), String> {
    let mut app = None;
    let mut subdirs = Vec::new();
    for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
        let path = entry.map_err(|e| e.to_string())?.path();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        if path
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("app"))
        {
            if app.is_some() || !path.symlink_metadata().is_ok_and(|m| m.is_dir()) {
                return Err("Expected exactly one application directory".into());
            }
            app = Some(path);
        } else if name != "__MACOSX"
            && !name.starts_with('.')
            && path.symlink_metadata().is_ok_and(|m| m.is_dir())
        {
            subdirs.push(path);
        }
    }
    Ok((app, subdirs))
}

/// Accept exactly one real bundle at top level or inside a single regular wrapper folder.
/// Reject symlinks, ambiguous apps, or unreadable directory entries.
pub fn single_app(dir: &Path) -> Result<PathBuf, String> {
    let (top_app, subdirs) = single_app_in_level(dir)?;
    if let Some(app) = top_app {
        return Ok(app);
    }
    if subdirs.len() == 1 {
        let (nested_app, _) = single_app_in_level(&subdirs[0])?;
        if let Some(app) = nested_app {
            return Ok(app);
        }
    }
    Err("No application in archive".into())
}

/// Keep expanded contents separate from the transaction's control files.
pub fn unpack_zip(stage: &crate::filesystem::Stage, zip: &Path) -> Result<PathBuf, String> {
    let extracted = stage.path().join("expanded");
    fs::create_dir(&extracted).map_err(|e| e.to_string())?;
    if !std::process::Command::new("/usr/bin/ditto")
        .args(["-x", "-k"])
        .arg(zip)
        .arg(&extracted)
        .status()
        .is_ok_and(|s| s.success())
    {
        return Err("无法解压应用 / Cannot extract application".into());
    }
    let unpacked = single_app(&extracted)?;
    let incoming = stage
        .path()
        .join(unpacked.file_name().ok_or("Missing application name")?);
    crate::filesystem::publish(&unpacked, &incoming).map_err(|e| e.to_string())?;
    Ok(incoming)
}

pub fn destination(path: &Path, id: &str) -> Result<Option<Identity>, String> {
    match Identity::read(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Ok(stamp) if inspect(path).is_some_and(|v| v.id == id) => Ok(Some(stamp)),
        _ => Err(format!(
            "Application name conflict / 应用路径冲突: {}",
            path.display()
        )),
    }
}
pub fn wait_for_exit(running: impl FnMut() -> bool) -> bool {
    wait_until_stopped(running, Duration::from_secs(10))
}

fn wait_until_stopped(mut running: impl FnMut() -> bool, limit: Duration) -> bool {
    let start = Instant::now();
    while running() {
        let remaining = limit.saturating_sub(start.elapsed());
        if remaining.is_zero() {
            return false;
        }
        std::thread::sleep(remaining.min(Duration::from_millis(100)));
    }
    true
}
/// Only a complete inventory can authorize removal of shared data.
pub fn exclusive_owner(app: &Path, ids: &[String], home: &Path) -> bool {
    let mut roots = vec![
        home.join("Applications"),
        PathBuf::from("/Applications"),
        PathBuf::from("/System/Applications"),
    ];
    if !roots.iter().any(|root| app.starts_with(root))
        && let Some(parent) = app.parent()
    {
        roots.push(parent.to_owned())
    }
    sole_installation(app, ids, roots)
}
pub fn sole_installation(app: &Path, ids: &[String], roots: Vec<PathBuf>) -> bool {
    no_other_owner(app, ids, roots).unwrap_or(false)
}
fn no_other_owner(app: &Path, ids: &[String], roots: Vec<PathBuf>) -> io::Result<bool> {
    if ids.is_empty() {
        return Ok(false);
    }
    let mut budget = 100_000usize;
    let mut dirs = Vec::new();
    for root in roots {
        if root.try_exists()? {
            dirs.push(root)
        }
    }
    while let Some(dir) = dirs.pop() {
        if !dir.symlink_metadata()?.is_dir() {
            return Ok(false);
        }
        for entry in dir.read_dir()? {
            if budget == 0 {
                return Ok(false);
            }
            budget -= 1;
            let e = entry?;
            let p = e.path();
            let typ = e.file_type()?;
            if p == app {
                continue;
            }
            if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("app")) {
                let Some(info) = inspect(&p) else {
                    return Ok(false);
                };
                if ids.iter().any(|id| id.eq_ignore_ascii_case(&info.id)) {
                    return Ok(false);
                }
            } else if typ.is_dir() {
                dirs.push(p)
            } else if typ.is_symlink() && p.metadata()?.is_dir() {
                return Ok(false);
            }
        }
    }
    Ok(true)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exit_timeout_never_grants_permission() {
        assert!(!wait_until_stopped(|| true, Duration::ZERO));
        assert!(wait_until_stopped(|| false, Duration::ZERO));
        assert!(platform("universal", "255.0").is_err());
        assert!(platform("universal", "13.0.0.1").is_err());
    }
    #[test]
    fn mismatched_objects_and_shared_data_are_protected() {
        let d = crate::filesystem::Stage::new(&std::env::temp_dir()).unwrap();
        let a = d.path().join("A.app");
        let b = d.path().join("Vendor/Suite/B.app");
        let id = "org.sample.editor";
        assert!(destination(&a, id).unwrap().is_none());
        for p in [&a, &b] {
            fs::create_dir_all(p.join("Contents")).unwrap();
            assert!(destination(p, id).is_err());
            fs::write(p.join("Contents/Info.plist"),format!(r#"<plist version="1.0"><dict><key>CFBundleIdentifier</key><string>{id}</string></dict></plist>"#)).unwrap();
        }
        assert!(destination(&a, "org.other").is_err());
        assert!(destination(&a, id).unwrap().is_some());
        let check = || no_other_owner(&a, &[id.to_owned()], vec![d.path().to_owned()]).unwrap();
        assert!(!check());
        fs::remove_dir_all(&b).unwrap();
        assert!(check());
        std::os::unix::fs::symlink(&a, &b).unwrap();
        assert!(destination(&b, id).is_err());
        assert!(!check());
    }

    #[test]
    fn single_app_supports_one_wrapper_dir_and_rejects_symlinks() {
        let d = crate::filesystem::Stage::new(&std::env::temp_dir()).unwrap();
        let nested_root = d.path().join("nested");
        let wrapper = nested_root.join("WezTerm-macos-20240203");
        let nested_app = wrapper.join("WezTerm.app");
        fs::create_dir_all(&nested_app).unwrap();
        fs::create_dir_all(nested_root.join("__MACOSX")).unwrap();
        assert_eq!(single_app(&nested_root).unwrap(), nested_app);

        // Two wrapper dirs at top level are rejected as ambiguous
        fs::create_dir_all(nested_root.join("OtherDir")).unwrap();
        assert!(single_app(&nested_root).is_err());

        // Symlink wrapper dir is never followed
        let sym_root = d.path().join("sym");
        fs::create_dir_all(&sym_root).unwrap();
        std::os::unix::fs::symlink(&wrapper, sym_root.join("LinkedDir")).unwrap();
        assert!(single_app(&sym_root).is_err());
    }
}
