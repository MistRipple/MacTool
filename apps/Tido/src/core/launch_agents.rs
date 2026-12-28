//! Read only user LaunchAgents. A job may depend on a project even while it is idle.
//! Keep path fields only. Never execute or display arguments from a plist.
use super::{
    Hold, Lang, Progress, Stamp, exact, protection_key,
    scan::{self, Scope},
};
use objc2::runtime::AnyObject;
use objc2_core_foundation::{CFBoolean, CFGetTypeID, CFType, ConcreteType};
use objc2_foundation::{
    NSArray, NSData, NSDictionary, NSNumber, NSPropertyListMutabilityOptions,
    NSPropertyListSerialization, NSString,
};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{ErrorKind, Read},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

const MAX_PLIST: u64 = 256 * 1024;
const MAX_TOTAL: u64 = 4 * 1024 * 1024;
const MAX_ENTRIES: usize = 512;

// Only fully read local files with a parse error or a dynamic target may be
// reviewed. Bind the decision to the exact files, never to a global preference.
pub(super) type UnresolvedAgents = BTreeMap<PathBuf, (Stamp, [u8; 32])>;

#[derive(Clone, Copy)]
enum Block {
    Access,
    Protected,
    Limit,
    Unsupported,
}

#[derive(Default)]
pub(super) struct Inventory {
    blocked: Option<Block>,
    unresolved: UnresolvedAgents,
    pub programs: Vec<(PathBuf, PathBuf)>,
    references: std::collections::BTreeSet<PathBuf>,
}

fn field(dict: &NSDictionary, key: &str) -> Option<Option<String>> {
    match dict.objectForKey(&NSString::from_str(key)) {
        Some(val) => Some(Some(val.downcast::<NSString>().ok()?.to_string())),
        None => Some(None),
    }
}

fn boolean(value: &AnyObject) -> Option<bool> {
    let number = value.downcast_ref::<NSNumber>()?;
    // NSNumber and CFBoolean are toll-free bridged. Check the CoreFoundation
    // type ID so integer plist values do not pass as booleans.
    // SAFETY: NSNumber is toll-free bridged to CFNumber / CFBoolean, and the
    // retained NSDictionary value keeps this object alive for the check.
    let cf_type = unsafe { &*(number as *const NSNumber).cast::<CFType>() };
    (CFGetTypeID(Some(cf_type)) == CFBoolean::type_id())
        .then(|| cf_type.downcast_ref::<CFBoolean>().map(CFBoolean::value))?
}

fn boolean_map(dict: &NSDictionary, mut path_keys: Option<&mut Vec<String>>) -> Option<()> {
    if dict.count() > 1024 {
        return None;
    }
    let keys = dict.allKeys();
    for i in 0..keys.count() {
        let key = keys.objectAtIndex(i).downcast::<NSString>().ok()?;
        let value = dict.objectForKey(&key)?;
        boolean(&value)?;
        if let Some(paths) = path_keys.as_deref_mut() {
            paths.push(key.to_string());
        }
    }
    Some(())
}

fn dynamic_path(value: &str) -> bool {
    value.starts_with('~')
        || value.contains(['$', '`'])
        || Path::new(value)
            .components()
            .any(|c| c == std::path::Component::ParentDir)
}

// Interpreter options can run inline code or look up modules (including
// combined flags and versioned interpreters). Never evaluate their contents.
fn interpreter(program: &str) -> bool {
    let Some(exe) = Path::new(program).file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    matches!(
        exe.trim_end_matches(|c: char| c == '.' || c.is_ascii_digit()),
        "sh" | "bash"
            | "zsh"
            | "dash"
            | "ksh"
            | "fish"
            | "csh"
            | "tcsh"
            | "python"
            | "pypy"
            | "node"
            | "nodejs"
            | "ruby"
            | "perl"
            | "osascript"
    )
}

// A scheduled job may use a local alias to an output that hasn't been built
// yet. Resolve the existing prefix and keep the missing suffix for comparison.
fn local_alias(path: &Path, scope: &Scope) -> Option<PathBuf> {
    if !path.starts_with(&scope.home) || scope.blocked(path) {
        return None;
    }
    let mut base = path;
    for _ in 0..64 {
        match base.canonicalize() {
            Ok(real) if real != base => return Some(real.join(path.strip_prefix(base).ok()?)),
            Err(e) if e.kind() == ErrorKind::NotFound && base != scope.home => {
                base = base.parent()?;
            }
            _ => return None,
        }
    }
    None
}

