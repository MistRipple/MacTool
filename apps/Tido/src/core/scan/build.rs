//! Build products need affirmative project evidence, checked again before Trash.
use super::*;
use std::ffi::OsStr;

pub(super) const CACHES: &[(&str, &str)] = &[
    ("Library/Developer/Xcode/DerivedData", "com.apple.dt.Xcode"),
    (
        "Library/Developer/CoreSimulator/Caches",
        "com.apple.dt.Xcode",
    ),
    ("Library/Caches/Homebrew", ""),
    ("Library/Caches/cargo-build", ""),
    ("Library/Caches/ccache", ""),
    ("Library/Caches/pip", ""),
    ("Library/Caches/Yarn", ""),
    ("Library/Caches/pnpm", ""),
    ("Library/Caches/go-build", ""),
    ("Library/Caches/uv", ""),
    ("Library/Caches/CocoaPods", ""),
    ("Library/Caches/org.swift.swiftpm", ""),
    ("Library/Caches/ms-playwright", ""),
    ("Library/Caches/Cypress", ""),
    ("Library/Caches/puppeteer", ""),
    ("Library/Caches/flutter_engine", ""),
    ("Library/Caches/claude-cli-nodejs", ""),
    ("Library/Caches/com.apple.dt.Xcode", "com.apple.dt.Xcode"),
    ("Library/Caches/org.carthage.CarthageKit", ""),
    // Poetry's `virtualenvs` child contains live interpreters used by projects.
    // Scan only the two rebuildable download/artifact stores.
    ("Library/Caches/pypoetry/artifacts", ""),
    ("Library/Caches/pypoetry/cache", ""),
    ("Library/Caches/pdm", ""),
    ("Library/Caches/pipenv", ""),
    ("Library/Caches/typescript", ""),
    ("Library/Caches/node-gyp", ""),
    ("Library/Caches/deno", ""),
    ("Library/Caches/bun", ""),
    (".npm/_cacache", ""),
    (".bun/install/cache", ""),
    (".cargo/registry/cache", ""),
    (".cargo/registry/src", ""),
    (".gradle/caches", ""),
    (".gradle/wrapper/dists", ""),
    (".ccache", ""),
    (".cache/pip", ""),
    (".cache/uv", ""),
    (".cache/yarn", ""),
    (".cache/go-build", ""),
    (".cache/pre-commit", ""),
    (".cache/bazel", ""),
    (".cache/ruff", ""),
    (".cache/mypy", ""),
    (".cache/jest", ""),
    (".cache/turbo", ""),
    (".cache/vite", ""),
    (".cache/esbuild", ""),
    (".cache/ms-playwright", ""),
    ("go/pkg/mod/cache/download", ""),
];

// These roots are deliberately absent from `CACHES`, but generic project walks
// must still prune them. JetBrains stores indexes and local state alongside
// caches, while Poetry's virtualenvs are active environments used by projects.
const PRUNED_CACHE_ROOTS: &[&str] = &["Library/Caches/JetBrains", "Library/Caches/pypoetry"];

pub(super) fn is_dot_build_dir_name(name: &[u8]) -> bool {
    matches!(
        name,
        b".next"
            | b".build"
            | b".nuxt"
            | b".svelte-kit"
            | b".astro"
            | b".turbo"
            | b".parcel-cache"
            | b".angular"
            | b".pytest_cache"
            | b".mypy_cache"
            | b".ruff_cache"
            | b".gradle"
    )
}

pub(super) fn is_build_dir_name(name: &[u8]) -> bool {
    matches!(
        name,
        b"target" | b"node_modules" | b"build" | b"__pycache__" | b"Pods"
    ) || is_dot_build_dir_name(name)
}

pub(in crate::core) fn is_derived_data(scope: &Scope, path: &Path) -> bool {
    path.strip_prefix(&scope.home)
        .is_ok_and(|rel| starts_with_ci(rel, "Library/Developer/Xcode/DerivedData"))
}

/// Xcode outputs appear in the developer cache category but have the same
/// activity, project usage and LaunchAgent protections as other build products.
pub(in crate::core) fn is_build_output(kind: Kind, path: &Path, scope: &Scope) -> bool {
    kind == Kind::Build || (kind == Kind::Package && is_derived_data(scope, path))
}

pub(super) fn in_cache(scope: &Scope, path: &Path) -> bool {
    path.strip_prefix(&scope.home).is_ok_and(|rel| {
        CACHES.iter().any(|(cache, _)| starts_with_ci(rel, cache))
            || PRUNED_CACHE_ROOTS
                .iter()
                .any(|cache| starts_with_ci(rel, cache))
    })
}

