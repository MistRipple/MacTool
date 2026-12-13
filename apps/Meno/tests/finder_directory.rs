use std::{env, fs, path::Path, process::Command};

#[test]
fn finder_menu_and_action_select_the_expected_directory() {
    let temp_root = env::temp_dir().canonicalize().unwrap();
    let fixture = temp_root.join(format!("meno-finder-directory-{}", std::process::id()));
    fs::create_dir(&fixture).unwrap();
    let executable = fixture.join("check-menu");
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/finder_directory.m");
    let compiled = Command::new("xcrun")
        .args(["clang", "-fobjc-arc"])
        .arg(source)
        .args(["-framework", "FinderSync", "-framework", "AppKit"])
        .args([
            "-framework",
            "Foundation",
            "-framework",
            "UniformTypeIdentifiers",
        ])
        .arg("-o")
        .arg(&executable)
        .status()
        .expect("invoke the Objective-C compiler");
    let passed = compiled.success()
        && Command::new(executable)
            .arg(&fixture)
            .status()
            .expect("run the Finder menu test")
            .success();
    assert_eq!(fixture.canonicalize().unwrap(), fixture);
    fs::remove_dir_all(&fixture).unwrap();
    assert!(passed, "Finder directory regression test failed");
}
