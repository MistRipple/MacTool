// AppKit can fulfill promised pasteboard representations synchronously on the main thread.
// Cargo runs this harness in its own process, independently of the Rust unit-test workers.
pub use reko::{core, platform};

#[allow(dead_code)]
mod native {
    // Include the exact platform implementation so the named-board variants remain private.
    include!("../src/platform/pasteboard.rs");
    use std::path::PathBuf;
    use std::sync::atomic::AtomicUsize;

    struct Fixture {
        board: Retained<NSPasteboard>,
        root: PathBuf,
        store: BlobStore,
    }

    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let root = std::env::temp_dir().join(format!(
                "reko-board-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir(&root).unwrap();
            let store = BlobStore::new(&root).unwrap();
            Self {
                board: NSPasteboard::pasteboardWithUniqueName(),
                root,
                store,
            }
        }
        fn copy(&self, text: &str) -> isize {
            let obj = ProtocolObject::from_retained(NSString::from_str(text));
            replace_contents(&self.board, &NSArray::from_retained_slice(&[obj])).unwrap()
        }
        fn text(&self) -> String {
            self.board
                .stringForType(unsafe { NSPasteboardTypeString })
                .unwrap()
                .to_string()
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            // The bindings omit this public cleanup selector for uniquely named boards.
            let _: () = unsafe { objc2::msg_send![&*self.board, releaseGlobally] };
            std::fs::remove_dir_all(&self.root).unwrap();
        }
    }

    fn generations_markers_and_self_reported_sources_use_an_isolated_board() {
        let f = Fixture::new();
        let first = f.copy("one");
        let last = f.copy("two");
        let boundary = CaptureBoundary::new(first);
        let unrestricted = AppSettings {
            ignore_password_managers: false,
            ..Default::default()
        };
        assert!(
            capture_pasteboard(
                &f.board,
                &f.store.lock_writes().unwrap(),
                &unrestricted,
                first,
                &boundary
            )
            .unwrap()
            .is_none()
        );
        assert_eq!(
            capture_pasteboard(
                &f.board,
                &f.store.lock_writes().unwrap(),
                &unrestricted,
                last,
                &boundary
            )
            .unwrap()
            .unwrap()
            .plain_text,
            "two"
        );
        let item = NSPasteboardItem::new();
        assert!(
            item.setString_forType(&NSString::from_str("secret"), unsafe {
                NSPasteboardTypeString
            })
        );
        let source = NSString::from_str("org.nspasteboard.source");
        assert!(item.setString_forType(&NSString::from_str("com.apple.Passwords"), &source));
        let obj = ProtocolObject::from_retained(item);
        let cc = replace_contents(&f.board, &NSArray::from_retained_slice(&[obj])).unwrap();
        assert!(!source::types_permitted(&f.board, &AppSettings::default()));
        assert!(
            capture_pasteboard(
                &f.board,
                &f.store.lock_writes().unwrap(),
                &AppSettings::default(),
                cc,
                &boundary
            )
            .unwrap()
            .is_none()
        );

        // macOS 27 may expose the source flavor as opaque metadata without a
        // string identifier. Unknown source metadata must not suppress a normal
        // clipboard copy when password-manager filtering is enabled.
        let opaque_source = NSPasteboardItem::new();
        assert!(
            opaque_source.setString_forType(&NSString::from_str("ordinary copy"), unsafe {
                NSPasteboardTypeString
            },)
        );
        assert!(opaque_source.setData_forType(&NSData::with_bytes(&[]), &source));
        let obj = ProtocolObject::from_retained(opaque_source);
        replace_contents(&f.board, &NSArray::from_retained_slice(&[obj])).unwrap();
        assert!(source::types_permitted(&f.board, &AppSettings::default()));

        let item = NSPasteboardItem::new();
        assert!(item.setString_forType(&NSString::from_str("com.apple.TextEdit"), &source));
        assert!(
            item.setString_forType(&NSString::from_str("secret"), unsafe {
                NSPasteboardTypeString
            })
        );
        assert!(item.setString_forType(
            &NSString::from_str(""),
            &NSString::from_str("org.nspasteboard.ConcealedType")
        ));
        let obj = ProtocolObject::from_retained(item);
        let cc = replace_contents(&f.board, &NSArray::from_retained_slice(&[obj])).unwrap();
        assert!(
            capture_pasteboard(
                &f.board,
                &f.store.lock_writes().unwrap(),
                &unrestricted,
                cc,
                &boundary
            )
            .unwrap()
            .is_none()
        );
    }

