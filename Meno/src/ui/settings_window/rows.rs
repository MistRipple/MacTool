use super::*;

impl MenoSettingsController {
    pub(super) fn update_counts_and_previews(&self) {
        let lang = current_lang();
        let cfg = self.ivars().config.borrow();
        let enabled_items: Vec<(String, String)> = cfg
            .file_types
            .iter()
            .filter(|e| e.enabled)
            .map(|e| {
                (
                    localized_type_name(e, lang).into_owned(),
                    e.extension.clone(),
                )
            })
            .collect();
        let enabled = enabled_items.len();
        let total = cfg.file_types.len();
        let custom = cfg
            .file_types
            .iter()
            .filter(|e| e.source == EntrySource::Custom)
            .count();

        self.ivars()
            .sidebar_badge
            .setStringValue(&NSString::from_str(&format!("{enabled}")));

        let popup = &self.ivars().filter_popup;
        if let Some(item0) = popup.itemAtIndex(0) {
            item0.setTitle(&NSString::from_str(&format!(
                "{} ({total})",
                lang.pick("全部", "All")
            )));
        }
        if let Some(item1) = popup.itemAtIndex(1) {
            item1.setTitle(&NSString::from_str(&format!(
                "{} ({enabled})",
                lang.pick("已启用", "Enabled")
            )));
        }
        if let Some(item2) = popup.itemAtIndex(2) {
            item2.setTitle(&NSString::from_str(&format!(
                "{} ({custom})",
                lang.pick("自定义", "Custom")
            )));
        }
        popup.synchronizeTitleAndSelectedItem();

        self.ivars()
            .preview_submenu
            .update_sample_items(&enabled_items, lang);
        self.ivars()
            .preview_flat
            .update_sample_items(&enabled_items, lang);
    }

    pub(super) fn rebuild_file_type_rows(&self, reset_scroll: bool) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let lang = current_lang();
        self.update_counts_and_previews();

        clear_active_hover_row();
        let prev_scroll = self.ivars().list_scroll.contentView().bounds().origin;
        let doc = &self.ivars().list_doc_view;
        let existing_subviews = doc.subviews();
        for sub in existing_subviews.iter() {
            sub.removeFromSuperview();
        }

        let cfg = self.ivars().config.borrow();
        let filter = self.ivars().type_filter.get();
        let query = self.ivars().search_query.borrow().clone();

        let visible_indices: Vec<usize> = cfg
            .file_types
            .iter()
            .enumerate()
            .filter(|(_, e)| match filter {
                TypeFilter::All => true,
                TypeFilter::Enabled => e.enabled,
                TypeFilter::Custom => e.source == EntrySource::Custom,
            })
            .filter(|(_, e)| {
                if query.is_empty() {
                    return true;
                }
                let loc_name = localized_type_name(e, lang);
                e.display_name.to_ascii_lowercase().contains(&query)
                    || loc_name.to_ascii_lowercase().contains(&query)
                    || e.extension.to_ascii_lowercase().contains(&query)
                    || e.app_name.as_deref().is_some_and(|a| {
                        a.to_ascii_lowercase().contains(&query)
                            || localized_app_name(a, lang)
                                .to_ascii_lowercase()
                                .contains(&query)
                    })
            })
            .map(|(i, _)| i)
            .collect();

