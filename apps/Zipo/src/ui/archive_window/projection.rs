//! One active projection per browser. New edits cancel the stale scan and
//! replace the requested key without enqueuing additional copies of the listing.
use super::*;

#[derive(Default)]
pub(super) struct Projection {
    requested: RefCell<Option<(String, String)>>,
    active: RefCell<Option<Arc<AtomicBool>>>,
}
impl Projection {
    pub(super) fn cancel(&self) {
        self.requested.take();
        if let Some(active) = self.active.borrow().as_ref() {
            active.store(true, Ordering::Release);
        }
    }
    pub(super) fn busy(&self) -> bool {
        self.active.borrow().is_some()
    }
}
pub(super) fn breadcrumb(cur_dir: &str, query: &str) -> String {
    let lang = current_lang();
    if !query.trim().is_empty() {
        match lang {
            Lang::Zh => format!("搜索结果：“{}”", query.trim()),
            Lang::En => format!("Search results for \"{}\"", query.trim()),
        }
    } else if cur_dir.is_empty() {
        lang.pick("根目录 /", "Root /").to_string()
    } else {
        format!("/ {cur_dir}")
    }
}
impl ZipoWindowController {
    pub(super) fn search(&self, query: String, mtm: MainThreadMarker) {
        let v = self.ivars();
        if *v.search_query.borrow() == query {
            return;
        }
        if let Some(label) = v.breadcrumb.borrow().as_ref() {
            label.setStringValue(&NSString::from_str(&breadcrumb(
                &v.current_dir.borrow(),
                &query,
            )));
        }
        v.search_query.replace(query);
        self.ensure_projection(mtm);
        self.replace_document(mtm);
    }
    pub(super) fn ensure_projection(&self, mtm: MainThreadMarker) {
        let v = self.ivars();
        let key = (
            v.current_dir.borrow().clone(),
            v.search_query.borrow().clone(),
        );
        if v.projection.requested.borrow().as_ref() == Some(&key) {
            return;
        }
        v.projection.cancel();
        v.projection.requested.replace(Some(key));
        v.rows.take();
        self.project_latest(mtm);
    }
    fn project_latest(&self, mtm: MainThreadMarker) {
        let v = self.ivars();
        if v.projection.busy() || v.is_closed.get() {
            return;
        }
        let Some((dir, query)) = v.projection.requested.borrow().clone() else {
            return;
        };
        let Some(listing) = v.listing.borrow().clone() else {
            return;
        };
        let flag = Arc::new(AtomicBool::new(false));
        v.projection.active.replace(Some(flag.clone()));
        let weak = objc2::rc::Weak::new(self);
        mistkit::app::background(
            mtm,
            move || build_display_rows(&listing.entries, &dir, &query, &flag),
            move |rows, mtm| {
                let Some(ctrl) = weak.load() else { return };
                let v = ctrl.ivars();
                let Some(active) = v.projection.active.take() else {
                    return;
                };
                if v.is_closed.get() {
                    return;
                }
                if active.load(Ordering::Acquire) {
                    ctrl.project_latest(mtm);
                    return;
                }
                v.rows.replace(rows);
                ctrl.replace_document(mtm);
            },
        );
    }
    pub(super) fn replace_document(&self, mtm: MainThreadMarker) {
        let Some(scroll_view) = self.ivars().table_scroll.borrow().clone() else {
            return;
        };
        self.detach_table();
        self.ivars().anchor_row.set(None);
        let count = self.ivars().rows.borrow().len();
        let list_w = scroll_view.frame().size.width - 8.;
        let scroll_h = scroll_view.frame().size.height;
        let lang = current_lang();
        let row_h = table::HEIGHT;
        let doc_h = ((count as f64) * row_h + 12.0).max(scroll_h);
        let doc_view = ZipoFlippedView::new(
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(list_w, doc_h)),
            mtm,
        );

        if count == 0 {
            let empty_lbl = make_label(
                if self.ivars().projection.busy() {
                    lang.pick("正在整理目录…", "Preparing entries…")
                } else {
                    lang.pick("当前目录为空或无匹配项", "No matching items in this folder")
                },
                CGRect::new(CGPoint::new(20.0, 48.0), CGSize::new(list_w - 40.0, 22.0)),
                &NSFont::systemFontOfSize(13.0),
                &NSColor::tertiaryLabelColor(),
                NSTextAlignment::Center,
                mtm,
            );
            doc_view.addSubview(&empty_lbl);
        }
        scroll_view.setDocumentView(Some(&doc_view));
        self.attach_table(&scroll_view);
        self.sync_selection_visuals();
    }
}

pub(super) fn build_display_rows(
    entries: &[ArchiveEntry],
    current_dir: &str,
    query: &str,
    cancel: &AtomicBool,
) -> Vec<DisplayRow> {
    let q = query.trim().to_ascii_lowercase();
    let mut folded = String::new();
    let dir = current_dir.trim_matches('/');
    let mut folders = BTreeMap::new();
    let mut rows = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        if index % 256 == 0 && cancel.load(Ordering::Relaxed) {
            return Vec::new();
        }
        let path = entry.path.trim_matches('/');
        if path.is_empty() {
            continue;
        }
        if !q.is_empty() {
            folded.clear();
            folded.push_str(path);
            folded.make_ascii_lowercase();
            if folded.contains(&q) {
                rows.push(DisplayRow {
                    index,
                    folder_len: if entry.is_dir { path.len() } else { 0 },
                });
            }
            continue;
        }
        let rel = if dir.is_empty() {
            path
        } else if let Some(rel) = path.strip_prefix(dir).and_then(|p| p.strip_prefix('/')) {
            rel
        } else {
            continue;
        };
        let name = rel.split('/').next().unwrap();
        if name.is_empty() {
            continue;
        }
        if name.len() != rel.len() || entry.is_dir {
            folders.entry(name).or_insert(DisplayRow {
                index,
                folder_len: path.len() - rel.len() + name.len(),
            });
        } else {
            rows.push(DisplayRow {
                index,
                folder_len: 0,
            });
        }
    }
    if cancel.load(Ordering::Acquire) {
        return Vec::new();
    }
    rows.extend(folders.into_values());
    let name = |r: DisplayRow| {
        let p = r.path(entries);
        if q.is_empty() {
            p.rsplit('/').next().unwrap()
        } else {
            p
        }
    };
    rows.sort_unstable_by(|a, b| {
        b.is_dir()
            .cmp(&a.is_dir())
            .then_with(|| natord::compare(name(*a), name(*b)))
            .then_with(|| a.index.cmp(&b.index))
    });
    rows
}