    fn rtf_only_and_oversize_image_flavors_on_named_board() {
        let f = Fixture::new();
        let item = NSPasteboardItem::new();
        let bytes = br"{\rtf1\ansi hello \b reader\b0}";
        assert!(item.setData_forType(&NSData::with_bytes(bytes), unsafe { NSPasteboardTypeRTF }));
        let cc = replace_contents(
            &f.board,
            &NSArray::from_retained_slice(&[ProtocolObject::from_retained(item)]),
        )
        .unwrap();
        let settings = AppSettings {
            ignore_password_managers: false,
            ..AppSettings::default()
        };
        let input = capture_pasteboard(
            &f.board,
            &f.store.lock_writes().unwrap(),
            &settings,
            cc,
            &CaptureBoundary::new(cc),
        )
        .unwrap()
        .unwrap();
        assert_eq!(input.plain_text.trim(), "hello reader");
        assert_eq!(input.kind, ClipKind::Rtf);
        assert_eq!(
            f.store
                .read_blob(&input.rtf_blob_hash.unwrap(), "rtf")
                .unwrap(),
            bytes
        );
        let image = NSPasteboardItem::new();
        assert!(image.setData_forType(
            &NSData::with_bytes(&[1, 2, 3, 4]),
            &NSString::from_str("public.png")
        ));
        assert!(image.setData_forType(
            &NSData::with_bytes(&[9, 8]),
            &NSString::from_str("public.jpeg")
        ));
        replace_contents(
            &f.board,
            &NSArray::from_retained_slice(&[ProtocolObject::from_retained(image)]),
        )
        .unwrap();
        assert_eq!(read_image_bytes(&f.board, 2), Some((vec![9, 8], "jpg")));
        assert!(read_image_bytes(&f.board, 1).is_none());
    }

    fn failed_image_and_rich_text_preflight_preserve_previous_contents() {
        let f = Fixture::new();
        let original = f.copy("original");
        let mut item = ClipItem {
            id: 1,
            content_hash: String::new(),
            kind: ClipKind::Image,
            plain_text: "new text".into(),
            note: String::new(),
            ocr_text: String::new(),
            ocr_status: OcrStatus::NotApplicable,
            pinyin_full: String::new(),
            pinyin_initials: String::new(),
            blob_hash: None,
            blob_ext: None,
            thumb_hash: None,
            rtf_blob_hash: None,
            file_paths: vec![],
            byte_size: 0,
            width: 0,
            height: 0,
            source_bundle_id: String::new(),
            source_app_name: String::new(),
            is_pinned: false,
            copy_count: 1,
            created_at: 0,
            last_used_at: 0,
            pinboard_ids: vec![],
        };
        assert!(write_item(&f.board, &item, &f.store, false).is_err());
        let (hash, _) = f.store.put_blob(b"invalid picture", "png").unwrap();
        item.blob_hash = Some(hash);
        assert!(write_item(&f.board, &item, &f.store, false).is_err());
        assert_eq!(f.board.changeCount(), original);
        assert_eq!(f.text(), "original");
        item.kind = ClipKind::Rtf;
        item.rtf_blob_hash = Some("0".repeat(64));
        assert!(write_item(&f.board, &item, &f.store, false).is_err());
        assert_eq!(f.board.changeCount(), original);
        assert_eq!(f.text(), "original");
        assert!(write_item(&f.board, &item, &f.store, true).is_ok());
        assert_eq!(f.text(), "new text");
    }
    pub fn run() {
        generations_markers_and_self_reported_sources_use_an_isolated_board();
        failed_image_and_rich_text_preflight_preserve_previous_contents();
        rtf_only_and_oversize_image_flavors_on_named_board();
    }
}

fn main() {
    assert!(objc2::MainThreadMarker::new().is_some());
    objc2::rc::autoreleasepool(|_| native::run());
    println!("Passed three isolated AppKit pasteboard cases");
}