// Dependency worktrees may contain uncommitted edits. Only offer real compiler
// output directories alongside them. Symlink aliases such as debug are skipped.
pub(super) const SWIFT_OUTPUTS: &[&str] = &[
    "arm64-apple-macosx",
    "x86_64-apple-macosx",
    "aarch64-unknown-linux-gnu",
    "x86_64-unknown-linux-gnu",
    "out",
    "debug",
    "release",
];

pub(super) fn swift_has_dependencies(scope: &Scope, root: &Path) -> bool {
    ["checkouts", "repositories", "artifacts", "workspace-state.json", "index-build"]
        .iter().any(|name| {
            let path = root.join(name);
            scope.excluded(&path) || !matches!(path.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
        })
}

fn swift_scratch(output: &Path) -> Option<&Path> {
    if !SWIFT_OUTPUTS.contains(&output.file_name()?.to_str()?) {
        return None;
    }
    let parent = output.parent()?;
    let scratch = if parent.ends_with("index-build") {
        parent.parent()?
    } else {
        parent
    };
    scratch.ends_with(".build").then_some(scratch)
}

/// The file views may enter a build tree below its root (including when the
/// user selected a subdirectory). Use the outer output, e.g. Cargo's target
/// rather than target/debug/build. A name alone can only add protection.
pub(in crate::core) fn project_for_item<'a>(
    kind: Kind,
    path: &'a Path,
    scope: &Scope,
) -> Option<&'a Path> {
    if is_build_output(kind, path, scope) {
        return swift_scratch(path).unwrap_or(path).parent();
    }
    if !matches!(
        kind,
        Kind::Large | Kind::Installer | Kind::Original | Kind::Copy
    ) {
        return None;
    }
    path.parent()?
        .ancestors()
        .take_while(|dir| *dir != scope.home)
        .filter(|dir| {
            dir.file_name()
                .is_some_and(|name| is_build_dir_name(name.as_bytes()))
        })
        .filter_map(Path::parent)
        .filter(|project| user_path_within(scope, project, project))
        .last()
}

pub(super) fn vcs_marker(name: &OsStr) -> bool {
    [".git", ".hg", ".svn", ".jj"]
        .iter()
        .any(|marker| name.eq_ignore_ascii_case(marker))
}

// Include marker metadata in the directory fingerprint. A missing, replaced or
// linked marker must never turn an old result into a valid deletion plan.
pub(super) fn evidence(scope: &Scope, dir: &Path) -> Option<(&'static str, Option<fs::Metadata>)> {
    if let Some(scratch) = swift_scratch(dir) {
        return evidence(scope, scratch);
    }
    let markers: &[&str] = match dir.file_name()?.to_str()? {
        "target" => &["Cargo.toml"],
        "node_modules" | ".next" | ".nuxt" | ".svelte-kit" | ".astro" | ".turbo"
        | ".parcel-cache" | ".angular" => &["package.json"],
        "build" => &["build.gradle.kts", "build.gradle"],
        ".gradle" => &[
            "build.gradle.kts",
            "build.gradle",
            "settings.gradle.kts",
            "settings.gradle",
        ],
        ".build" => &["Package.swift"],
        "Pods" => &["Podfile"],
        ".pytest_cache" | ".mypy_cache" | ".ruff_cache" => &[
            "pyproject.toml",
            "setup.py",
            "setup.cfg",
            "pytest.ini",
            "tox.ini",
            "requirements.txt",
        ],
        "__pycache__" => &[],
        _ => return None,
    };
    let project = dir.parent()?;
    if !user_path(scope, project) || in_cache(scope, dir) {
        return None;
    }
    if dir.file_name().is_some_and(|name| name == "node_modules")
        && !["bun.lock", "bun.lockb"].iter().any(|name| {
            let p = project.join(name);
            !scope.excluded(&p) && p.symlink_metadata().is_ok_and(|m| m.is_file())
        })
        && !NODE_RECORDS.iter().any(|(lock, record)| {
            [project.join(lock), dir.join(record)]
                .iter()
                .any(|p| !scope.excluded(p) && p.symlink_metadata().is_ok_and(|m| m.is_file()))
        })
    {
        return None;
    }
    if markers.is_empty() {
        return Some(("__pycache__", None));
    }
    markers.iter().find_map(|&name| {
        let path = resolve_or_raw(project, Path::new(name));
        if scope.excluded(&path) {
            return None;
        }
        let meta = path.symlink_metadata().ok()?;
        (meta.is_file() && !cloud(&meta) && exact(&path)).then_some((name, Some(meta)))
    })
}

