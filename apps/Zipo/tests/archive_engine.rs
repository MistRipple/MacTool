use std::fs;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::time::{SystemTime, UNIX_EPOCH};

use zipo::core::archive::{
    compress_archive, extract_archive, extract_single_for_preview, list_archive,
};
use zipo::core::formats::ArchiveFormat;
use zipo::core::model::{
    ArchiveError, CompressOptions, CompressionLevel, EncryptionMode, ExtractMode, ExtractOptions,
    ProgressUpdate,
};
use zipo::core::safety::DEFAULT_MAX_EXTRACT_BYTES;

fn temp_test_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("zipo_test_{tag}_{}_{nanos}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn create_sample_tree(base: &std::path::Path) -> PathBuf {
    let root = base.join("sample_project");
    fs::create_dir_all(root.join("docs")).unwrap();
    fs::write(
        root.join("readme.txt"),
        "你好 Zipo! Pure Rust Archive Engine.\n",
    )
    .unwrap();
    fs::write(root.join("docs/notes.md"), "# 加密压缩测试\nLine 2\n").unwrap();
    fs::write(root.join(".DS_Store"), b"junk").unwrap();
    root
}

#[test]
fn zip_aes256_encrypt_list_wrong_password_and_extract() {
    let dir = temp_test_dir("zip_aes");
    let src = create_sample_tree(&dir);
    let archive_path = dir.join("secret.zip");
    let cancel = AtomicBool::new(false);
    let mut noop = |_: ProgressUpdate| {};

    let res = compress_archive(
        &CompressOptions {
            sources: vec![src.clone()],
            output_path: archive_path.clone(),
            format: ArchiveFormat::Zip,
            level: CompressionLevel::Normal,
            encryption: EncryptionMode::Aes256,
            password: Some("Zipo#2026!".to_string()),
            encrypt_headers: false,
            exclude_macos_metadata: true,
        },
        &cancel,
        &mut noop,
    )
    .unwrap();
    assert_eq!(res.archived_files, 2); // .DS_Store excluded

    assert!(matches!(
        list_archive(&archive_path, None, &AtomicBool::new(true)),
        Err(ArchiveError::Cancelled)
    ));
    let listing = list_archive(&archive_path, None, &AtomicBool::new(false)).unwrap();
    assert!(listing.has_encrypted_entries);
    assert!(
        listing
            .entries
            .iter()
            .all(|e| !e.path.contains(".DS_Store"))
    );

    // Extracting without password must return PasswordRequired
    let bad_dir = dir.join("out_nopw");
    let err = extract_archive(
        &ExtractOptions {
            archive_path: archive_path.clone(),
            destination_dir: bad_dir,
            mode: ExtractMode::Direct,
            password: None,
            selected_paths: None,
            max_bytes: DEFAULT_MAX_EXTRACT_BYTES,
        },
        &cancel,
        &mut noop,
    )
    .unwrap_err();
    assert_eq!(err, ArchiveError::PasswordRequired);

    // Extracting with wrong password must return WrongPassword
    let wrong_dir = dir.join("out_wrong");
    let err2 = extract_archive(
        &ExtractOptions {
            archive_path: archive_path.clone(),
            destination_dir: wrong_dir,
            mode: ExtractMode::Direct,
            password: Some("wrong-pw".to_string()),
            selected_paths: None,
            max_bytes: DEFAULT_MAX_EXTRACT_BYTES,
        },
        &cancel,
        &mut noop,
    )
    .unwrap_err();
    assert_eq!(err2, ArchiveError::WrongPassword);

    // Smart extract with right password should not double-nest sample_project/sample_project
    let out_dir = dir.join("out_ok");
    let extracted = extract_archive(
        &ExtractOptions {
            archive_path: archive_path.clone(),
            destination_dir: out_dir.clone(),
            mode: ExtractMode::Smart,
            password: Some("Zipo#2026!".to_string()),
            selected_paths: None,
            max_bytes: DEFAULT_MAX_EXTRACT_BYTES,
        },
        &cancel,
        &mut noop,
    )
    .unwrap();
    assert_eq!(extracted.extracted_files, 2);
    assert_eq!(
        fs::read_to_string(out_dir.join("sample_project/readme.txt")).unwrap(),
        "你好 Zipo! Pure Rust Archive Engine.\n"
    );

    // Single-file preview extraction
    let preview_root = dir.join("preview_cache");
    let previewed = extract_single_for_preview(
        &archive_path,
        "sample_project/docs/notes.md",
        Some("Zipo#2026!"),
        &preview_root,
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(
        fs::read_to_string(previewed).unwrap(),
        "# 加密压缩测试\nLine 2\n"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn sevenz_aes256_encrypted_headers_roundtrip() {
    let dir = temp_test_dir("7z_aes_hdr");
    let src = create_sample_tree(&dir);
    let archive_path = dir.join("vault.7z");
    let cancel = AtomicBool::new(false);
    let mut noop = |_: ProgressUpdate| {};

    let res = compress_archive(
        &CompressOptions {
            sources: vec![src],
            output_path: archive_path.clone(),
            format: ArchiveFormat::SevenZ,
            level: CompressionLevel::Fast,
            encryption: EncryptionMode::Aes256,
            password: Some("Secret7zPass!".to_string()),
            encrypt_headers: true,
            exclude_macos_metadata: true,
        },
        &cancel,
        &mut noop,
    )
    .unwrap();
    assert_eq!(res.archived_files, 2);

    // Header-encrypted 7z cannot even be listed without password
    let no_pw_err = list_archive(&archive_path, None, &AtomicBool::new(false)).unwrap_err();
    assert_eq!(no_pw_err, ArchiveError::PasswordRequired);

    // Wrong password rejected
    let wrong_err = list_archive(&archive_path, Some("nope"), &AtomicBool::new(false)).unwrap_err();
    assert_eq!(wrong_err, ArchiveError::WrongPassword);

    // Right password lists & extracts cleanly
    let listing = list_archive(
        &archive_path,
        Some("Secret7zPass!"),
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(listing.file_count(), 2);

    let out_dir = dir.join("extracted");
    let extracted = extract_archive(
        &ExtractOptions {
            archive_path,
            destination_dir: out_dir.clone(),
            mode: ExtractMode::Smart,
            password: Some("Secret7zPass!".to_string()),
            selected_paths: None,
            max_bytes: DEFAULT_MAX_EXTRACT_BYTES,
        },
        &cancel,
        &mut noop,
    )
    .unwrap();
    assert_eq!(extracted.extracted_files, 2);
    assert_eq!(
        fs::read_to_string(out_dir.join("sample_project/docs/notes.md")).unwrap(),
        "# 加密压缩测试\nLine 2\n"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn tar_family_pure_rust_roundtrips() {
    let dir = temp_test_dir("tar_all");
    let file_a = dir.join("alpha.txt");
    let file_b = dir.join("beta.txt");
    fs::write(&file_a, "Alpha content repeated ".repeat(200)).unwrap();
    fs::write(&file_b, "Beta 中文内容测试 ".repeat(100)).unwrap();

    let cancel = AtomicBool::new(false);
    let mut noop = |_: ProgressUpdate| {};

    for fmt in [
        ArchiveFormat::Tar,
        ArchiveFormat::TarGz,
        ArchiveFormat::TarXz,
        ArchiveFormat::TarBz2,
        ArchiveFormat::TarZst,
    ] {
        let archive_path = dir.join(format!("bundle.{}", fmt.extension()));
        let res = compress_archive(
            &CompressOptions {
                sources: vec![file_a.clone(), file_b.clone()],
                output_path: archive_path.clone(),
                format: fmt,
                level: CompressionLevel::Fast,
                encryption: EncryptionMode::None,
                password: None,
                encrypt_headers: false,
                exclude_macos_metadata: true,
            },
            &cancel,
            &mut noop,
        )
        .unwrap();
        assert_eq!(res.archived_files, 2, "format {:?}", fmt);

        let listing = list_archive(&archive_path, None, &AtomicBool::new(false)).unwrap();
        assert_eq!(listing.file_count(), 2, "listing {:?}", fmt);

        // Multiple loose root files -> Smart extract creates a subfolder `bundle/`
        let out_parent = dir.join(format!("out_{}", fmt.extension().replace('.', "_")));
        let extracted = extract_archive(
            &ExtractOptions {
                archive_path,
                destination_dir: out_parent.clone(),
                mode: ExtractMode::Smart,
                password: None,
                selected_paths: None,
                max_bytes: DEFAULT_MAX_EXTRACT_BYTES,
            },
            &cancel,
            &mut noop,
        )
        .unwrap();
        assert_eq!(extracted.extracted_files, 2);
        assert_eq!(extracted.output_dir, out_parent.join("bundle"));
        assert_eq!(
            fs::read_to_string(extracted.output_dir.join("beta.txt")).unwrap(),
            "Beta 中文内容测试 ".repeat(100)
        );
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn sevenz_data_only_encryption_reports_password_required_and_wrong_password() {
    let dir = temp_test_dir("7z_data_only");
    let src = create_sample_tree(&dir);
    let archive_path = dir.join("data_only.7z");
    let cancel = AtomicBool::new(false);
    let mut noop = |_: ProgressUpdate| {};

    compress_archive(
        &CompressOptions {
            sources: vec![src],
            output_path: archive_path.clone(),
            format: ArchiveFormat::SevenZ,
            level: CompressionLevel::Fast,
            encryption: EncryptionMode::Aes256,
            password: Some("RightPass99!".to_string()),
            encrypt_headers: false,
            exclude_macos_metadata: true,
        },
        &cancel,
        &mut noop,
    )
    .unwrap();

    // Non-header-encrypted 7z CAN be listed without password
    let listing = list_archive(&archive_path, None, &AtomicBool::new(false)).unwrap();
    assert_eq!(listing.file_count(), 2);

    // Extracting without password -> PasswordRequired
    let err_no_pw = extract_archive(
        &ExtractOptions {
            archive_path: archive_path.clone(),
            destination_dir: dir.join("out_nopw"),
            mode: ExtractMode::Direct,
            password: None,
            selected_paths: None,
            max_bytes: DEFAULT_MAX_EXTRACT_BYTES,
        },
        &cancel,
        &mut noop,
    )
    .unwrap_err();
    assert_eq!(err_no_pw, ArchiveError::PasswordRequired);

    // Extracting with wrong password -> WrongPassword (NOT generic Io error!)
    let err_wrong = extract_archive(
        &ExtractOptions {
            archive_path: archive_path.clone(),
            destination_dir: dir.join("out_wrong"),
            mode: ExtractMode::Smart,
            password: Some("BadPass".to_string()),
            selected_paths: None,
            max_bytes: DEFAULT_MAX_EXTRACT_BYTES,
        },
        &cancel,
        &mut noop,
    )
    .unwrap_err();
    assert_eq!(err_wrong, ArchiveError::WrongPassword);

    // Extracting with right password succeeds
    let ok = extract_archive(
        &ExtractOptions {
            archive_path,
            destination_dir: dir.join("out_ok"),
            mode: ExtractMode::Smart,
            password: Some("RightPass99!".to_string()),
            selected_paths: None,
            max_bytes: DEFAULT_MAX_EXTRACT_BYTES,
        },
        &cancel,
        &mut noop,
    )
    .unwrap();
    assert_eq!(ok.extracted_files, 2);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn collisions_and_failed_writes_preserve_originals() {
    let dir = mistkit::filesystem::Stage::new(&std::env::temp_dir()).unwrap();
    let root = dir.path();
    let zip = root.join("test.zip");
    let mut writer = zip::ZipWriter::new(fs::File::create(&zip).unwrap());
    writer
        .start_file("meeting.txt", zip::write::SimpleFileOptions::default())
        .unwrap();
    std::io::Write::write_all(&mut writer, b"NEW DATA").unwrap();
    writer.finish().unwrap();
    for (name, mode, partial, limit) in [
        ("direct", ExtractMode::Direct, false, 128),
        ("selected", ExtractMode::Smart, true, 128),
        ("failure", ExtractMode::Direct, false, 2),
    ] {
        let dest = root.join(name);
        fs::create_dir(&dest).unwrap();
        fs::write(dest.join("meeting.txt"), "ORIGINAL").unwrap();
        let result = extract_archive(
            &ExtractOptions {
                archive_path: zip.clone(),
                destination_dir: dest.clone(),
                mode,
                password: None,
                selected_paths: partial.then(|| vec!["meeting.txt".into()]),
                max_bytes: limit,
            },
            &AtomicBool::new(false),
            &mut |_| {},
        );
        assert_eq!(result.is_ok(), limit > 2);
        assert_eq!(fs::read(dest.join("meeting.txt")).unwrap(), b"ORIGINAL");
        if result.is_ok() {
            assert_eq!(fs::read(dest.join("meeting 2.txt")).unwrap(), b"NEW DATA");
        } else {
            assert_eq!(dest.read_dir().unwrap().count(), 1);
        }
    }
}

#[test]
#[ignore = "constructs a real 100,000-entry ZIP central directory"]
fn large_directory_cancels_and_reopens() {
    let stage = mistkit::filesystem::Stage::new(&std::env::temp_dir()).unwrap();
    let path = stage.path().join("directory.zip");
    let mut writer = zip::ZipWriter::new(std::io::BufWriter::new(
        std::fs::File::create(&path).unwrap(),
    ));
    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for i in 0..100_000 {
        writer.start_file(format!("file-{i}.txt"), options).unwrap();
    }
    writer.finish().unwrap();
    let cancelled = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let job = scope.spawn(|| list_archive(&path, None, &cancelled));
        std::thread::sleep(std::time::Duration::from_millis(3));
        cancelled.store(true, std::sync::atomic::Ordering::Release);
        assert!(matches!(job.join().unwrap(), Err(ArchiveError::Cancelled)));
    });
    let start = std::time::Instant::now();
    let listing = list_archive(&path, None, &AtomicBool::new(false)).unwrap();
    assert_eq!(listing.entries.len(), 100_000);
    eprintln!("Indexed 100,000 entries in {:?}", start.elapsed());
}

#[test]
fn archive_inside_source_excludes_transaction_files() {
    let root = mistkit::filesystem::Stage::new(&std::env::temp_dir()).unwrap();
    let src = root.path().join("documents");
    fs::create_dir(&src).unwrap();
    fs::write(src.join("file.txt"), "test").unwrap();
    let cancel = AtomicBool::new(false);
    let res = compress_archive(
        &CompressOptions {
            sources: vec![src.clone()],
            output_path: src.join("output/new.zip"),
            format: ArchiveFormat::Zip,
            level: CompressionLevel::Normal,
            encryption: EncryptionMode::None,
            password: None,
            encrypt_headers: false,
            exclude_macos_metadata: false,
        },
        &cancel,
        &mut |_| {},
    )
    .unwrap();
    let listing = list_archive(&res.output_path, None, &cancel).unwrap();
    assert!(listing.entries.iter().any(|e| e.path.ends_with("file.txt")));
    assert!(
        listing
            .entries
            .iter()
            .all(|e| !e.path.contains("output") && !e.path.contains(".mist-"))
    );
}
