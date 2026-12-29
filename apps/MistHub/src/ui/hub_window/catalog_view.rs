use super::*;
use objc2_foundation::NSNotificationCenter;
use std::ops::Range;

pub(super) fn card_height(running: bool) -> f64 {
    if running { 154.0 } else { 104.0 }
}

pub(super) fn card_height_for_width(card_w: f64, running: bool) -> f64 {
    if card_w < 540.0 {
        if running { 138.0 } else { 88.0 }
    } else {
        card_height(running)
    }
}

pub(super) fn grid_columns_for_width(card_w: f64) -> usize {
    if card_w >= 1020.0 {
        3
    } else if card_w >= 640.0 {
        2
    } else {
        1
    }
}

pub(super) fn compute_grid_entries(
    grid_indices: &[usize],
    catalog: &[ManagedAppSpec],
    active_tasks: &HashMap<String, ActiveTaskState>,
    pad_x: f64,
    card_w: f64,
    start_y: f64,
) -> (Vec<(usize, CGRect)>, f64, usize, bool) {
    let cols = grid_columns_for_width(card_w);
    let mut entries = Vec::with_capacity(grid_indices.len());
    let mut cur_y = start_y;
    let col_w = if cols > 1 {
        let col_gap = 11.0;
        ((card_w - col_gap * (cols - 1) as f64) / cols as f64).floor()
    } else {
        card_w
    };
    let compact = col_w < 540.0;
    if cols > 1 {
        let col_gap = 11.0;
        let row_gap = 10.0;
        for row_slice in grid_indices.chunks(cols) {
            let row_h = row_slice
                .iter()
                .map(|&idx| {
                    card_height_for_width(col_w, active_tasks.contains_key(&catalog[idx].id))
                })
                .fold(0.0_f64, f64::max);
            for (col_i, &idx) in row_slice.iter().enumerate() {
                let x = pad_x + col_i as f64 * (col_w + col_gap);
                entries.push((
                    idx,
                    CGRect::new(CGPoint::new(x, cur_y), CGSize::new(col_w, row_h)),
                ));
            }
            cur_y += row_h + row_gap;
        }
    } else {
        for &idx in grid_indices {
            let spec = &catalog[idx];
            let h = card_height_for_width(card_w, active_tasks.contains_key(&spec.id));
            entries.push((
                idx,
                CGRect::new(CGPoint::new(pad_x, cur_y), CGSize::new(card_w, h)),
            ));
            cur_y += h + 14.0;
        }
    }
    (entries, cur_y, cols, compact)
}

// Keep catalog indices independent of filter position: AppKit button tags always address
// the underlying catalog. Sections and variable-height progress cards share one sorted array.
pub(super) struct CatalogView {
    doc: Retained<MistFlippedView>,
    entries: Vec<(usize, CGRect)>,
    mounted: HashMap<usize, (String, Retained<MistCardView>)>,
}
fn viewport(entries: &[(usize, CGRect)], bounds: CGRect) -> Range<usize> {
    let padding = card_height(true) + 16.0;
    let min = bounds.origin.y - padding;
    let max = bounds.origin.y + bounds.size.height + padding;
    entries.partition_point(|(_, r)| r.origin.y + r.size.height <= min)
        ..entries.partition_point(|(_, r)| r.origin.y < max)
}

