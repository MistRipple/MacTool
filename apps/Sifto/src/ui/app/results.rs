use super::*;

impl SiftoAppController {
    pub(super) fn mount_visible_rows(&self) {
        self.sync_visible_rows(false);
    }

    fn sync_visible_rows(&self, reconcile: bool) {
        let (clip, doc, list_w) = {
            let Ok(guard) = self.ivars().views.try_borrow() else {
                return;
            };
            let Some(ref vw) = *guard else {
                return;
            };
            let (Some(clip), Some(doc)) = (vw.clip_view.clone(), vw.doc_view.clone()) else {
                return;
            };
            let w = doc.frame().size.width;
            (clip, doc, w)
        };

        let Ok(sess) = self.ivars().session.try_borrow() else {
            return;
        };
        let total = sess.hits.len();
        let bounds = clip.bounds();
        let range = visible_row_range(bounds.origin.y, bounds.size.height, total);
        let selected_idx = sess.selected_idx;
        let highlight_terms = sess.highlight_terms.clone();
        let hits_slice: Vec<(usize, HitRef)> = range
            .clone()
            .filter_map(|i| sess.hits.get(i).copied().map(|h| (i, h)))
            .collect();
        drop(sess);

        let Ok(mut guard) = self.ivars().views.try_borrow_mut() else {
            return;
        };
        let Some(ref mut vw) = *guard else {
            return;
        };

        // Rows bind to file identity. Inserting a new top hit should move
        // the other visible rows rather than recreating all of their controls.
        let mut previous = HashMap::new();
        if reconcile {
            previous.extend(vw.mounted_rows.drain().map(|(_, view)| (view.hit(), view)));
        } else {
            vw.mounted_rows.retain(|pos, view| {
                let keep = range.contains(pos);
                if !keep {
                    view.removeFromSuperview();
                }
                keep
            });
        }

        let eng = self.ivars().session.borrow().version.clone();
        let pinyin_enabled = self.ivars().config.borrow().pinyin_enabled;
        let home_prefix = self.ivars().home_prefix.as_deref();
        let now_secs = unix_now();
        let lang = current_lang();
        let mtm = self.mtm();

        for (idx, hit) in hits_slice {
            if let Some(existing) = vw.mounted_rows.get(&idx) {
                existing.set_selected(selected_idx == Some(idx));
                continue;
            }
            let data = materialize_row(&eng, hit, &highlight_terms, pinyin_enabled, home_prefix);
            if let Some(existing) = previous.remove(&hit) {
                // The leading row has different separator geometry.
                if (existing.position() == 0) == (idx == 0)
                    && data.as_ref().is_some_and(|row| existing.displays(row))
                {
                    existing.relocate(idx);
                    existing.set_selected(selected_idx == Some(idx));
                    vw.mounted_rows.insert(idx, existing);
                    continue;
                }
                existing.removeFromSuperview();
            }
            if let Some(row_data) = data {
                let row_view = build_result_row(
                    idx,
                    &row_data,
                    list_w,
                    selected_idx == Some(idx),
                    now_secs,
                    lang,
                    mtm,
                );
                doc.addSubview(&row_view);
                vw.mounted_rows.insert(idx, row_view);
            }
        }
        for (_, view) in previous {
            view.removeFromSuperview();
        }
        drop(guard);
        self.update_result_hover();
    }

    pub(crate) fn update_result_hover(&self) {
        let (window, doc, clip) = {
            let Ok(guard) = self.ivars().views.try_borrow() else {
                return;
            };
            let Some(vw) = guard.as_ref() else { return };
            let (Some(doc), Some(clip)) = (&vw.doc_view, &vw.clip_view) else {
                return;
            };
            (vw.window.clone(), doc.clone(), clip.clone())
        };
        let hovered = if window.isKeyWindow() && window.isVisible() {
            let point = doc.convertPoint_fromView(window.mouseLocationOutsideOfEventStream(), None);
            crate::ui::results::hovered_row_at(
                point,
                clip.bounds(),
                doc.bounds().size.width,
                self.ivars()
                    .session
                    .try_borrow()
                    .map_or(0, |s| s.hits.len()),
            )
            .and_then(|idx| {
                self.ivars()
                    .views
                    .try_borrow()
                    .ok()?
                    .as_ref()?
                    .mounted_rows
                    .get(&idx)
                    .cloned()
            })
        } else {
            None
        };
        doc.set_hovered_row(hovered);
    }

    pub(super) fn discard_thumbnails(&self) {
        self.ivars().thumb_cache.borrow_mut().clear();
        self.ivars().active_thumbnail.take();
        self.ivars().thumb_request.take();
        self.ivars()
            .thumb_seq
            .set(self.ivars().thumb_seq.get().wrapping_add(1));
    }

