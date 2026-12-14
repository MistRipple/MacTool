//! Only visible rows and a narrow overscan region own AppKit views.
use super::*;
use objc2_app_kit::NSViewBoundsDidChangeNotification;
use objc2_foundation::NSNotificationCenter;
pub(super) type RowControl = (Retained<ArchiveRowView>, Retained<NSButton>);
pub(super) const HEIGHT: f64 = 30.0;
fn visible(y: f64, height: f64, count: usize) -> std::ops::Range<usize> {
    let start = (y / HEIGHT).floor() as usize;
    let stop = ((y + height) / HEIGHT).ceil() as usize;
    start.saturating_sub(3).min(count)..stop.saturating_add(3).min(count)
}
impl ZipoWindowController {
    pub(super) fn detach_table(&self) {
        if let Some(clip) = self.ivars().viewport.take() {
            unsafe {
                NSNotificationCenter::defaultCenter().removeObserver_name_object(
                    self,
                    Some(NSViewBoundsDidChangeNotification),
                    Some(&clip),
                );
            }
        }
        self.ivars().row_controls.borrow_mut().clear();
    }
    pub(super) fn attach_table(&self, scroll: &NSScrollView) {
        let clip = scroll.contentView();
        clip.setPostsBoundsChangedNotifications(true);
        unsafe {
            NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
                self,
                objc2::sel!(zipoTableScrolled:),
                Some(NSViewBoundsDidChangeNotification),
                Some(&clip),
            );
        }
        self.ivars().viewport.replace(Some(clip));
        self.mount_rows()
    }
    pub(super) fn mount_rows(&self) {
        let vars = self.ivars();
        let Ok(mut controls) = vars.row_controls.try_borrow_mut() else {
            return;
        };
        let Some(clip) = vars.viewport.borrow().clone() else {
            return;
        };
        let Some(doc_view) = clip.documentView() else {
            return;
        };
        let Some(listing) = vars.listing.borrow().clone() else {
            return;
        };
        let rows = vars.rows.borrow();
        let searching = !vars.search_query.borrow().trim().is_empty();
        let frame = clip.bounds();
        let view = visible(frame.origin.y, frame.size.height, rows.len());
        controls.retain(|pos, (v, _)| {
            if view.contains(pos) {
                true
            } else {
                v.removeFromSuperview();
                false
            }
        });
        let selected_set = vars.selected_paths.borrow();
        let mtm = self.mtm();
        let list_w = doc_view.frame().size.width;
        let (size_x_in_row, method_x_in_row, date_x_in_row) =
            (list_w - 332., list_w - 242., list_w - 140.);
        let win_addr = self.window_addr();
        let row_h = HEIGHT;
        let lang = current_lang();
        for idx in view {
            if controls.contains_key(&idx) {
                continue;
            }
            let row = rows[idx];
            let entry = &listing.entries[row.index];
            let path = row.path(&listing.entries);
            let y = 4.0 + (idx as f64) * row_h;
            let checked = selected_set.contains(path);
            let row_view = ArchiveRowView::new(
                CGRect::new(CGPoint::new(4.0, y), CGSize::new(list_w - 8.0, row_h - 2.0)),
                win_addr,
                idx,
                idx % 2 == 1,
                checked,
                mtm,
            );

            // Selection checkbox
            let chk = NSButton::initWithFrame(
                NSButton::alloc(mtm),
                CGRect::new(CGPoint::new(8.0, 5.0), CGSize::new(18.0, 18.0)),
            );
            chk.setButtonType(NSButtonType::Switch);
            chk.setTitle(&NSString::from_str(""));
            chk.setTag(idx as isize);
            chk.setState(if checked {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
            unsafe {
                chk.setTarget(Some(self));
                chk.setAction(Some(objc2::sel!(zipoToggleRowCheck:)));
            }

            // Icon (folder vs file vs locked)
            let icon_name = if row.is_dir() {
                "folder.fill"
            } else if entry.encrypted {
                "lock.doc.fill"
            } else {
                "doc"
            };
            let icon_tint = if row.is_dir() {
                NSColor::controlAccentColor()
            } else if entry.encrypted {
                NSColor::systemOrangeColor()
            } else {
                NSColor::secondaryLabelColor()
            };
            let icon_iv = NSImageView::initWithFrame(
                NSImageView::alloc(mtm),
                CGRect::new(CGPoint::new(30.0, 6.0), CGSize::new(16.0, 16.0)),
            );
            icon_iv.setImageScaling(NSImageScaling::ScaleProportionallyDown);
            if let Some(img) = sf_symbol(icon_name, 13.0, 0.15, Some(&icon_tint)) {
                icon_iv.setImage(Some(&img));
            }

            // Filename label (row handles single-click select & double-click open/preview)
            let name_w = (list_w - 386.0).max(160.0);
            let name_lbl = make_label(
                if searching {
                    path
                } else {
                    path.rsplit('/').next().unwrap()
                },
                CGRect::new(CGPoint::new(50.0, 6.0), CGSize::new(name_w, 17.0)),
                &NSFont::systemFontOfSize_weight(12.5, if row.is_dir() { 0.25 } else { 0.0 }),
                &NSColor::labelColor(),
                NSTextAlignment::Left,
                mtm,
            );

            let size_str = if row.is_dir() {
                "—".to_string()
            } else {
                format_bytes(entry.uncompressed_size)
            };
            let size_lbl = make_label(
                &size_str,
                CGRect::new(CGPoint::new(size_x_in_row, 6.0), CGSize::new(82.0, 16.0)),
                &NSFont::monospacedDigitSystemFontOfSize_weight(11.5, 0.0),
                &NSColor::secondaryLabelColor(),
                NSTextAlignment::Right,
                mtm,
            );

            let method_lbl = make_label(
                if row.is_dir() {
                    lang.pick("文件夹", "Folder")
                } else {
                    &entry.method
                },
                CGRect::new(CGPoint::new(method_x_in_row, 6.0), CGSize::new(96.0, 16.0)),
                &NSFont::systemFontOfSize(11.0),
                &NSColor::tertiaryLabelColor(),
                NSTextAlignment::Left,
                mtm,
            );

            let date_lbl = make_label(
                &format_unix_timestamp(entry.modified_unix),
                CGRect::new(CGPoint::new(date_x_in_row, 6.0), CGSize::new(112.0, 16.0)),
                &NSFont::monospacedDigitSystemFontOfSize_weight(11.0, 0.0),
                &NSColor::tertiaryLabelColor(),
                NSTextAlignment::Right,
                mtm,
            );

            row_view.addSubview(&chk);
            row_view.addSubview(&icon_iv);
            row_view.addSubview(&name_lbl);
            row_view.addSubview(&size_lbl);
            row_view.addSubview(&method_lbl);
            row_view.addSubview(&date_lbl);
            doc_view.addSubview(&row_view);
            controls.insert(idx, (row_view, chk));
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hundred_thousand_rows_only_mount_the_viewport() {
        assert!(visible(0., 600., 0).is_empty());
        assert_eq!(visible(0., 600., 100_000), 0..23);
        assert_eq!(visible(2_999_400., 600., 100_000), 99_977..100_000);
        assert_eq!(visible(12_007., 600., 100_000).len(), 27);
    }
}
