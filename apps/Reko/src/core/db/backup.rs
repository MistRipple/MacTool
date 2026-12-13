use super::*;

impl HistoryDb {
    /// Reads all exportable rows and their memberships from a single SQLite snapshot.
    pub(crate) fn backup_snapshot(&self) -> Result<(Vec<ClipItem>, Vec<Pinboard>), String> {
        self.transaction("BEGIN", || {
            let pinboards = self.list_pinboards()?;
            let stmt = self.prepare(&format!(
                "{SELECT_ITEM_COLS} FROM clip_items c
                 ORDER BY c.is_pinned DESC, c.last_used_at DESC, c.id DESC"
            ))?;
            let mut items = Vec::new();
            let mut positions = HashMap::new();
            while self.next_row(&stmt)? {
                let item = read_clip_row(&stmt)?;
                positions.insert(item.id, items.len());
                items.push(item);
            }
            let links = self
                .prepare("SELECT item_id, pinboard_id FROM pinboard_items ORDER BY pinboard_id")?;
            let board_ids: HashSet<_> = pinboards.iter().map(|board| board.id).collect();
            while self.next_row(&links)? {
                let item_id = links.required_i64(0)?;
                let board_id = links.required_i64(1)?;
                let index = positions
                    .get(&item_id)
                    .ok_or_else(|| format!("找不到分组引用的项目 {item_id}"))?;
                if !board_ids.contains(&board_id) {
                    return Err(format!("找不到项目 {item_id} 引用的分组 {board_id}"));
                }
                items[*index].pinboard_ids.push(board_id);
            }
            Ok((items, pinboards))
        })
    }

    /// The archive is in display order. Publish its staged attachments after the last
    /// successful row write, while the database transaction can still be rolled back.
    pub(crate) fn restore_backup_rows(
        &self,
        pinboards: &[Pinboard],
        items: &[RestoreItem],
        publish: impl FnOnce(&[RestoreReferences]) -> Result<(), String>,
    ) -> Result<(usize, usize), String> {
        self.transaction("BEGIN IMMEDIATE", || {
            let mut board_ids: HashMap<_, _> = self
                .list_pinboards()?
                .into_iter()
                .map(|board| (board.name, board.id))
                .collect();
            let initial_boards = board_ids.len();
            for board in pinboards {
                if !board_ids.contains_key(&board.name) {
                    let id = self.insert_pinboard(
                        &board.name,
                        &board.color_hex,
                        board.sort_order,
                        board.created_at,
                    )?;
                    board_ids.insert(board.name.clone(), id);
                }
            }
            // The larger rowid wins timestamp ties in the UI. Insert the older
            // member of each tie first while keeping every existing local rowid.
            let mut merged_references = Vec::new();
            for item in items.iter().rev() {
                let id = self.restore_item(item, &mut merged_references)?;
                for name in &item.pinboards {
                    let board_id = board_ids
                        .get(name)
                        .ok_or_else(|| format!("找不到备份引用的分组 {name}"))?;
                    self.add_item_to_pinboard(*board_id, id)?;
                }
            }
            publish(&merged_references)?;
            Ok((items.len(), board_ids.len() - initial_boards))
        })
    }