    pub(super) fn refresh_inspector(&self) {
        let host = {
            let guard = self.ivars().views.borrow();
            let Some(ref vw) = *guard else {
                return;
            };
            let Some(ref host) = vw.inspector_host else {
                return;
            };
            host.clone()
        };

        let selected_row = self.selected_row_data();
        let row = selected_row.as_ref().filter(|r| {
            r.online
                && !r.is_dir
                && !r.is_dataless
                && !r.target.symlink
                && (r.category == crate::core::model::FileCategory::Image
                    || r.ext
                        .as_deref()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf")))
        });
        let backing_scale = host
            .window()
            .map_or(1.0, |window| window.backingScaleFactor());
        let pixels = thumbnail_pixel_size(host.bounds().size, backing_scale);
        let request = row.map(|r| ThumbnailRequest {
            key: format!(
                "{}:{}:{}:{}:{}:{}:{}",
                r.target.volume,
                r.hit.revision,
                r.hit.node_id,
                r.target.id.ino,
                r.mtime,
                r.size,
                r.full_path.display()
            ),
            pixels,
        });
        let changed = *self.ivars().thumb_request.borrow() != request;
        if changed {
            self.ivars().active_thumbnail.take();
            self.ivars().thumb_request.replace(request.clone());
            self.ivars()
                .thumb_seq
                .set(self.ivars().thumb_seq.get().wrapping_add(1));
        }
        let cached_thumb = request.as_ref().and_then(|r| {
            self.ivars()
                .active_thumbnail
                .borrow()
                .as_ref()
                .filter(|(active, _)| active == r)
                .map(|(_, image)| image.clone())
                .or_else(|| {
                    self.ivars()
                        .thumb_cache
                        .borrow_mut()
                        .get(&r.key, r.pixels)
                        .cloned()
                })
        });
        if changed
            && cached_thumb.is_none()
            && let (Some(row), Some(request)) = (row, request)
            && !self.ivars().thumb_running.replace(true)
        {
            let seq = self.ivars().thumb_seq.get();
            let target = row.target.clone();
            mistkit::app::background(
                self.mtm(),
                move || {
                    let identity = target.verify().ok()?;
                    let cg = mistkit::thumbnail::from_file(&target.path, request.pixels as i32)?;
                    if !identity.matches(&target.path) {
                        return None;
                    }
                    let w = objc2_core_graphics::CGImage::width(Some(&cg));
                    let h = objc2_core_graphics::CGImage::height(Some(&cg));
                    let bytes =
                        objc2_core_graphics::CGImage::bytes_per_row(Some(&cg)).saturating_mul(h);
                    Some((cg, w, h, bytes, request))
                },
                move |decoded, _| {
                    with_active_controller(|ctrl| {
                        ctrl.ivars().thumb_running.set(false);
                        if ctrl.ivars().thumb_seq.get() != seq {
                            if ctrl.ivars().thumb_request.take().is_some() {
                                ctrl.refresh_inspector();
                            }
                            return;
                        }
                        if let Some((cg, w, h, bytes, request)) = decoded {
                            let image = ns_image_from_cgimage(&cg, CGSize::new(w as f64, h as f64));
                            ctrl.ivars().thumb_cache.borrow_mut().insert(
                                &request.key,
                                request.pixels,
                                image.clone(),
                                bytes,
                            );
                            ctrl.ivars()
                                .active_thumbnail
                                .replace(Some((request, image)));
                            ctrl.refresh_inspector();
                        }
                    });
                },
            );
        }
        {
            let mut views = self.ivars().views.borrow_mut();
            let Some(vw) = views.as_mut() else { return };
            let shown_pixels = cached_thumb.as_ref().map(|_| pixels);
            if let Some((shown, thumbnail)) = &vw.inspector_content
                && *shown == selected_row
                && *thumbnail == shown_pixels
            {
                return;
            }
            vw.inspector_content = Some((selected_row.clone(), shown_pixels));
        }
        for child in host.subviews().to_vec() {
            child.removeFromSuperview();
        }
        let card = build_inspector_card(
            CGRect::new(CGPoint::ZERO, host.bounds().size),
            selected_row.as_ref(),
            cached_thumb.as_ref(),
            current_lang(),
            self,
            self.mtm(),
        );
        host.addSubview(&card);
    }

    pub(super) fn apply_search_result(
        &self,
        version: Arc<IndexEngine>,
        res: crate::core::query::SearchResult,
        reset_scroll: bool,
        opts: SearchOptions,
        now_secs: i64,
    ) {
        let preview_open = self.ivars().quick_look.is_visible();
        let previous_preview = preview_open.then(|| self.selected_row_data());
        let unchanged = {
            let mut sess = self.ivars().session.borrow_mut();
            sess.count_context = Some((opts, now_secs));
            if !reset_scroll
                && sess.invalid == res.invalid
                && sess.hits == res.hits
                && sess.total_matched == res.total_matched
                && sess.highlight_terms == res.highlight_terms
                && (sess.version.generation() == version.generation() || {
                    // IDs are immutable within their layout except for the
                    // modification time of directories and mount metadata.
                    let stable = |hit: &HitRef| {
                        let i = hit.volume_idx as usize;
                        let old = &sess.version.volumes[i];
                        let new = &version.volumes[i];
                        old.meta.online == new.meta.online
                            && old.meta.name == new.meta.name
                            && old.meta.mount_point == new.meta.mount_point
                            && old.node_mtime(hit.node_id) == new.node_mtime(hit.node_id)
                    };
                    let views = self.ivars().views.borrow();
                    views.as_ref().is_none_or(|v| {
                        v.mounted_rows
                            .keys()
                            .filter_map(|i| sess.hits.get(*i))
                            .all(stable)
                    }) && sess
                        .selected_idx
                        .and_then(|i| sess.hits.get(i))
                        .is_none_or(stable)
                })
            {
                sess.version = version;
                true
            } else {
                let prev_hit = sess.selected_idx.and_then(|i| sess.hits.get(i).copied());
                let next_sel = resolve_next_selection(
                    &res.hits,
                    prev_hit,
                    reset_scroll || sess.hits.is_empty(),
                )
                .or_else(|| {
                    let old = prev_hit?;
                    let before = sess.version.volumes.get(old.volume_idx as usize)?;
                    let id = before.node_identity(old.node_id);
                    if id.ino == 0 {
                        return None;
                    }
                    let path = before.reconstruct_path(old.node_id);
                    res.hits.iter().position(|hit| {
                        version
                            .volumes
                            .get(hit.volume_idx as usize)
                            .is_some_and(|v| {
                                v.meta.uuid == before.meta.uuid
                                    && v.node_identity(hit.node_id) == id
                                    && v.reconstruct_path(hit.node_id) == path
                            })
                    })
                });
                sess.invalid = res.invalid;
                sess.version = version;
                sess.hits = res.hits;
                sess.total_matched = res.total_matched;
                sess.elapsed_us = res.elapsed_us;
                sess.highlight_terms = res.highlight_terms;
                sess.selected_idx = next_sel;
                if reset_scroll {
                    sess.saved_scroll_y = 0.0;
                }
                false
            }
        };
        if unchanged {
            self.render_empty();

            self.refresh_scope_counts();
            return;
        }

        // Update scroll document height & stat label without tearing down the focused search field.
        let (count, total, elapsed_us) = {
            let sess = self.ivars().session.borrow();
            (sess.hits.len(), sess.total_matched, sess.elapsed_us)
        };
        self.render_empty();
        let stat_str = Self::format_stat_text(count, total, elapsed_us, current_lang());

        // Release the views borrow before changing the document geometry,
        // because `clip.scrollToPoint` synchronously fires `NSViewBoundsDidChangeNotification`
        // (`siftoTableScrolled:`) on the main thread!
        let scroll_handles = {
            let mut guard = self.ivars().views.borrow_mut();
            if let Some(ref mut vw) = *guard {
                if let Some(ref lbl) = vw.stat_label {
                    lbl.setStringValue(&ns(&stat_str));
                }
                match (&vw.scroll_view, &vw.doc_view, &vw.clip_view) {
                    (Some(s), Some(d), Some(c)) => Some((s.clone(), d.clone(), c.clone())),
                    _ => None,
                }
            } else {
                None
            }
        };

        if let Some((scroll, doc, clip)) = scroll_handles {
            let view_h = scroll.bounds().size.height;
            let cur_y = clip.bounds().origin.y;
            let w = doc.frame().size.width;
            let old_h = doc.frame().size.height;
            let new_h = ((count as f64) * ROW_HEIGHT + 8.0).max(view_h);
            let target_y = compute_scroll_after_refresh(cur_y, new_h, view_h, reset_scroll);
            if (new_h - old_h).abs() > 0.5 {
                doc.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(w, new_h)));
            }
            if reset_scroll || (clip.bounds().origin.y - target_y).abs() > 0.5 {
                clip.scrollToPoint(CGPoint::new(0.0, target_y));
                scroll.reflectScrolledClipView(&clip);
            }
        }

        self.sync_visible_rows(true);
        self.refresh_inspector();
        if let Some(previous) = previous_preview
            && previous != self.selected_row_data()
        {
            self.refresh_preview();
        }

        self.refresh_scope_counts();
    }
}
