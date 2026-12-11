use super::*;
use crate::platform::output::{RecordingFile, RecordingOutput};
use objc2_app_kit::NSPasteboardTypeFileURL;
use objc2_foundation::NSURL;
use std::io::Write;

#[test]
fn private_file_url_remains_readable_after_the_publisher_exits() {
    const FIXTURE: &str = "CAPO_TEST_FILE_URL_DIRECTORY";
    if let Some(root) = std::env::var_os(FIXTURE).map(PathBuf::from) {
        let output = RecordingOutput::with_recovery_directory(
            root.join("visible/Capo Clip.mp4"),
            root.join("private"),
        )
        .unwrap();
        output
            .open_media(true)
            .unwrap()
            .write_all(b"synthetic file")
            .unwrap();
        let RecordingFile::Draft(draft) = output.finish() else {
            panic!("expected a draft");
        };
        let board = NSPasteboard::pasteboardWithUniqueName();
        let share = draft.prepare_share().unwrap();
        share.publish(|path| write_file_url(&board, path)).unwrap();
        drop(draft);
        fs::write(root.join("generation"), board.changeCount().to_string()).unwrap();
        fs::write(root.join("pasteboard-name"), board.name().to_string()).unwrap();
        return;
    }

    let fixture = StagedOutput::new(std::env::temp_dir().join("file-url-process-test")).unwrap();
    let root = fixture.path();
    fs::create_dir(root).unwrap();
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "platform::pasteboard::recording_url_tests::private_file_url_remains_readable_after_the_publisher_exits"])
        .env(FIXTURE, root).output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let name = fs::read_to_string(root.join("pasteboard-name")).unwrap();
    let board = NSPasteboard::pasteboardWithName(&NSString::from_str(&name));
    assert_eq!(
        board.changeCount().to_string(),
        fs::read_to_string(root.join("generation")).unwrap()
    );
    let url_text = unsafe { board.stringForType(NSPasteboardTypeFileURL) }.unwrap();
    let path = NSURL::URLWithString(&url_text)
        .unwrap()
        .to_file_path()
        .unwrap();
    assert!(
        path.canonicalize()
            .unwrap()
            .starts_with(root.join("private/shares").canonicalize().unwrap())
    );
    assert_eq!(fs::read(path).unwrap(), b"synthetic file");
    assert!(!root.join("visible").exists());
    unsafe {
        let _: () = msg_send![&*board, releaseGlobally];
    }
    fs::remove_dir_all(root).unwrap();
}