// Custom environment keys can point at the project too. Discard non-path
// values and never retain or display the environment itself.
fn collect_environment(env: &NSDictionary, paths: &mut Vec<String>) -> Option<()> {
    if env.count() > 1024 {
        return None;
    }
    let values = env.allValues();
    for i in 0..values.count() {
        let value = values
            .objectAtIndex(i)
            .downcast::<NSString>()
            .ok()?
            .to_string();
        if value.starts_with("file://") {
            paths.push(value);
            continue;
        }
        if value.contains("://") && !value.starts_with('/') {
            continue;
        }
        for part in value.split(':') {
            if part.contains('/') || dynamic_path(part) {
                if paths.len() >= 8192 {
                    return None;
                }
                paths.push(part.to_owned());
            }
        }
    }
    Some(())
}

// launchd accepts one socket dictionary or an array per service name.
fn collect_sockets(sockets: &NSDictionary, paths: &mut Vec<String>) -> Option<()> {
    let mut remaining = 1024usize.checked_sub(sockets.count())?;
    let mut add = |socket: &NSDictionary| {
        if let Some(path) = field(socket, "SockPathName")? {
            paths.push(path);
        }
        Some(())
    };
    let services = sockets.allValues();
    for i in 0..services.count() {
        let service = services.objectAtIndex(i);
        if let Some(socket) = service.downcast_ref::<NSDictionary>() {
            add(socket)?;
        } else {
            let group = service.downcast::<NSArray>().ok()?;
            remaining = remaining.checked_sub(group.count())?;
            for j in 0..group.count() {
                let socket = group.objectAtIndex(j).downcast::<NSDictionary>().ok()?;
                add(&socket)?;
            }
        }
    }
    Some(())
}

fn read_plist(path: &Path, budget: &mut u64) -> Result<(Vec<u8>, Stamp), Block> {
    let m = path.symlink_metadata().map_err(|_| Block::Access)?;
    if !m.is_file() || scan::cloud(&m) || !exact(path) {
        return Err(Block::Access);
    }
    if m.len() > MAX_PLIST {
        return Err(Block::Limit);
    }
    *budget = budget.checked_sub(m.len()).ok_or(Block::Limit)?;
    let mut file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| Block::Access)?;
    let stamp = Stamp::new(&m);
    let unchanged = |m: std::io::Result<fs::Metadata>| m.is_ok_and(|m| Stamp::new(&m) == stamp);
    if !unchanged(file.metadata()) {
        return Err(Block::Access);
    }
    let mut bytes = Vec::new();
    file.by_ref()
        .take(m.len() + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Block::Access)?;
    if bytes.len() as u64 != m.len()
        || !unchanged(file.metadata())
        || !unchanged(path.symlink_metadata())
    {
        return Err(Block::Access);
    }
    Ok((bytes, stamp))
}

impl Inventory {
    pub fn read(scope: &Scope, prog: &Progress) -> Self {
        let mut out = Self::default();
        if let Err(reason) = out.collect(scope, prog) {
            out.blocked = Some(reason);
        }
        out
    }

    pub fn incomplete(&self) -> bool {
        self.blocked.is_some() || !self.unresolved.is_empty()
    }

    pub fn reviewable(&self) -> Option<&UnresolvedAgents> {
        (self.blocked.is_none() && !self.unresolved.is_empty()).then_some(&self.unresolved)
    }