    pub(super) fn restore_item(
        &self,
        item: &RestoreItem,
        merged_references: &mut Vec<RestoreReferences>,
    ) -> Result<i64, String> {
        let input = &item.input;
        let created = input.created_at.or(input.last_used_at).unwrap_or(0);
        let used = input.last_used_at.unwrap_or(created);
        let local = self.prepare("SELECT id, note, plain_text, ocr_status, ocr_text FROM clip_items WHERE content_hash = ?1")?;
        local.bind_str(1, &input.content_hash)?;
        if !self.next_row(&local)? {
            return self.insert_item(input, item.copy_count, created, used);
        }
        let id = local.required_i64(0)?;
        let note = local.col_str(1)?;
        let ocr = local.col_str(4)?;
        let merged_note = if note.is_empty() { &input.note } else { &note };
        let status = local.required_i32(3)?;
        let (merged_status, merged_ocr) =
            if status != OcrStatus::Done as i32 && input.ocr_status == OcrStatus::Done {
                (OcrStatus::Done as i32, &input.ocr_text)
            } else {
                (status, &ocr)
            };
        let updated_index = if *merged_note != note || *merged_ocr != ocr {
            Some(crate::platform::pinyin::build_combined_pinyin(
                merged_note,
                &local.col_str(2)?,
                merged_ocr,
            ))
        } else {
            None
        };
        self.step_done(&local)?;
        let stmt = self.prepare(
            "UPDATE clip_items SET
                 created_at = MIN(created_at, ?2), last_used_at = MAX(last_used_at, ?3),
                 copy_count = MAX(copy_count, ?4), is_pinned = MAX(is_pinned, ?5),
                 source_bundle_id = CASE WHEN (?6 != '' OR ?7 != '') AND
                                       (?3 > last_used_at OR (source_bundle_id = '' AND source_app_name = ''))
                                       THEN ?6 ELSE source_bundle_id END,
                 source_app_name = CASE WHEN (?6 != '' OR ?7 != '') AND
                                      (?3 > last_used_at OR (source_bundle_id = '' AND source_app_name = ''))
                                      THEN ?7 ELSE source_app_name END,
                 rtf_blob_hash = CASE WHEN ?3 > last_used_at THEN COALESCE(?8, rtf_blob_hash)
                                      ELSE COALESCE(rtf_blob_hash, ?8) END,
                 thumb_hash = COALESCE(thumb_hash, ?9),
                 note = ?10, ocr_status = ?11, ocr_text = ?12,
                 pinyin_full = CASE WHEN ?17 OR pinyin_full = '' THEN ?13 ELSE pinyin_full END,
                 pinyin_initials = CASE WHEN ?17 OR pinyin_initials = '' THEN ?14 ELSE pinyin_initials END,
                 kind = CASE WHEN kind = 'text' AND ?18 = 'rtf' THEN 'rtf' ELSE kind END,
                 blob_hash = COALESCE(blob_hash, ?15),
                 blob_ext = CASE WHEN blob_hash IS NULL THEN ?16
                                 WHEN blob_hash = ?15 THEN COALESCE(blob_ext, ?16) ELSE blob_ext END
             WHERE id = ?1 RETURNING kind, blob_hash, blob_ext, thumb_hash, rtf_blob_hash"
        )?;
        stmt.bind_i64(1, id)?;
        stmt.bind_i64(2, created)?;
        stmt.bind_i64(3, used)?;
        stmt.bind_i64(4, item.copy_count)?;
        stmt.bind_i64(5, i64::from(input.is_pinned))?;
        stmt.bind_str(6, &input.source_bundle_id)?;
        stmt.bind_str(7, &input.source_app_name)?;
        stmt.bind_opt_str(8, input.rtf_blob_hash.as_deref())?;
        stmt.bind_opt_str(9, input.thumb_hash.as_deref())?;
        stmt.bind_str(10, merged_note)?;
        stmt.bind_i64(11, i64::from(merged_status))?;
        stmt.bind_str(12, merged_ocr)?;
        let (full, initials) = updated_index
            .as_ref()
            .map(|(f, i)| (f.as_str(), i.as_str()))
            .unwrap_or((&input.pinyin_full, &input.pinyin_initials));
        stmt.bind_str(13, full)?;
        stmt.bind_str(14, initials)?;
        stmt.bind_opt_str(15, input.blob_hash.as_deref())?;
        stmt.bind_opt_str(16, input.blob_ext.as_deref())?;
        stmt.bind_i64(17, i64::from(updated_index.is_some()))?;
        stmt.bind_str(18, input.kind.as_str())?;
        if !self.next_row(&stmt)? {
            return Err(format!("未能合并历史项目 {id}"));
        }
        merged_references.push(RestoreReferences {
            kind: stmt.col_kind(0)?,
            blob_hash: stmt.col_opt_str(1)?,
            blob_ext: stmt.col_opt_str(2)?,
            thumb_hash: stmt.col_opt_str(3)?,
            rtf_blob_hash: stmt.col_opt_str(4)?,
        });
        self.step_done(&stmt)?;
        Ok(id)
    }
}