        let row_h = 46.0;
        let doc_w = self.ivars().list_scroll.contentSize().width;
        let content_h = self.ivars().list_scroll.contentSize().height;
        let total_h = ((visible_indices.len() as f64) * row_h).max(content_h);
        doc.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(doc_w, total_h)));

        if visible_indices.is_empty() {
            let empty_lbl = make_label(
                if filter == TypeFilter::Custom {
                    lang.pick(
                        "暂无自定义类型，点击右上角「+」即可添加",
                        "No custom types yet — click “+” above to add one",
                    )
                } else {
                    lang.pick("未找到匹配的文件类型", "No matching file types")
                },
                12.5,
                false,
                true,
                mtm,
            );
            empty_lbl.setAlignment(NSTextAlignment::Center);
            empty_lbl.setFrame(CGRect::new(
                CGPoint::new(20.0, (content_h - 18.0) * 0.45),
                CGSize::new(doc_w - 40.0, 18.0),
            ));
            doc.addSubview(&empty_lbl);
            doc.scrollPoint(CGPoint::ZERO);
            return;
        }

        let target: &AnyObject = self;
        let reorder_enabled =
            query.is_empty() && matches!(filter, TypeFilter::All | TypeFilter::Enabled);
        let visible_count = visible_indices.len();

        for (visual_pos, &idx) in visible_indices.iter().enumerate() {
            let entry = &cfg.file_types[idx];
            let y = (visual_pos as f64) * row_h;

            let row = MenoHoverRowView::new(
                CGRect::new(CGPoint::new(0.0, y), CGSize::new(doc_w, row_h)),
                mtm,
            );

            if visual_pos + 1 < visible_count {
                row.addSubview(&make_inset_separator(row_h - 0.5, doc_w, mtm));
            }

            let icon = icon_for_extension(&entry.extension, 24.0);
            let icon_view = NSImageView::imageViewWithImage(&icon, mtm);
            icon_view.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            icon_view.setFrame(CGRect::new(
                CGPoint::new(14.0, 11.0),
                CGSize::new(24.0, 24.0),
            ));
            row.addSubview(&icon_view);

            let display = localized_type_name(entry, lang);
            let name_lbl = make_file_type_title_label(display.as_ref(), &entry.extension, mtm);
            row.addSubview(&name_lbl);

            let subtitle = format_entry_subtitle(entry, lang);
            let sub_lbl = make_label(&subtitle, 11.0, false, true, mtm);
            row.addSubview(&sub_lbl);

            let toggle = NSSwitch::initWithFrame(
                NSSwitch::alloc(mtm),
                CGRect::new(CGPoint::ZERO, CGSize::new(38.0, 22.0)),
            );
            toggle.setControlSize(NSControlSize::Small);
            toggle.sizeToFit();
            let sw_sz = toggle.frame().size;
            let toggle_x = doc_w - sw_sz.width - 16.0;
            toggle.setFrame(CGRect::new(
                CGPoint::new(toggle_x, (row_h - sw_sz.height) * 0.5),
                sw_sz,
            ));
            toggle.setState(if entry.enabled {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
            toggle.setTag(idx as isize);
            unsafe {
                toggle.setTarget(Some(target));
                toggle.setAction(Some(objc2::sel!(menoToggleTypeSwitch:)));
            }
            row.addSubview(&toggle);

            let mut action_w = 0.0;
            if reorder_enabled {
                action_w += 46.0;
            }
            if entry.source == EntrySource::Custom {
                action_w += 24.0;
            }

            let mut text_right_edge = toggle_x - 10.0;
            if action_w > 0.0 {
                let actions_x = toggle_x - 8.0 - action_w;
                text_right_edge = actions_x - 8.0;
                let action_box = MenoFlippedView::new(
                    CGRect::new(CGPoint::new(actions_x, 12.0), CGSize::new(action_w, 22.0)),
                    mtm,
                );

                let mut cursor = action_w;
                if reorder_enabled {
                    cursor -= 23.0;
                    let down_btn = make_symbol_icon_button(
                        "chevron.down",
                        lang.pick("下移顺序", "Move Down"),
                        CGRect::new(CGPoint::new(cursor, 0.0), CGSize::new(21.0, 22.0)),
                        idx as isize,
                        target,
                        objc2::sel!(menoMoveDown:),
                        mtm,
                    );
                    down_btn.setEnabled(visual_pos + 1 < visible_count);
                    action_box.addSubview(&down_btn);

                    cursor -= 23.0;
                    let up_btn = make_symbol_icon_button(
                        "chevron.up",
                        lang.pick("上移顺序", "Move Up"),
                        CGRect::new(CGPoint::new(cursor, 0.0), CGSize::new(21.0, 22.0)),
                        idx as isize,
                        target,
                        objc2::sel!(menoMoveUp:),
                        mtm,
                    );
                    up_btn.setEnabled(visual_pos > 0);
                    action_box.addSubview(&up_btn);
                }

                if entry.source == EntrySource::Custom {
                    cursor -= 24.0;
                    let del_btn = make_symbol_icon_button(
                        "trash",
                        lang.pick("删除自定义类型", "Delete Custom Type"),
                        CGRect::new(CGPoint::new(cursor, 0.0), CGSize::new(21.0, 22.0)),
                        idx as isize,
                        target,
                        objc2::sel!(menoDeleteCustom:),
                        mtm,
                    );
                    action_box.addSubview(&del_btn);
                }

                row.addSubview(&action_box);
                row.set_hover_reveal_view(action_box.into_super());
            }

            let text_max_w = (text_right_edge - 46.0).max(140.0);
            name_lbl.setFrame(CGRect::new(
                CGPoint::new(46.0, 6.0),
                CGSize::new(text_max_w, 17.0),
            ));
            sub_lbl.setFrame(CGRect::new(
                CGPoint::new(46.0, 24.5),
                CGSize::new(text_max_w, 15.0),
            ));

            doc.addSubview(&row);
        }

        if reset_scroll {
            doc.scrollPoint(CGPoint::ZERO);
        } else {
            let max_y = (total_h - content_h).max(0.0);
            doc.scrollPoint(CGPoint::new(0.0, prev_scroll.y.clamp(0.0, max_y)));
        }
    }
}
