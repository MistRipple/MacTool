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
}