// A lock alone does not prove this particular tree was installed. Keep partial
// evidence visible for review, including Bun projects with no supported record.
const NODE_RECORDS: &[(&str, &str)] = &[
    ("package-lock.json", ".package-lock.json"),
    ("npm-shrinkwrap.json", ".package-lock.json"),
    ("pnpm-lock.yaml", ".modules.yaml"),
    ("yarn.lock", ".yarn-integrity"),
    ("yarn.lock", ".yarn-state.yml"),
];

pub(super) struct NodeInstall {
    pub lock: PathBuf,
    pub lock_meta: fs::Metadata,
    pub record: PathBuf,
    pub record_meta: fs::Metadata,
}

pub(super) fn node_install(scope: &Scope, dir: &Path) -> Option<NodeInstall> {
    use std::os::unix::fs::OpenOptionsExt;
    let project = dir.parent()?;
    let readable = |p: &Path| {
        if scope.excluded(p) {
            return None;
        }
        let meta = p.symlink_metadata().ok()?;
        if !meta.is_file() || cloud(&meta) || !exact(p) {
            return None;
        }
        let file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(p)
            .ok()?;
        (Stamp::new(&file.metadata().ok()?) == Stamp::new(&meta)).then_some(meta)
    };
    readable(&project.join("package.json"))?;
    NODE_RECORDS.iter().find_map(|(lock, record)| {
        let lock = project.join(lock);
        let record = dir.join(record);
        Some(NodeInstall {
            lock_meta: readable(&lock)?,
            record_meta: readable(&record)?,
            lock,
            record,
        })
    })
}

/// Only ignore writes to the tool caches directly inside node_modules. Other
/// checks, including nested repositories, still inspect these directories.
pub(super) fn node_tool_cache(root: &Path, path: &Path) -> bool {
    path.strip_prefix(root).is_ok_and(|rel| {
        [".cache", ".vite", ".vite-temp", ".vitest-cache"]
            .iter()
            .any(|dir| rel.starts_with(dir) && rel != Path::new(dir))
    })
}

fn recognized_target_dir(name: &str) -> bool {
    matches!(
        name,
        "debug"
            | "release"
            | "doc"
            | "package"
            | "tmp"
            | "criterion"
            | "llvm-cov-target"
            | "llvm-cov"
            | "nextest"
            | "generated"
            | "debug-assertions"
            | "rust-analyzer"
            | "rls"
            | "miri"
            | "wheels"
            | "tarpaulin"
            | "dist"
            | "profiling"
            | "bench"
            | "clippy"
            | "universal-apple-darwin"
    ) || name.starts_with("flycheck")
        || name.starts_with("aarch64-")
        || name.starts_with("x86_64-")
        || name.starts_with("wasm32-")
        || name.starts_with("arm-")
        || name.starts_with("armv7-")
        || name.starts_with("i686-")
        || name.starts_with("thumbv")
        || name.starts_with("riscv")
        || name.starts_with("powerpc")
        || name.starts_with("s390x-")
}

fn recognized_gradle_dir(name: &str) -> bool {
    matches!(
        name,
        "classes"
            | "generated"
            | "intermediates"
            | "libs"
            | "reports"
            | "resources"
            | "outputs"
            | "test-results"
            | "tmp"
            | "kotlin"
            | "distributions"
            | "docs"
            | "kotlinToolingMetadata"
            | "install"
            | "scripts"
            | "ksp"
            | "kapt"
            | "cmake"
            | "cxx"
            | "ndk"
            | "shared"
            | "checkstyle"
            | "jacoco"
    )
}

fn recognized_swift_build_dir(name: &str) -> bool {
    matches!(
        name,
        "debug"
            | "release"
            | "checkouts"
            | "repositories"
            | "artifacts"
            | "plugins"
            | "index-build"
            | "apple"
            | "workspace"
    ) || name.starts_with("arm64-")
        || name.starts_with("aarch64-")
        || name.starts_with("x86_64-")
}

/// True when `rel` (relative to `root`) lies inside a known tool-generated subtree
/// where Cargo/Gradle/SwiftPM routinely emit `.rs`, `.c`, `.java`, `.kt`, `.txt` or manifests.
fn in_generated_subtree(kind: &str, rel: &Path) -> bool {
    let mut comps = rel.components().filter_map(|c| c.as_os_str().to_str());
    let Some(top) = comps.next() else {
        return false;
    };
    match kind {
        "target" => {
            matches!(
                top,
                "doc" | "package" | "tmp" | "criterion" | "nextest" | "rust-analyzer" | "rls"
            ) || top.starts_with("flycheck")
                || comps.any(|c| matches!(c, "build" | "doc" | "deps" | "incremental"))
        }
        "build" => matches!(
            top,
            "generated"
                | "ksp"
                | "kapt"
                | "reports"
                | "tmp"
                | "scripts"
                | "distributions"
                | "install"
                | "intermediates"
                | "outputs"
                | "test-results"
                | "docs"
                | "cxx"
                | "cmake"
        ),
        ".build" => recognized_swift_build_dir(top),
        _ => false,
    }
}

