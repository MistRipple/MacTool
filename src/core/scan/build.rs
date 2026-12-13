//! Build products need affirmative project evidence, checked again before Trash.
use super::*;
use std::ffi::OsStr;

pub(super) const CACHES: &[&str] = &[
    "Library/Developer/Xcode/DerivedData",
    "Library/Caches/Homebrew",
    "Library/Caches/pip",
    "Library/Caches/Yarn",
    "Library/Caches/go-build",
    "Library/Caches/uv",
    "Library/Caches/CocoaPods",
    ".npm/_cacache",
    ".cargo/registry/cache",
    ".gradle/caches",
    ".cache/pip",
    "go/pkg/mod/cache/download",
];

pub(super) fn in_cache(scope: &Scope, path: &Path) -> bool {
    path.strip_prefix(&scope.home)
        .is_ok_and(|rel| CACHES.iter().any(|cache| rel.starts_with(cache)))
}

// Include marker metadata in the directory fingerprint. A missing, replaced or
// linked marker must never turn an old result into a valid deletion plan.
pub(super) fn evidence(scope: &Scope, dir: &Path) -> Option<(&'static str, Option<fs::Metadata>)> {
    let markers: &[&str] = match dir.file_name()?.to_str()? {
        "target" => &["Cargo.toml"],
        "node_modules" | ".next" => &["package.json"],
        "build" => &["build.gradle.kts", "build.gradle"],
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
        let path = project.join(name);
        if scope.excluded(&path) {
            return None;
        }
        let meta = path.symlink_metadata().ok()?;
        (meta.is_file() && !cloud(&meta) && exact(&path)).then_some((name, Some(meta)))
    })
}

pub(super) fn suspicious(category: Kind, root: &Path, child: &Path, meta: &fs::Metadata) -> bool {
    let Some(name) = child.file_name().and_then(OsStr::to_str) else {
        return true;
    };
    if matches!(name, ".git" | ".hg" | ".svn" | ".jj") {
        return true;
    }
    let direct = child.parent() == Some(root);
    let kind = root.file_name().and_then(OsStr::to_str).unwrap_or_default();
    if direct && meta.is_dir() {
        let recognized = match kind {
            "target" => {
                matches!(
                    name,
                    "debug"
                        | "release"
                        | "doc"
                        | "package"
                        | "tmp"
                        | "criterion"
                        | "llvm-cov-target"
                        | "nextest"
                        | "generated"
                        | "debug-assertions"
                ) || name.starts_with("aarch64-")
                    || name.starts_with("x86_64-")
                    || name.starts_with("wasm32-")
            }
            "build" => matches!(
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
            ),
            _ => true,
        };
        if !recognized {
            return true;
        }
    }
    if kind == "__pycache__" {
        return !direct
            || !meta.is_file()
            || !matches!(
                child.extension().and_then(OsStr::to_str),
                Some("pyc" | "pyo")
            );
    }
    // Dependency trees routinely contain their own manifests and source files.
    // A project at the root of the candidate itself is a different situation.
    if matches!(
        name,
        "Cargo.toml" | "pyproject.toml" | "go.mod" | "build.gradle" | "build.gradle.kts"
    ) && (direct || !matches!(kind, "node_modules" | ".next"))
    {
        return true;
    }
    if (direct || matches!(kind, "target" | "build"))
        && (matches!(name, "src" | "Sources" | "package-lock.json")
            || (name == "package.json" && kind != ".next"))
    {
        return true;
    }
    if meta.is_dir() && package(child) {
        // Xcode and Rust outputs commonly contain complete app bundles.
        return direct
            || !matches!(
                child.extension().and_then(OsStr::to_str),
                Some("app" | "framework" | "bundle" | "xpc" | "appex")
            );
    }
    if !meta.is_file() {
        return false;
    }
    let ext = child
        .extension()
        .and_then(OsStr::to_str)
        .unwrap_or_default()
        .to_ascii_lowercase();
    // Nested dependency and compiler caches commonly ship documentation
    // and SQLite indexes. Direct personal files still lock the candidate.
    if !direct && (category == Kind::Package || matches!(kind, "node_modules" | ".next")) {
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
    ) || ((direct || matches!(kind, "target" | "build"))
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
