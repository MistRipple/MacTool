//! Sort display indices only. Actions, selection and cleanup still use report indices.
use super::{Kind, Mode, Row};
use std::cmp::Ordering;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Field {
    Size,
    Time,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Sort {
    pub field: Field,
    pub descending: bool,
}

impl Sort {
    pub fn initial(mode: Mode) -> Self {
        Self {
            field: if mode == Mode::Changes {
                Field::Time
            } else {
                Field::Size
            },
            descending: true,
        }
    }

    pub fn select(&mut self, field: Field) {
        self.descending = self.field != field || !self.descending;
        self.field = field;
    }

    fn compare(self, a: &Row, b: &Row) -> Ordering {
        let order = match self.field {
            Field::Time => a.modified.cmp(&b.modified),
            Field::Size if a.kind == Kind::Change => {
                a.delta.unsigned_abs().cmp(&b.delta.unsigned_abs())
            }
            Field::Size => a.bytes.cmp(&b.bytes),
        };
        if self.descending {
            order.reverse()
        } else {
            order
        }
    }

    // The filter supplies ascending source indices, even when a group header is hidden.
    pub fn apply(self, mode: Mode, rows: &[Row], indices: &mut [usize]) {
        if indices.len() < 2 {
            return;
        }
        let compare = |&a: &usize, &b: &usize| self.compare(&rows[a], &rows[b]);
        if !matches!(mode, Mode::Apps | Mode::Duplicates | Mode::Changes)
            || (mode == Mode::Changes && !indices.iter().any(|&i| rows[i].id == "summary"))
        {
            indices.sort_by(compare);
            return;
        }

        // Snapshot headers can repeat the same mode and timestamp, so split by the
        // actual header boundaries in the unfiltered report, not by either value.
        let mut groups = Vec::new();
        let mut end = 0;
        let mut first = 0;
        for chunk in rows.chunk_by(|a, b| match mode {
            Mode::Changes => b.id != "summary",
            _ => a.group == b.group,
        }) {
            end += chunk.len();
            let start = first;
            while first < indices.len() && indices[first] < end {
                first += 1;
            }
            let group = &mut indices[start..first];
            if group.is_empty() {
                continue;
            }
            // Keep the app, protected original, or snapshot above its matching children.
            let header = group.iter().position(|&i| {
                let r = &rows[i];
                matches!(r.kind, Kind::App | Kind::Original)
                    || (r.kind == Kind::Change && r.id == "summary")
            });
            if let Some(pos) = header {
                group[..=pos].rotate_right(1);
            }
            group[usize::from(header.is_some())..].sort_by(compare);
            let mut key = group[0];
            // Rank duplicate sets by the largest/smallest or newest/oldest match.
            if mode == Mode::Duplicates && group.len() > 1 && compare(&group[1], &key).is_lt() {
                key = group[1];
            }
            groups.push((key, start..first));
        }
        groups.sort_by(|a, b| compare(&a.0, &b.0));
        let source = indices.to_vec();
        let mut offset = 0;
        for (_, range) in groups {
            let next = offset + range.len();
            indices[offset..next].copy_from_slice(&source[range]);
            offset = next;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn row(kind: Kind, group: usize, bytes: u64, time: i64) -> Row {
        let mut r = Row::display(format!("item-{group}").into(), kind, bytes);
        r.group = group;
        r.modified = time;
        r
    }

    #[test]
    fn filtered_indices_sort_both_directions_and_keep_ties_stable() {
        let rows = [
            row(Kind::File, 0, 3, 30),
            row(Kind::File, 1, 100, 99),
            row(Kind::File, 2, 7, 10),
            row(Kind::File, 3, 3, 20),
        ];
        let mut sort = Sort::initial(Mode::Space);
        for (field, expected) in [
            (None, [2, 0, 3]),
            (Some(Field::Size), [0, 3, 2]),
            (Some(Field::Time), [0, 3, 2]),
            (Some(Field::Time), [2, 3, 0]),
        ] {
            if let Some(f) = field {
                sort.select(f);
            }
            let mut indices = [0, 2, 3];
            sort.apply(Mode::Space, &rows, &mut indices);
            assert_eq!(indices, expected);
        }
    }

    #[test]
    fn apps_stay_with_their_data_even_when_filter_hides_a_parent() {
        let rows = [
            row(Kind::App, 1, 20, 10),
            row(Kind::Related, 1, 33, 1),
            row(Kind::Related, 1, 40, 2),
            row(Kind::App, 2, 30, 5),
        ];
        let mut indices = [0, 1, 2, 3];
        let sort = Sort::initial(Mode::Apps);
        sort.apply(Mode::Apps, &rows, &mut indices);
        assert_eq!(indices, [3, 0, 2, 1]);
        let mut filtered = [1, 2, 3];
        sort.apply(Mode::Apps, &rows, &mut filtered);
        assert_eq!(filtered, [2, 1, 3]);
    }

    #[test]
    fn pinned_original_stays_first_when_a_copy_is_newer() {
        let rows = [
            row(Kind::Copy, 1, 10, 9),
            row(Kind::Original, 1, 10, 1),
            row(Kind::Original, 2, 20, 3),
            row(Kind::Copy, 2, 20, 5),
        ];
        let mut indices = [0, 1, 2, 3];
        let mut sort = Sort::initial(Mode::Duplicates);
        sort.select(Field::Time);
        sort.apply(Mode::Duplicates, &rows, &mut indices);
        assert_eq!(indices, [1, 0, 2, 3]);
        assert_eq!(rows[1].kind, Kind::Original);
    }

    #[test]
    fn change_sort_uses_snapshot_time_and_absolute_delta_per_scope() {
        let rows = [
            (true, 1, 10),
            (false, -4, 10),
            (true, -10, 20),
            (false, 2, 20),
        ]
        .map(|(header, d, t)| {
            let mut r = row(Kind::Change, 1, 4, t);
            if header {
                r.id = "summary".into();
            }
            r.delta = d;
            r
        });
        let mut sort = Sort::initial(Mode::Changes);
        let mut indices = [0, 1, 2, 3];
        sort.apply(Mode::Changes, &rows, &mut indices);
        assert_eq!(indices, [2, 3, 0, 1]);
        sort.select(Field::Size);
        let mut indices = [0, 1, 2, 3];
        sort.apply(Mode::Changes, &rows, &mut indices);
        assert_eq!(indices, [2, 3, 0, 1]);
        let mut filtered = [1, 3];
        sort.apply(Mode::Changes, &rows, &mut filtered);
        assert_eq!(filtered, [1, 3]);
    }

    #[test]
    fn filtered_changes_sort_globally_when_summary_headers_hidden() {
        let rows = [
            (true, 510, 10),
            (false, 500, 10),
            (false, 10, 10),
            (true, 300, 20),
            (false, 200, 20),
            (false, 100, 20),
        ]
        .map(|(header, d, t)| {
            let mut r = row(Kind::Change, 1, d as u64, t);
            if header {
                r.id = "summary".into();
            }
            r.delta = d;
            r
        });
        let mut sort = Sort::initial(Mode::Changes);
        sort.select(Field::Size);
        let mut grown_only = [1, 2, 4, 5];
        sort.apply(Mode::Changes, &rows, &mut grown_only);
        assert_eq!(grown_only, [1, 4, 5, 2]);
    }
}
