use super::*;
use crate::core::model::compute_content_hash;

fn sample_text(text: &str, note: &str, py_full: &str, py_init: &str) -> NewClipInput {
    NewClipInput {
        content_hash: compute_content_hash(ClipKind::Text, text.as_bytes()),
        kind: ClipKind::Text,
        plain_text: text.to_string(),
        note: note.to_string(),
        ocr_text: String::new(),
        ocr_status: OcrStatus::NotApplicable,
        pinyin_full: py_full.to_string(),
        pinyin_initials: py_init.to_string(),
        blob_hash: None,
        blob_ext: None,
        thumb_hash: None,
        rtf_blob_hash: None,
        file_paths: Vec::new(),
        byte_size: text.len() as i64,
        width: 0,
        height: 0,
        source_bundle_id: "com.apple.Notes".to_string(),
        source_app_name: "备忘录".to_string(),
        is_pinned: false,
        created_at: None,
        last_used_at: None,
    }
}

#[test]
fn simultaneous_captures_on_separate_connections_share_one_item() {
    use std::sync::mpsc;
    use std::time::Duration;
    let dir = std::env::temp_dir().join(format!(
        "reko-capture-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let path = dir.join("history.db");
    let first = HistoryDb::open(&path).unwrap();
    let second = HistoryDb::open(&path).unwrap();
    let input = sample_text("same copied text", "", "", "");
    std::thread::scope(|scope| {
        let (entered, started) = mpsc::channel();
        let (completed, result) = mpsc::channel();
        let id = first
            .transaction("BEGIN IMMEDIATE", || {
                let id = first.insert_item(&input, 1, 1, 1)?;
                let capture = &input;
                scope.spawn(move || {
                    entered.send(()).unwrap();
                    completed.send(second.upsert_item(capture)).unwrap();
                });
                started.recv_timeout(Duration::from_secs(5)).unwrap();
                assert_eq!(
                    result.recv_timeout(Duration::from_millis(100)),
                    Err(mpsc::RecvTimeoutError::Timeout)
                );
                Ok(id)
            })
            .unwrap();
        assert_eq!(
            result
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap(),
            (id, false)
        );
        assert_eq!(first.get_item(id).unwrap().unwrap().copy_count, 2);
    });
    drop(first);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn retention_skips_oversized_images_and_rolls_back_failed_cleanup() {
    let db = HistoryDb::open_in_memory().unwrap();
    let mut small = sample_text("small", "", "", "");
    small.kind = ClipKind::Image;
    let mut too_large = sample_text("oversized", "", "", "");
    too_large.kind = ClipKind::Image;
    let (older_id, _) = db.upsert_item(&small).unwrap();
    let (large_id, _) = db.upsert_item(&too_large).unwrap();
    db.prune_to_limits(usize::MAX, 6, 0).unwrap();
    assert!(db.get_item(large_id).unwrap().is_none());
    assert!(db.get_item(older_id).unwrap().is_some());
    let mut expired = sample_text("expired", "", "", "");
    expired.last_used_at = Some(1);
    let (expired_id, _) = db.upsert_item(&expired).unwrap();
    db.exec("CREATE TEMP TRIGGER block_delete BEFORE DELETE ON main.clip_items WHEN old.kind = 'image' BEGIN SELECT raise(ABORT, 'failed cleanup'); END").unwrap();
    assert!(
        db.prune_to_limits(100, 1, 1)
            .unwrap_err()
            .contains("failed cleanup")
    );
    assert!(db.get_item(expired_id).unwrap().is_some());
    assert!(db.get_item(older_id).unwrap().is_some());
}

#[test]
fn empty_image_hash_does_not_block_the_next_ocr_candidate() {
    let db = HistoryDb::open_in_memory().unwrap();
    let mut image = sample_text("image", "", "", "");
    image.kind = ClipKind::Image;
    image.blob_hash = Some("0".repeat(64));
    image.ocr_status = OcrStatus::Pending;
    image.last_used_at = Some(1);
    let (id, _) = db.upsert_item(&image).unwrap();
    image.content_hash = "different image".into();
    image.blob_hash = Some(String::new());
    image.last_used_at = Some(2);
    let (broken, _) = db.upsert_item(&image).unwrap();
    assert_eq!(
        db.pending_ocr_items(1).unwrap(),
        [(id, "0".repeat(64), "png".into())]
    );
    db.update_ocr(broken, OcrStatus::Failed, "", "", "")
        .unwrap();
    db.queue_unindexed_images_for_ocr().unwrap();
    assert_eq!(
        db.get_item(broken).unwrap().unwrap().ocr_status,
        OcrStatus::Failed
    );
}

#[test]
fn recapture_queues_unindexed_images_and_preserves_completed_ocr_and_notes() {
    let db = HistoryDb::open_in_memory().unwrap();
    let mut image = sample_text("", "", "", "");
    image.kind = ClipKind::Image;
    image.blob_hash = Some("0".repeat(64));
    image.blob_ext = Some("png".into());
    let (id, _) = db.upsert_item(&image).unwrap();
    image.thumb_hash = image.blob_hash.clone();
    image.ocr_status = OcrStatus::Pending;
    db.upsert_item(&image).unwrap();
    let stored = db.get_item(id).unwrap().unwrap();
    assert_eq!(stored.thumb_hash, image.thumb_hash);
    assert_eq!(stored.ocr_status, OcrStatus::Pending);
    db.set_item_note(id, "公司").unwrap();
    assert!(db.finish_pending_ocr(id, OcrStatus::Failed, "").unwrap());
    assert_eq!(
        db.query_items(FilterTab::All, "gongsi", 5).unwrap().len(),
        1
    );
    db.queue_unindexed_images_for_ocr().unwrap();
    assert!(db.finish_pending_ocr(id, OcrStatus::Done, "发票").unwrap());
    db.set_item_note(id, "客服").unwrap();
    db.upsert_item(&image).unwrap();
    assert!(!db.finish_pending_ocr(id, OcrStatus::Failed, "").unwrap());
    assert_eq!(
        db.query_items(FilterTab::Image, "kefu fapiao", 5)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        db.get_item(id).unwrap().unwrap().ocr_status,
        OcrStatus::Done
    );
}

#[test]
fn search_requires_every_long_and_short_word_across_columns() {
    let db = HistoryDb::open_in_memory().unwrap();
    let (wanted, _) = db
        .upsert_item(&sample_text("needle %_", "财", "", ""))
        .unwrap();
    db.upsert_item(&sample_text("needle percent", "财", "", ""))
        .unwrap();
    db.upsert_item(&sample_text("needle %_ third", "", "", ""))
        .unwrap();
    db.upsert_item(&sample_text("other %_", "财", "", ""))
        .unwrap();
    let hits = db
        .query_items(FilterTab::All, "  财  needle\t% _  ", 10)
        .unwrap();
    assert_eq!(
        hits.iter().map(|hit| hit.summary.id).collect::<Vec<_>>(),
        vec![wanted]
    );
    let many = format!("needle {} % _", "财 ".repeat(1200));
    assert_eq!(db.query_items(FilterTab::All, &many, 10).unwrap(), hits);
    let short = db.query_items(FilterTab::All, "财 % _", 10).unwrap();
    assert_eq!(short.len(), 2);
    assert!(
        short
            .iter()
            .all(|hit| hit.summary.note == "财" && hit.summary.plain_text.contains("%_"))
    );
    assert!(
        db.query_items(FilterTab::All, "needle \\", 10)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn read_failure_after_a_row_never_returns_partial_references_or_backup() {
    let db = HistoryDb::open_in_memory().unwrap();
    db.exec(
        "CREATE TEMP VIEW clip_items AS
            SELECT 'image' AS kind, hex(zeroblob(32)) AS blob_hash, 'png' AS blob_ext,
                   NULL AS thumb_hash, NULL AS rtf_blob_hash
            UNION ALL SELECT 'image', abs(-9223372036854775808), 'png', NULL, NULL",
    )
    .unwrap();
    let probe = db.prepare("SELECT blob_hash FROM clip_items").unwrap();
    assert!(db.next_row(&probe).unwrap());
    assert_eq!(probe.col_str(0).unwrap(), "0".repeat(64));
    assert!(
        db.next_row(&probe)
            .unwrap_err()
            .contains("integer overflow")
    );
    drop(probe);
    assert!(
        db.referenced_attachments()
            .unwrap_err()
            .contains("integer overflow")
    );
    db.exec("DROP VIEW temp.clip_items").unwrap();

    let (id, _) = db.upsert_item(&sample_text("file", "", "", "")).unwrap();
    for change in [
        "kind = 'unknown'",
        "ocr_status = 7",
        "is_pinned = 2",
        "width = 4294967296",
    ] {
        db.exec(&format!("UPDATE clip_items SET {change}")).unwrap();
        assert!(db.backup_snapshot().is_err(), "{change}");
        db.exec("UPDATE clip_items SET kind = 'text', ocr_status = 0, is_pinned = 0, width = 0")
            .unwrap();
    }
    db.exec("UPDATE clip_items SET file_paths_json = '[123]'")
        .unwrap();
    assert!(db.backup_snapshot().is_err());
    assert!(db.query_items(FilterTab::All, "", 20).is_err());
    db.exec("UPDATE clip_items SET file_paths_json = '[]';
            CREATE TEMP VIEW pinboards AS SELECT 1 AS id, 'ok' AS name, 'blue' AS color_hex, 1 AS sort_order, 1 AS created_at
            UNION ALL SELECT 2, abs(-9223372036854775808), 'red', 2, 2").unwrap();
    assert!(
        db.list_pinboards()
            .unwrap_err()
            .contains("integer overflow")
    );
    assert!(
        db.backup_snapshot()
            .unwrap_err()
            .contains("integer overflow")
    );
    db.exec("DROP VIEW temp.pinboards;
            CREATE TEMP VIEW pinboard_items AS SELECT 1 AS item_id, abs(-9223372036854775808) AS pinboard_id").unwrap();
    assert!(db.pinboard_ids_for_item(id).is_err());
    assert!(db.get_item(id).is_err());
    assert!(
        db.backup_snapshot()
            .unwrap_err()
            .contains("integer overflow")
    );
}

fn archived(text: &str, used: i64, count: i64) -> RestoreItem {
    let mut input = sample_text(text, "", "", "");
    input.created_at = Some(used);
    input.last_used_at = Some(used);
    RestoreItem {
        input,
        copy_count: count,
        pinboards: Vec::new(),
    }
}

#[test]
fn duplicates_expose_rich_text_and_index_merged_ocr_with_the_local_note() {
    for restore in [false, true] {
        let db = HistoryDb::open_in_memory().unwrap();
        let mut rich = archived("formatted snippet", 1, 1);
        let (id, _) = db.upsert_item(&rich.input).unwrap();
        rich.input.kind = ClipKind::Rtf;
        rich.input.rtf_blob_hash = Some("0".repeat(64));
        if restore {
            db.restore_backup_rows(&[], &[rich], |_| Ok(())).unwrap();
        } else {
            db.upsert_item(&rich.input).unwrap();
        }
        assert_eq!(db.get_item(id).unwrap().unwrap().kind, ClipKind::Rtf);
    }
    let db = HistoryDb::open_in_memory().unwrap();
    let mut image = archived("", 1, 1);
    image.input.kind = ClipKind::Image;
    let (id, _) = db.upsert_item(&image.input).unwrap();
    db.set_item_note(id, "公司").unwrap();
    image.input.ocr_text = "发票".into();
    image.input.ocr_status = OcrStatus::Done;
    db.restore_backup_rows(&[], &[image], |_| Ok(())).unwrap();
    assert_eq!(
        db.query_items(FilterTab::Image, "gongsi fapiao", 1)
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn restore_preserves_ties_counts_and_newer_local_metadata() {
    let db = HistoryDb::open_in_memory().unwrap();
    let old = now_unix_secs() - 90 * 86_400;
    let mut archive = [archived("B", old, 1), archived("A", old, 3)];
    archive[1].input.rtf_blob_hash = Some("old-rtf".into());
    db.restore_backup_rows(&[], &archive, |_| Ok(())).unwrap();
    let first = db.backup_snapshot().unwrap();
    assert_eq!(
        first
            .0
            .iter()
            .map(|it| (it.plain_text.as_str(), it.copy_count))
            .collect::<Vec<_>>(),
        [("B", 1), ("A", 3)]
    );
    db.restore_backup_rows(&[], &archive, |_| Ok(())).unwrap();
    assert_eq!(db.backup_snapshot().unwrap(), first);

    let mut local = archive[1].input.clone();
    local.last_used_at = None;
    local.source_bundle_id = "example.editor".into();
    local.source_app_name = "Editor".into();
    local.rtf_blob_hash = Some("new-rtf".into());
    let (id, _) = db.upsert_item(&local).unwrap();
    db.set_note(id, "local note", "", "").unwrap();
    let before = db.get_item(id).unwrap().unwrap();
    assert_eq!(before.copy_count, 4);
    db.restore_backup_rows(&[], &archive, |references| {
        assert!(
            references
                .iter()
                .any(|r| r.rtf_blob_hash.as_deref() == Some("new-rtf"))
        );
        Ok(())
    })
    .unwrap();
    db.prune_to_limits(500, 0, 30).unwrap();
    assert_eq!(db.get_item(id).unwrap(), Some(before));

    archive[1].input.last_used_at = Some(now_unix_secs() + 100);
    archive[1].copy_count = 10;
    db.restore_backup_rows(&[], &archive, |_| Ok(())).unwrap();
    let newer = db.get_item(id).unwrap().unwrap();
    assert_eq!(newer.copy_count, 10);
    assert_eq!(newer.source_app_name, archive[1].input.source_app_name);
    assert_eq!(newer.rtf_blob_hash, archive[1].input.rtf_blob_hash);
    assert_eq!(newer.created_at, old);
    archive[1].copy_count = i64::MAX;
    db.restore_backup_rows(&[], &archive, |_| Ok(())).unwrap();
    db.touch_item_used(id).unwrap();
    assert_eq!(db.get_item(id).unwrap().unwrap().copy_count, i64::MAX);
}

#[test]
fn restore_rolls_back_rows_boards_and_links_on_sql_and_publication_errors() {
    let db = HistoryDb::open_in_memory().unwrap();
    let board = Pinboard {
        id: 789,
        name: "Restored".into(),
        color_hex: "red".into(),
        sort_order: 12,
        created_at: 345,
    };
    let mut rows = [
        archived("last insert", 20, 1),
        archived("first insert", 10, 1),
    ];
    rows[0].pinboards.push("missing".into());
    rows[1].pinboards.push(board.name.clone());
    let boards = [board];
    assert!(
        db.restore_backup_rows(&boards, &rows, |_| panic!("unvalidated rows published"))
            .is_err()
    );
    assert_eq!(db.backup_snapshot().unwrap(), (vec![], vec![]));
    rows[0].pinboards.clear();
    db.exec("CREATE TEMP TRIGGER fail_link BEFORE INSERT ON main.pinboard_items BEGIN SELECT raise(ABORT, 'forced link failure'); END").unwrap();
    assert!(
        db.restore_backup_rows(&boards, &rows, |_| panic!("failed rows published"))
            .unwrap_err()
            .contains("forced link failure")
    );
    db.exec("DROP TRIGGER temp.fail_link").unwrap();
    assert_eq!(db.backup_snapshot().unwrap(), (vec![], vec![]));
    assert_eq!(
        db.restore_backup_rows(&boards, &rows, |_| Err("publish error".into())),
        Err("publish error".into())
    );
    assert_eq!(db.backup_snapshot().unwrap(), (vec![], vec![]));
    // A deferred foreign-key error is reported only at COMMIT, after publish returned OK.
    let mut published = false;
    let commit_error = db.restore_backup_rows(&boards, &rows, |_| {
        db.exec(
            "PRAGMA defer_foreign_keys = ON;
                     INSERT INTO pinboard_items VALUES (-1, -1, 0)",
        )?;
        published = true;
        Ok(())
    });
    assert!(published);
    assert!(commit_error.unwrap_err().contains("FOREIGN KEY"));
    assert_eq!(db.backup_snapshot().unwrap(), (vec![], vec![]));
    assert_eq!(
        db.restore_backup_rows(&boards, &rows, |_| Ok(())).unwrap(),
        (2, 1)
    );
    let (items, restored) = db.backup_snapshot().unwrap();
    assert_eq!(restored[0].sort_order, 12);
    assert_eq!(restored[0].created_at, 345);
    assert_eq!(items[1].pinboard_ids, [restored[0].id]);
    assert_eq!(
        db.restore_backup_rows(&boards, &rows, |_| Ok(())).unwrap(),
        (2, 0)
    );
    assert_eq!(db.backup_snapshot().unwrap(), (items, restored));
}

#[test]
fn concurrent_ocr_survives_restore_rollback_and_respects_restored_results() {
    use std::sync::mpsc;
    use std::time::Duration;
    let db = HistoryDb::open_in_memory().unwrap();
    let mut image = archived("image", 12, 1);
    image.input.kind = ClipKind::Image;
    image.input.ocr_status = OcrStatus::Pending;
    let (id, _) = db.upsert_item(&image.input).unwrap();
    image.input.ocr_status = OcrStatus::Done;
    image.input.ocr_text = "from backup".into();
    std::thread::scope(|scope| {
        let (start, wait) = mpsc::channel();
        let (attempt, entered) = mpsc::channel();
        let (finished, done) = mpsc::channel();
        let worker_db = &db;
        scope.spawn(move || {
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
            attempt.send(()).unwrap();
            worker_db
                .update_ocr(id, OcrStatus::Done, "from worker", "", "")
                .unwrap();
            finished.send(()).unwrap();
        });
        let result = db.restore_backup_rows(&[], std::slice::from_ref(&image), |_| {
            start.send(()).unwrap();
            entered.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(
                done.recv_timeout(Duration::from_millis(100)),
                Err(mpsc::RecvTimeoutError::Timeout)
            );
            Err("restore failed".into())
        });
        assert_eq!(result, Err("restore failed".into()));
        done.recv_timeout(Duration::from_secs(5)).unwrap();
    });
    assert_eq!(db.get_item(id).unwrap().unwrap().ocr_text, "from worker");
    db.exec("UPDATE clip_items SET ocr_status=1, ocr_text=''")
        .unwrap();
    db.restore_backup_rows(&[], &[image], |_| Ok(())).unwrap();
    db.update_ocr(id, OcrStatus::Failed, "", "", "").unwrap();
    assert_eq!(db.get_item(id).unwrap().unwrap().ocr_text, "from backup");
}

#[test]
fn existing_open_rejects_missing_partial_unrelated_and_symlinked_databases() {
    let dir = std::env::temp_dir().join(format!(
        "reko-open-existing-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("history.db");
    assert_eq!(
        HistoryDb::open(Path::new(":memory:"))
            .unwrap()
            .main_database_path(),
        None
    );
    assert!(HistoryDb::open_existing_history(&path).is_err());
    assert!(!path.exists());
    let db = HistoryDb::open(&path).unwrap();
    drop(HistoryDb::open_existing_history(&path).unwrap());
    #[cfg(unix)]
    {
        let link = dir.join("link.db");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(HistoryDb::open_existing_history(&link).is_err());
        assert!(HistoryDb::open(&link).is_err());
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o400)).unwrap();
        assert!(HistoryDb::open_existing_history(&path).is_err());
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o400
        );
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    db.exec("DROP TRIGGER clip_items_au").unwrap();
    assert!(HistoryDb::open_existing_history(&path).is_err());
    let other = dir.canonicalize().unwrap().join("unrelated.db");
    let attach = db.prepare("ATTACH DATABASE ?1 AS other").unwrap();
    attach.bind_str(1, other.to_str().unwrap()).unwrap();
    db.step_done(&attach).unwrap();
    drop(attach);
    db.exec("CREATE TABLE other.unrelated (data TEXT); DETACH other")
        .unwrap();
    assert!(HistoryDb::open_existing_history(&other).is_err());
    drop(db);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn edit_reports_deleted_id_and_duplicate_hash_without_changing_rows() {
    let db = HistoryDb::open_in_memory().unwrap();
    let first = sample_text("keep", "", "", "");
    let (first_id, _) = db.upsert_item(&first).unwrap();
    let (other_id, _) = db.upsert_item(&sample_text("other", "", "", "")).unwrap();
    let edit = || {
        db.update_text_content(
            other_id,
            "keep",
            &first.content_hash,
            ClipKind::Text,
            "",
            "",
        )
    };
    assert!(edit().is_err());
    assert_eq!(db.get_item(other_id).unwrap().unwrap().plain_text, "other");
    db.delete_item(other_id).unwrap();
    assert!(edit().is_err());
    assert_eq!(db.get_item(first_id).unwrap().unwrap().plain_text, "keep");
}

#[test]
fn fts5_trigram_short_like_pinyin_and_pinboard_protection() {
    let db = HistoryDb::open_in_memory().unwrap();
    let (id1, new1) = db
        .upsert_item(&sample_text(
            "91310000MA1K3XYZ88",
            "公司发票抬头",
            "gongsifapiaotaitou",
            "gsfptt",
        ))
        .unwrap();
    assert!(new1);
    // Duplicate upsert bumps copy_count instead of creating a second row.
    let (id1_dup, new1_dup) = db
        .upsert_item(&sample_text(
            "91310000MA1K3XYZ88",
            "公司发票抬头",
            "gongsifapiaotaitou",
            "gsfptt",
        ))
        .unwrap();
    assert_eq!(id1, id1_dup);
    assert!(!new1_dup);
    assert_eq!(db.get_item(id1).unwrap().unwrap().copy_count, 2);

    let (id2, _) = db
        .upsert_item(&sample_text("普通临时复制内容", "", "putonglinshi", "ptls"))
        .unwrap();

    // FTS5 trigram Chinese substring search (>=3 chars)
    let r_cn = db.query_items(FilterTab::All, "发票抬", 50).unwrap();
    assert_eq!(r_cn.len(), 1);
    assert_eq!(r_cn[0].summary.id, id1);

    // Short 2-char Chinese search via LIKE fallback
    let r_short = db.query_items(FilterTab::All, "发票", 50).unwrap();
    assert_eq!(r_short.len(), 1);
    assert_eq!(r_short[0].summary.id, id1);

    // Pinyin initials search
    let r_py = db.query_items(FilterTab::All, "gsfp", 50).unwrap();
    assert_eq!(r_py.len(), 1);
    assert_eq!(r_py[0].summary.id, id1);

    // Pinboard protects item from clear_unpinned and prune_to_limits
    let pb = db.create_pinboard("常用财务", "#10B981").unwrap();
    db.add_item_to_pinboard(pb.id, id1).unwrap();

    let in_pb = db.query_items(FilterTab::Pinboard(pb.id), "", 50).unwrap();
    assert_eq!(in_pb.len(), 1);
    assert_eq!(in_pb[0].summary.id, id1);

    db.clear_unpinned().unwrap();
    assert!(db.get_item(id1).unwrap().is_some());
    assert!(db.get_item(id2).unwrap().is_none());
}

#[test]
fn history_projects_text_but_preserves_full_search_payload_and_board_order() {
    let db = HistoryDb::open_in_memory().unwrap();
    let text = format!("{}hidden-needle", "界".repeat(5000));
    let (id, _) = db
        .upsert_item(&sample_text(&text, "", "longpinyin", "lp"))
        .unwrap();
    for name in ["One", "Two"] {
        let pb = db.create_pinboard(name, "#123456").unwrap();
        db.add_item_to_pinboard(pb.id, id).unwrap();
    }
    let hits = db
        .query_items(FilterTab::All, "hidden-needle", 150)
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert!(hits[0].clipped);
    assert_eq!(hits[0].summary.plain_text.chars().count(), 4096);
    assert_eq!(
        hits[0].summary.pinboard_ids,
        db.pinboard_ids_for_item(id).unwrap()
    );
    assert!(hits[0].summary.pinyin_full.is_empty());
    assert_eq!(db.get_item(id).unwrap().unwrap().plain_text, text);
}

#[test]
fn history_preserves_exact_limit_and_flags_embedded_nuls() {
    let db = HistoryDb::open_in_memory().unwrap();
    for (text, clipped) in [("界".repeat(4096), false), ("first\0last".into(), true)] {
        let (id, _) = db.upsert_item(&sample_text(&text, "", "", "")).unwrap();
        let hit = db
            .query_items(FilterTab::All, "", 10)
            .unwrap()
            .into_iter()
            .find(|r| r.summary.id == id)
            .unwrap();
        assert_eq!(hit.clipped, clipped);
        assert_eq!(db.get_item(id).unwrap().unwrap().plain_text, text);
    }
}