    pub fn reason(&self, l: Lang) -> &'static str {
        match self.blocked {
            Some(Block::Access) => l.t("无法安全读取启动项目录或文件。请检查权限、符号链接和文件状态后重试。", "Could not read LaunchAgents safely. Check permissions, links and file availability, then retry."),
            Some(Block::Protected) => l.t("启动项位于受保护路径，无法核对引用。请先检查保护列表。", "A protected path prevents checking LaunchAgent references. Review protected paths first."),
            Some(Block::Limit) => l.t("启动项数量或大小超过检查上限，无法解锁。", "LaunchAgents exceed the scan limits. This item remains locked."),
            Some(Block::Unsupported) => l.t("启动项含有无法核对的配置字段，请检查配置后重试。", "A LaunchAgent has unsupported fields. Check its configuration and retry."),
            None => Hold::AgentsUnknown.reason(l),
        }
    }

    fn collect(&mut self, scope: &Scope, prog: &Progress) -> Result<(), Block> {
        let mut dir = scope.home.clone();
        let mut original = None;
        for name in ["Library", "LaunchAgents"] {
            dir.push(name);
            if prog.stop() {
                return Err(Block::Access);
            }
            if scope.excluded(&dir) {
                return Err(Block::Protected);
            }
            match dir.symlink_metadata() {
                Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
                Ok(m) if m.is_dir() && !scan::cloud(&m) && exact(&dir) => {
                    original = Some(Stamp::new(&m))
                }
                _ => return Err(Block::Access),
            }
        }
        let mut budget = MAX_TOTAL;
        let mut checked = Vec::new();
        for (idx, entry) in fs::read_dir(&dir).map_err(|_| Block::Access)?.enumerate() {
            if idx >= MAX_ENTRIES {
                return Err(Block::Limit);
            }
            if prog.stop() {
                return Err(Block::Access);
            }
            let path = entry.map_err(|_| Block::Access)?.path();
            if !path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("plist"))
            {
                continue;
            }
            if scope.blocked(&path) {
                self.blocked = Some(Block::Protected);
                continue;
            }
            let (bytes, stamp) = match read_plist(&path, &mut budget) {
                Ok(pair) => pair,
                Err(reason) => {
                    self.blocked = Some(reason);
                    continue;
                }
            };
            checked.push((path.clone(), stamp.clone()));
            objc2::rc::autoreleasepool(|_| {
                let obj = unsafe {
                    NSPropertyListSerialization::propertyListWithData_options_format_error(
                        &NSData::with_bytes(&bytes),
                        NSPropertyListMutabilityOptions::Immutable,
                        std::ptr::null_mut(),
                    )
                };
                let unresolved = match obj {
                    Ok(obj) => match obj.downcast::<NSDictionary>() {
                        Ok(dict) => self.record(&path, &dict, scope, prog),
                        Err(_) => Some(true),
                    },
                    Err(e)
                        if e.code() == 3840
                            && &*e.domain() == unsafe { objc2_foundation::NSCocoaErrorDomain } =>
                    {
                        Some(true)
                    }
                    Err(_) => None,
                };
                match unresolved {
                    Some(true) => {
                        self.unresolved
                            .insert(path, (stamp, Sha256::digest(&bytes).into()));
                    }
                    Some(false) => (),
                    None => self.blocked = Some(Block::Unsupported),
                }
            });
        }
        // In-place changes do not update the directory stamp. Revalidate all
        // earlier entries after reading the last one, as well as the directory.
        for (path, stamp) in checked {
            if prog.stop()
                || Stamp::new(&path.symlink_metadata().map_err(|_| Block::Access)?) != stamp
            {
                return Err(Block::Access);
            }
        }
        if prog.stop()
            || Some(Stamp::new(
                &dir.symlink_metadata().map_err(|_| Block::Access)?,
            )) != original
        {
            return Err(Block::Access);
        }
        Ok(())
    }

    // Return whether this job also has a dynamic target. Always collect its
    // static references: an explicit dependency takes precedence over review.
    fn record(
        &mut self,
        path: &Path,
        dict: &NSDictionary,
        scope: &Scope,
        prog: &Progress,
    ) -> Option<bool> {
        // Empty dictionaries and metadata-only placeholders have no executable.
        // Other path fields remain relevant even when Program is absent.
        let mut program = field(dict, "Program")?.filter(|p| !p.is_empty());
        let cwd = field(dict, "WorkingDirectory")?;
        let mut paths = Vec::new();
        let mut dynamic = false;
        let globbing = if let Some(value) = dict.objectForKey(&NSString::from_str("EnableGlobbing"))
        {
            boolean(&value)?
        } else {
            false
        };
        dynamic |= globbing;
        if let Some(bundle) = field(dict, "BundleProgram")?.filter(|p| !p.is_empty()) {
            // A bundle-relative executable cannot be resolved from a plist alone.
            dynamic |= !Path::new(&bundle).is_absolute();
            paths.push(bundle);
        }
        if let Some(sockets) = dict.objectForKey(&NSString::from_str("Sockets")) {
            let sockets = sockets.downcast::<NSDictionary>().ok()?;
            collect_sockets(&sockets, &mut paths)?;
        }
        if let Some(keep) = dict.objectForKey(&NSString::from_str("KeepAlive")) {
            if let Some(keep) = keep.downcast_ref::<NSDictionary>() {
                if keep.count() > 1024 {
                    return None;
                }
                let keys = keep.allKeys();
                for i in 0..keys.count() {
                    let key = keys.objectAtIndex(i).downcast::<NSString>().ok()?;
                    let value = keep.objectForKey(&key)?;
                    match key.to_string().as_str() {
                        "PathState" => {
                            let state = value.downcast::<NSDictionary>().ok()?;
                            boolean_map(&state, Some(&mut paths))?;
                        }
                        "OtherJobEnabled" => {
                            let jobs = value.downcast::<NSDictionary>().ok()?;
                            boolean_map(&jobs, None)?;
                        }
                        "AfterInitialDemand" | "SuccessfulExit" | "NetworkState" | "Crashed" => {
                            boolean(&value)?;
                        }
                        _ => return None,
                    }
                }
            } else if boolean(&keep).is_none() {
                // launchd accepts KeepAlive as a boolean or a condition map.
                // An integer or string can change how the job is interpreted.
                return None;
            }
        }
        if let Some(p) = &program {
            paths.push(p.clone());
        }
        if let Some(p) = &cwd {
            paths.push(p.clone());
        }
        for key in [
            "RootDirectory",
            "StandardInPath",
            "StandardOutPath",
            "StandardErrorPath",
        ] {
            if let Some(p) = field(dict, key)? {
                paths.push(p);
            }
        }
        for key in ["ProgramArguments", "WatchPaths", "QueueDirectories"] {
            let Some(args) = dict.objectForKey(&NSString::from_str(key)) else {
                continue;
            };
            let args = args.downcast::<NSArray>().ok()?;
            if args.count() > 1024 {
                return None;
            }
            for i in 0..args.count() {
                let arg = args
                    .objectAtIndex(i)
                    .downcast::<NSString>()
                    .ok()?
                    .to_string();
                if key != "ProgramArguments" {
                    paths.push(arg);
                    continue;
                }
                if i == 0 && program.is_none() && !arg.is_empty() {
                    program = Some(arg.clone());
                }
                if arg.starts_with('-') {
                    // An explicit script path doesn't require command evaluation.
                    let script_path = arg.starts_with("--script=/") || arg.starts_with("--file=/");
                    dynamic |=
                        arg != "--" && !script_path && program.as_deref().is_some_and(interpreter);
                    if let Some((_, value)) = arg.split_once('=') {
                        paths.push(value.to_owned());
                    } else if let Some(slash) = arg.find('/') {
                        dynamic = true;
                        paths.push(arg[slash..].to_owned());
                    }
                } else {
                    // Interpreter positional arguments may name scripts whose
                    // behavior cannot be inferred from their path alone.
                    dynamic |= i != 0 && program.as_deref().is_some_and(interpreter);
                    paths.push(arg);
                }
            }
        }
        if let Some(env) = dict.objectForKey(&NSString::from_str("EnvironmentVariables")) {
            let env = env.downcast::<NSDictionary>().ok()?;
            collect_environment(&env, &mut paths)?;
        }
        if let Some(program) = program.map(PathBuf::from) {
            // launchd and env can search PATH. Never run commands or infer that
            // the program is missing just because we cannot resolve its name.
            dynamic |= !program.is_absolute() || program.file_name().is_some_and(|p| p == "env");
            if program.is_absolute() && !dynamic_path(program.to_str()?) {
                self.programs.push((path.to_owned(), program));
            }
        }
        let cwd = cwd.as_deref().map(Path::new).filter(|p| p.is_absolute());
        for value in paths {
            if value.is_empty() {
                continue;
            }
            let joined;
            dynamic |= dynamic_path(&value);
            // Recognize common literal home prefixes without evaluating a shell
            // or consulting the process environment. Keep the dynamic warning.
            let local = ["~/", "$HOME/", "${HOME}/"]
                .into_iter()
                .find_map(|prefix| value.strip_prefix(prefix))
                .map(|suffix| scope.home.join(suffix.trim_start_matches('/')));
            let p = if let Some(path) = local.as_deref() {
                path
            } else if let Some(uri) = value.strip_prefix("file://") {
                dynamic |= !uri.starts_with('/') || uri.contains('%');
                Path::new(uri)
            } else {
                Path::new(&value)
            };
            // Interpret an explicit working directory without running a shell,
            // expanding variables or searching PATH for a program name.
            let p = if p.is_absolute() {
                p
            } else if let Some(base) = cwd
                && value.len() + base.as_os_str().len() < 4096
            {
                joined = base.join(p);
                &joined
            } else {
                dynamic |= value.contains('/') && !value.contains("://");
                continue;
            };
            if prog.stop() || self.references.len() >= 8192 {
                return None;
            }
            // Preserve the lexical path (including a symlink itself), and when a
            // local alias resolves, also protect its physical destination.
            if let Some(real) = local_alias(p, scope) {
                self.references.insert(protection_key(&real));
                if self.references.len() >= 8192 {
                    return None;
                }
            }
            self.references.insert(protection_key(p));
        }
        Some(dynamic)
    }

    pub fn hold(&self, path: &Path, project: Option<&Path>, scope: &Scope) -> Option<Hold> {
        let prefix = project.filter(|p| *p != scope.home && p.parent().is_some());
        // PathBuf sorts by component, so an exact match or its first descendant
        // is the first entry at or after this key. Avoid a full scan per row.
        let prefix = protection_key(prefix.unwrap_or(path));
        if self
            .references
            .range(prefix.clone()..)
            .next()
            .is_some_and(|p| p.starts_with(&prefix))
        {
            Some(Hold::LaunchAgent)
        } else if self.incomplete() && project.is_some() {
            // An unreadable job locks build products, without disabling all
            // unrelated file cleanup or the removal of a broken plist itself.
            Some(Hold::AgentsUnknown)
        } else {
            None
        }
    }
}
