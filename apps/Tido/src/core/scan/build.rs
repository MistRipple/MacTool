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
    ("Library/Caches/JetBrains", ""),
    ("Library/Caches/flutter_engine", ""),
    ("Library/Caches/claude-cli-nodejs", ""),
    ("Library/Caches/typescript", ""),
    ("Library/Caches/node-gyp", ""),
    ("Library/Caches/deno", ""),
    ("Library/Caches/bun", ""),
    (".npm/_cacache", ""),
    (".bun/install/cache", ""),
    (".cargo/registry/cache", ""),
    (".cargo/registry/src", ""),
    (".gradle/caches", ""),
    (".ccache", ""),
    (".cache/pip", ""),
    (".cache/uv", ""),
    (".cache/yarn", ""),
    (".cache/go-build", ""),
    (".cache/pre-commit", ""),
    (".cache/bazel", ""),
    ("go/pkg/mod/cache/download", ""),
];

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

pub(super) fn in_cache(scope: &Scope, path: &Path) -> bool {
    path.strip_prefix(&scope.home)
        .is_ok_and(|rel| CACHES.iter().any(|(cache, _)| starts_with_ci(rel, cache)))
}

// Include marker metadata in the directory fingerprint. A missing, replaced or
// linked marker must never turn an old result into a valid deletion plan.
pub(super) fn evidence(scope: &Scope, dir: &Path) -> Option<(&'static str, Option<fs::Metadata>)> {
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
    let top = rel
        .components()
        .next()
        .and_then(|c| c.as_os_str().to_str())
        .unwrap_or_default();

    if matches!(name, ".git" | ".hg" | ".svn" | ".jj") {
        // Package manager caches (e.g. Xcode DerivedData/SourcePackages, Homebrew, CocoaPods),
        // SwiftPM checkouts/repositories and nested dependency trees routinely hold cloned VCS metadata.
        let nested_vcs_expected = !direct
            && (category == Kind::Package
                || matches!(kind, "node_modules" | "Pods")
                || (kind == ".build" && matches!(top, "checkouts" | "repositories")));
        if !nested_vcs_expected {
            return true;
        }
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
