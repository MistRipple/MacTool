use super::*;

impl HistoryDb {
    pub fn list_pinboards(&self) -> Result<Vec<Pinboard>, String> {
        let stmt = self.prepare(
            "SELECT id, name, color_hex, sort_order, created_at
             FROM pinboards ORDER BY sort_order ASC, id ASC",
        )?;
        let mut out = Vec::new();
        while self.next_row(&stmt)? {
            out.push(Pinboard {
                id: stmt.required_i64(0)?,
                name: stmt.col_str(1)?,
                color_hex: stmt.col_str(2)?,
                sort_order: stmt.required_i64(3)?,
                created_at: stmt.required_i64(4)?,
            });
        }
        Ok(out)
    }

    pub fn create_pinboard(&self, name: &str, color_hex: &str) -> Result<Pinboard, String> {
        let _lock = self.lock_connection();
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err("分组名称不能为空".to_string());
        }
        let now = now_unix_secs();
        let next_order = self.list_pinboards()?.len() as i64;
        let id = self.insert_pinboard(trimmed, color_hex, next_order, now)?;
        Ok(Pinboard {
            id,
            name: trimmed.to_string(),
            color_hex: color_hex.to_string(),
            sort_order: next_order,
            created_at: now,
        })
    }

    pub(super) fn insert_pinboard(
        &self,
        name: &str,
        color_hex: &str,
        sort_order: i64,
        created_at: i64,
    ) -> Result<i64, String> {
        let stmt = self.prepare(
            "INSERT INTO pinboards (name, color_hex, sort_order, created_at) VALUES (?1, ?2, ?3, ?4)",
        )?;
        stmt.bind_str(1, name)?;
        stmt.bind_str(2, color_hex)?;
        stmt.bind_i64(3, sort_order)?;
        stmt.bind_i64(4, created_at)?;
        self.step_done(&stmt)?;
        Ok(unsafe { sqlite3_last_insert_rowid(self.raw) })
    }

    pub fn update_pinboard(&self, id: i64, name: &str, color_hex: &str) -> Result<(), String> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err("分组名称不能为空".to_string());
        }
        let stmt = self.prepare("UPDATE pinboards SET name = ?1, color_hex = ?2 WHERE id = ?3")?;
        stmt.bind_str(1, trimmed)?;
        stmt.bind_str(2, color_hex)?;
        stmt.bind_i64(3, id)?;
        self.step_done(&stmt)
    }

    pub fn delete_pinboard(&self, id: i64) -> Result<(), String> {
        let stmt = self.prepare("DELETE FROM pinboards WHERE id = ?1")?;
        stmt.bind_i64(1, id)?;
        self.step_done(&stmt)
    }

    pub fn add_item_to_pinboard(&self, pinboard_id: i64, item_id: i64) -> Result<(), String> {
        let stmt = self.prepare(
            "INSERT OR IGNORE INTO pinboard_items (pinboard_id, item_id, added_at) VALUES (?1, ?2, ?3)",
        )?;
        stmt.bind_i64(1, pinboard_id)?;
        stmt.bind_i64(2, item_id)?;
        stmt.bind_i64(3, now_unix_secs())?;
        self.step_done(&stmt)
    }

    pub fn remove_item_from_pinboard(&self, pinboard_id: i64, item_id: i64) -> Result<(), String> {
        let stmt =
            self.prepare("DELETE FROM pinboard_items WHERE pinboard_id = ?1 AND item_id = ?2")?;
        stmt.bind_i64(1, pinboard_id)?;
        stmt.bind_i64(2, item_id)?;
        self.step_done(&stmt)
    }

    pub fn pinboard_ids_for_item(&self, item_id: i64) -> Result<Vec<i64>, String> {
        let stmt = self.prepare(
            "SELECT pinboard_id FROM pinboard_items WHERE item_id = ?1 ORDER BY pinboard_id ASC",
        )?;
        stmt.bind_i64(1, item_id)?;
        let mut out = Vec::new();
        while self.next_row(&stmt)? {
            out.push(stmt.col_i64(0));
        }
        Ok(out)
    }
}