pub(super) fn suspicious(
    category: Kind,
    root: &Path,
    child: &Path,
    is_dir: bool,
    is_file: bool,
) -> bool {
    let Some(name) = child.file_name().and_then(OsStr::to_str) else {
        return true;
    };
    let Ok(rel) = child.strip_prefix(root) else {
        return true;
    };
    let direct = child.parent() == Some(root);
    let kind = root.file_name().and_then(OsStr::to_str).unwrap_or_default();
    // A nested repo can contain local changes even under dependency caches.
    if vcs_marker(OsStr::new(name))
        || name
            .as_bytes()
            .last_chunk::<13>()
            .is_some_and(|suffix| suffix.eq_ignore_ascii_case(b"-keypair.json"))
        || (category == Kind::Package && name.eq_ignore_ascii_case("SourcePackages"))
        || (kind == ".build"
            && direct
            && matches!(
                name,
                "checkouts" | "repositories" | "artifacts" | "workspace-state.json" | "index-build"
            ))
    {
        return true;
    }
    if direct && is_dir {
        let recognized = match kind {
            "target" => recognized_target_dir(name),
            "build" => recognized_gradle_dir(name),
            ".build" => recognized_swift_build_dir(name),
            _ => true,
        };
        if !recognized {
            return true;
        }
    }
    if kind == "__pycache__" {
        return !direct
            || !is_file
            || !matches!(
                child.extension().and_then(OsStr::to_str),
                Some("pyc" | "pyo")
            );
    }

    let is_dep_or_framework_cache = matches!(
        kind,
        "node_modules"
            | "Pods"
            | ".next"
            | ".nuxt"
            | ".svelte-kit"
            | ".astro"
            | ".turbo"
            | ".parcel-cache"
            | ".angular"
            | ".pytest_cache"
            | ".mypy_cache"
            | ".ruff_cache"
            | ".gradle"
            | ".build"
    );
    let generated = !direct && in_generated_subtree(kind, rel);
    // Dependency trees and package caches routinely contain their own manifests and source files.
    // A project placed directly at the root of the candidate is a different situation.
    if matches!(
        name,
        "Cargo.toml"
            | "pyproject.toml"
            | "go.mod"
            | "pom.xml"
            | "build.gradle"
            | "build.gradle.kts"
            | "Package.swift"
    ) && (direct || (category != Kind::Package && !is_dep_or_framework_cache && !generated))
    {
        return true;
    }
    if (direct || (matches!(kind, "target" | "build") && !generated))
        && (matches!(name, "src" | "Sources" | "package-lock.json")
            || (name == "package.json"
                && !matches!(
                    kind,
                    ".next" | ".nuxt" | ".svelte-kit" | ".astro" | ".turbo" | ".angular"
                )))
    {
        return true;
    }
    if is_dir && package(child) {
        // Xcode, SwiftPM and Rust outputs commonly contain complete app/framework bundles.
        return direct
            || !matches!(
                child.extension().and_then(OsStr::to_str),
                Some("app" | "framework" | "bundle" | "xpc" | "appex")
            );
    }
    if !is_file {
        return false;
    }
    let ext = child
        .extension()
        .and_then(OsStr::to_str)
        .unwrap_or_default()
        .to_ascii_lowercase();
    // Nested dependency and compiler caches commonly ship documentation
    // and SQLite indexes. Direct personal files still lock the candidate.
    if !direct && (category == Kind::Package || is_dep_or_framework_cache) {
        return matches!(
            ext.as_str(),
            "kdbx" | "pages" | "numbers" | "docx" | "pptx" | "xlsx"
        );
    }
    matches!(
        ext.as_str(),
        "pages"
            | "numbers"
            | "key"
            | "doc"
            | "docx"
            | "xlsx"
            | "pptx"
            | "pdf"
            | "sqlite"
            | "sqlite3"
            | "kdbx"
            | "pem"
    ) || ((direct || (matches!(kind, "target" | "build") && !generated))
        && matches!(
            ext.as_str(),
            "rs" | "py"
                | "c"
                | "cpp"
                | "java"
                | "go"
                | "swift"
                | "kt"
                | "txt"
                | "md"
                | "ts"
                | "tsx"
                | "jsx"
                | "rb"
                | "sh"
        ))
}
