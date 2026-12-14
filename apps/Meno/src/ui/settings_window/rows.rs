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
        let mut rows = self.ivars().file_rows.borrow_mut();
        if let Some(empty) = rows.empty.take() {
            empty.removeFromSuperview();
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

        let row_h = HEIGHT;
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
            rows.empty = Some(empty_lbl);
            rows.indices.clear();
            for item in &rows.pool {
                item.row.removeFromSuperview();
            }
            doc.scrollPoint(CGPoint::ZERO);
            return;
        }

        rows.reorder = query.is_empty() && matches!(filter, TypeFilter::All | TypeFilter::Enabled);
        rows.indices = visible_indices;
        for item in &mut rows.pool {
            item.position = None;
        }
        drop(cfg);
        if reset_scroll {
            doc.scrollPoint(CGPoint::ZERO);
        } else {
            let max_y = (total_h - content_h).max(0.0);
            doc.scrollPoint(CGPoint::new(0.0, prev_scroll.y.clamp(0.0, max_y)));
        }

        drop(rows);
        self.mount_file_rows();
    }

    pub(super) fn mount_file_rows(&self) {
        let iv = self.ivars();
        // A document resize synchronously sends a bounds change during a filter update.
        let Ok(mut rows) = iv.file_rows.try_borrow_mut() else {
            return;
        };
        let FileRows {
            indices,
            pool,
            reorder,
            ..
        } = &mut *rows;
        if indices.is_empty() {
            return;
        }
        let bounds = iv.list_scroll.contentView().bounds();
        let range = viewport(bounds.origin.y, bounds.size.height, indices.len());
        let count = range.len();
        let cfg = iv.config.borrow();
        let w = iv.list_doc_view.frame().size.width;
        let mtm = self.mtm();
        let lang = current_lang();
        while pool.len() < count {
            pool.push(TypeRow::new(self, mtm));
        }
        for item in &mut pool[count..] {
            item.row.removeFromSuperview();
            item.position = None;
        }
        for pos in range {
            let idx = indices[pos];
            let item = &mut pool[pos % count];
            if item.position == Some(pos) {
                continue;
            }
            let entry = &cfg.file_types[idx];
            if unsafe { item.row.superview() }.is_none() {
                iv.list_doc_view.addSubview(&item.row);
            }
            item.position = Some(pos);
            item.row.setFrame(rect(0., pos as f64 * HEIGHT, w, HEIGHT));
            item.line.setFrame(rect(14., HEIGHT - 0.5, w - 28., 0.5));
            item.line.setHidden(pos + 1 == indices.len());
            item.icon
                .setImage(Some(&icon_for_extension(&entry.extension, 24.)));
            set_file_type_title(
                &item.title,
                localized_type_name(entry, lang).as_ref(),
                &entry.extension,
            );
            item.subtitle
                .setStringValue(&NSString::from_str(&format_entry_subtitle(entry, lang)));
            let sz = item.toggle.frame().size;
            let x = w - sz.width - 16.;
            item.toggle
                .setFrame(rect(x, (HEIGHT - sz.height) / 2., sz.width, sz.height));
            item.toggle.setState(if entry.enabled {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
            item.toggle.setTag(idx as isize);
            let custom = entry.source == EntrySource::Custom;
            let actions = if *reorder { 46. } else { 0. } + if custom { 24. } else { 0. };
            item.actions
                .setFrame(rect(x - 8. - actions, 12., actions, 22.));
            for (btn, show, left, tip) in [
                (
                    &item.down,
                    *reorder,
                    actions - 23.,
                    lang.pick("下移顺序", "Move Down"),
                ),
                (
                    &item.up,
                    *reorder,
                    actions - 46.,
                    lang.pick("上移顺序", "Move Up"),
                ),
                (
                    &item.delete,
                    custom,
                    0.,
                    lang.pick("删除自定义类型", "Delete Custom Type"),
                ),
            ] {
                btn.setHidden(!show);
                btn.setTag(idx as isize);
                btn.setFrame(rect(left, 0., 21., 22.));
                btn.setToolTip(Some(&NSString::from_str(tip)));
            }
            item.up.setEnabled(pos > 0);
            item.down.setEnabled(pos + 1 < indices.len());
            let tw = (x - actions - 62.).max(140.);
            item.title.setFrame(rect(46., 6., tw, 17.));
            item.subtitle.setFrame(rect(46., 24.5, tw, 15.));
        }
    }
}

const HEIGHT: f64 = 46.;
fn viewport(y: f64, h: f64, len: usize) -> std::ops::Range<usize> {
    let start = ((y / HEIGHT).floor() as usize).saturating_sub(1).min(len);
    let end = (((y + h) / HEIGHT).ceil() as usize)
        .saturating_add(1)
        .min(len);
    start..end
}
fn rect(x: f64, y: f64, w: f64, h: f64) -> CGRect {
    CGRect::new(CGPoint::new(x, y), CGSize::new(w, h))
}
#[derive(Default)]
pub(super) struct FileRows {
    indices: Vec<usize>,
    pool: Vec<TypeRow>,
    reorder: bool,
    empty: Option<Retained<NSTextField>>,
}

struct TypeRow {
    position: Option<usize>,
    row: Retained<MenoHoverRowView>,
    line: Retained<crate::ui::widgets::MenoCardView>,
    icon: Retained<NSImageView>,
    title: Retained<NSTextField>,
    subtitle: Retained<NSTextField>,
    toggle: Retained<NSSwitch>,
    actions: Retained<MenoFlippedView>,
    down: Retained<NSButton>,
    up: Retained<NSButton>,
    delete: Retained<NSButton>,
}
impl TypeRow {
    fn new(owner: &MenoSettingsController, mtm: MainThreadMarker) -> Self {
        let row = MenoHoverRowView::new(rect(0., 0., 480., HEIGHT), mtm);
        let line = make_inset_separator(HEIGHT - 0.5, 480., mtm);
        row.addSubview(&line);
        let icon = NSImageView::initWithFrame(NSImageView::alloc(mtm), rect(14., 11., 24., 24.));
        icon.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        row.addSubview(&icon);
        let title = NSTextField::labelWithString(&NSString::from_str(""), mtm);
        let subtitle = make_label("", 11., false, true, mtm);
        row.addSubview(&title);
        row.addSubview(&subtitle);
        let toggle = NSSwitch::initWithFrame(NSSwitch::alloc(mtm), rect(0., 0., 38., 22.));
        toggle.setControlSize(NSControlSize::Small);
        toggle.sizeToFit();
        unsafe {
            toggle.setTarget(Some(owner));
            toggle.setAction(Some(objc2::sel!(menoToggleTypeSwitch:)));
        }
        row.addSubview(&toggle);
        let actions = MenoFlippedView::new(rect(0., 12., 70., 22.), mtm);
        let button = |symbol, selector| {
            let btn = make_symbol_icon_button(
                symbol,
                "",
                rect(0., 0., 21., 22.),
                0,
                owner,
                selector,
                mtm,
            );
            actions.addSubview(&btn);
            btn
        };
        let down = button("chevron.down", objc2::sel!(menoMoveDown:));
        let up = button("chevron.up", objc2::sel!(menoMoveUp:));
        let delete = button("trash", objc2::sel!(menoDeleteCustom:));
        row.addSubview(&actions);
        row.set_hover_reveal_view(actions.clone().into_super());
        Self {
            position: None,
            row,
            line,
            icon,
            title,
            subtitle,
            toggle,
            actions,
            up,
            down,
            delete,
        }
    }
}

#[test]
fn only_visible_rows_and_buffer_are_mounted() {
    assert_eq!(viewport(0., 460., 600), 0..11);
    assert_eq!(viewport(46. * 590., 460., 600), 589..600);
    assert_eq!(viewport(46. * 5.1, 460., 600), 4..17);
    assert!(viewport(0., 460., 0).is_empty());
}