impl HubWindowController {
    pub(super) fn detach_catalog_view(&self) {
        if self.ivars().catalog_view.take().is_some()
            && let Some(scroll) = self.ivars().active_scroll_view.borrow().as_ref()
        {
            let clip = scroll.contentView();
            unsafe {
                NSNotificationCenter::defaultCenter().removeObserver_name_object(
                    self,
                    Some(objc2_app_kit::NSViewBoundsDidChangeNotification),
                    Some(&clip),
                );
            }
        }
    }
    pub(super) fn attach_catalog_view(
        &self,
        scroll: &NSScrollView,
        doc: Retained<MistFlippedView>,
        entries: Vec<(usize, CGRect)>,
        mtm: MainThreadMarker,
    ) {
        if entries.is_empty() {
            return;
        }
        let clip = scroll.contentView();
        clip.setPostsBoundsChangedNotifications(true);
        *self.ivars().catalog_view.borrow_mut() = Some(CatalogView {
            doc,
            entries,
            mounted: HashMap::new(),
        });
        unsafe {
            NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
                self,
                objc2::sel!(hubCatalogScrolled:),
                Some(objc2_app_kit::NSViewBoundsDidChangeNotification),
                Some(&clip),
            );
        }
        self.update_cards(mtm);
    }

    pub(super) fn relayout_catalog_entries(
        &self,
        new_entries: Vec<(usize, CGRect)>,
        force_remount: bool,
        mtm: MainThreadMarker,
    ) {
        let v = self.ivars();
        if let Ok(mut guard) = v.catalog_view.try_borrow_mut()
            && let Some(view) = guard.as_mut()
        {
            view.entries = new_entries;
            if force_remount {
                for (_, (id, card)) in view.mounted.drain() {
                    v.live_progress_views.borrow_mut().remove(&id);
                    v.feedback_slots
                        .borrow_mut()
                        .remove(&format!("install_done:{id}"));
                    card.removeFromSuperview();
                }
            } else {
                for (&pos, (_, card)) in view.mounted.iter() {
                    if let Some((_, rect)) = view.entries.get(pos) {
                        card.setFrame(*rect);
                    }
                }
            }
        }
        self.update_cards(mtm);
    }

    pub(super) fn update_cards(&self, mtm: MainThreadMarker) {
        let v = self.ivars();
        let Ok(mut view) = v.catalog_view.try_borrow_mut() else {
            return;
        };
        let Some(view) = view.as_mut() else { return };
        let Some(scroll) = v.active_scroll_view.borrow().clone() else {
            return;
        };
        let visible = viewport(&view.entries, scroll.contentView().bounds());
        view.mounted.retain(|pos, (id, card)| {
            if visible.contains(pos) {
                return true;
            }
            v.live_progress_views.borrow_mut().remove(id);
            // Feedback slots own their AppKit controls. Unregister the card while
            // keeping its logical confirmation state, ready to bind on re-entry.
            v.feedback_slots
                .borrow_mut()
                .remove(&format!("install_done:{id}"));
            card.removeFromSuperview();
            false
        });
        let catalog = v.catalog.borrow();
        for pos in visible {
            let (idx, frame) = view.entries[pos];
            let Some(spec) = catalog.get(idx) else {
                continue;
            };
            view.mounted.entry(pos).or_insert_with(|| {
                let card = self.build_app_card(
                    idx as isize,
                    spec,
                    v.local_apps.borrow().get(&spec.id),
                    v.remote_apps.borrow().get(&spec.id),
                    v.active_tasks.borrow().get(&spec.id),
                    frame.size.width,
                    mtm,
                );
                card.setFrame(frame);
                view.doc.addSubview(&card);
                (spec.id.clone(), card)
            });
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn catalog_respects_section_gaps_progress_height_and_last_card() {
        let entries: Vec<_> = (0..500)
            .map(|pos| {
                (
                    499 - pos,
                    CGRect::new(
                        CGPoint::new(10., 400. + pos as f64 * 170.),
                        CGSize::new(320., card_height(pos % 2 == 0)),
                    ),
                )
            })
            .collect();
        let visible = |y| {
            viewport(
                &entries,
                CGRect::new(CGPoint::new(0., y), CGSize::new(400., 500.)),
            )
        };
        assert_eq!(visible(-300.), 0..0);
        assert_eq!(visible(0.), 0..2);
        assert_eq!(visible(85000.).end, 500);
        assert!(visible(22000.).len() <= 6);
    }

    #[test]
    fn catalog_viewport_handles_two_column_rows_monotonically() {
        let mut entries = Vec::new();
        for row in 0..40 {
            let y = 260.0 + row as f64 * 98.0;
            entries.push((
                row * 2,
                CGRect::new(CGPoint::new(24.0, y), CGSize::new(380.0, 88.0)),
            ));
            entries.push((
                row * 2 + 1,
                CGRect::new(CGPoint::new(416.0, y), CGSize::new(380.0, 88.0)),
            ));
        }
        let range = viewport(
            &entries,
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(820.0, 500.0)),
        );
        assert_eq!(range.start, 0);
        assert!(range.end >= 8 && range.end <= 18);
    }

    #[test]
    fn grid_columns_scale_across_width_breakpoints() {
        assert_eq!(grid_columns_for_width(580.0), 1);
        assert_eq!(grid_columns_for_width(856.0), 2);
        assert_eq!(grid_columns_for_width(1020.0), 3);
        assert_eq!(grid_columns_for_width(1320.0), 3);
    }
}
