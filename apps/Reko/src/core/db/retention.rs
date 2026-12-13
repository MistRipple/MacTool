use super::*;

impl HistoryDb {
    /// Enforces item count, age expiration, and image byte caps while protecting pinned & Pinboard items.
    pub fn prune_to_limits(
        &self,
        max_items: usize,
        max_image_bytes: u64,
        expire_days: u32,
    ) -> Result<(), String> {
        self.transaction("BEGIN IMMEDIATE", || {
            if expire_days > 0 {
                let cutoff = now_unix_secs() - (expire_days as i64) * 86_400;
                let stmt = self.prepare(
                    "DELETE FROM clip_items
                 WHERE is_pinned = 0
                   AND last_used_at < ?1
                   AND id NOT IN (SELECT DISTINCT item_id FROM pinboard_items)",
                )?;
                stmt.bind_i64(1, cutoff)?;
                self.step_done(&stmt)?;
            }

            // Enforce max unpinned item count.
            let count_stmt = self.prepare(
                "DELETE FROM clip_items
             WHERE id IN (
                 SELECT id FROM clip_items
                 WHERE is_pinned = 0
                   AND id NOT IN (SELECT DISTINCT item_id FROM pinboard_items)
                 ORDER BY last_used_at DESC, id DESC
                 LIMIT -1 OFFSET ?1
             )",
            )?;
            count_stmt.bind_i64(1, i64::try_from(max_items).unwrap_or(i64::MAX))?;
            self.step_done(&count_stmt)?;

            // Enforce image disk budget across unpinned image items.
            if max_image_bytes > 0 {
                let img_stmt = self.prepare(
                    "SELECT id, byte_size FROM clip_items
                 WHERE kind = 'image'
                   AND is_pinned = 0
                   AND id NOT IN (SELECT DISTINCT item_id FROM pinboard_items)
                 ORDER BY last_used_at DESC, id DESC",
                )?;
                let mut acc: u64 = 0;
                let mut to_delete = Vec::new();
                while self.next_row(&img_stmt)? {
                    let id = img_stmt.required_i64(0)?;
                    let sz = u64::try_from(img_stmt.required_i64(1)?)
                        .map_err(|_| format!("历史图片 {id} 的大小无效"))?;
                    if sz > max_image_bytes {
                        to_delete.push(id);
                        continue;
                    }
                    acc = acc.saturating_add(sz);
                    if acc > max_image_bytes {
                        to_delete.push(id);
                    }
                }
                drop(img_stmt);
                for id in to_delete {
                    self.delete_item(id)?;
                }
            }
            Ok(())
        })
    }

    /// Includes the exact extension and distinguishes originals from thumbnails.
    pub(crate) fn referenced_attachments(&self) -> Result<HashSet<Attachment>, String> {
        let _lock = self.lock_connection();
        let stmt = self.prepare(
            "SELECT kind, blob_hash, blob_ext, thumb_hash, rtf_blob_hash FROM clip_items",
        )?;
        let mut live = HashSet::new();
        while self.next_row(&stmt)? {
            live.extend(item_attachments(
                stmt.col_kind(0)?,
                stmt.col_opt_str(1)?.as_deref(),
                stmt.col_opt_str(2)?.as_deref(),
                stmt.col_opt_str(3)?.as_deref(),
                stmt.col_opt_str(4)?.as_deref(),
            )?);
        }
        Ok(live)
    }

    // --- Pinboards CRUD ---
}
