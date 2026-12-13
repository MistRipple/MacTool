use super::*;

impl ZipoWindowController {
    pub(super) fn build_archive_browser_ui(
        &self,
        listing: &ArchiveListing,
        rect: CGRect,
        mtm: MainThreadMarker,
    ) {
        let lang = current_lang();
        let w = rect.size.width;
        let h = rect.size.height;

        let root = ZipoCardView::new(rect, SurfaceStyle::Canvas, mtm);

        // 1. Frosted Top Toolbar (y: 0..84, leaving 28pt for macOS traffic lights)
        let toolbar = NSVisualEffectView::initWithFrame(
            NSVisualEffectView::alloc(mtm),
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w, 84.0)),
        );
        toolbar.setMaterial(NSVisualEffectMaterial::HeaderView);
        toolbar.setBlendingMode(NSVisualEffectBlendingMode::WithinWindow);
        toolbar.setState(NSVisualEffectState::FollowsWindowActiveState);
        let tb_inner = ZipoFlippedView::new(
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w, 84.0)),
            mtm,
        );

        let archive_name = listing
            .archive_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "Archive".to_string());
        let win_title = make_label(
            &archive_name,
            CGRect::new(
                CGPoint::new(120.0, 10.0),
                CGSize::new((w - 300.0).max(200.0), 20.0),
            ),
            &NSFont::systemFontOfSize_weight(13.5, 0.45),
            &NSColor::labelColor(),
            NSTextAlignment::Center,
            mtm,
        );

        // Format badge pill (+ ReadOnly or Encrypted badge)
        let badge_text = if listing.format == ArchiveFormat::Rar {
            lang.pick("RAR · 只读", "RAR · Read-Only")
        } else {
            listing.format.display_name()
        };
        let badge_w = if listing.format == ArchiveFormat::Rar {
            92.0
        } else {
            64.0
        };
        let fmt_pill = ZipoCardView::new(
            CGRect::new(
                CGPoint::new(w - badge_w - 18.0, 8.0),
                CGSize::new(badge_w, 20.0),
            ),
            SurfaceStyle::PillBadge,
            mtm,
        );
        let fmt_lbl = make_label(
            badge_text,
            CGRect::new(CGPoint::new(4.0, 2.0), CGSize::new(badge_w - 8.0, 16.0)),
            &NSFont::systemFontOfSize_weight(10.5, 0.35),
            &NSColor::controlAccentColor(),
            NSTextAlignment::Center,
            mtm,
        );
        fmt_pill.addSubview(&fmt_lbl);
        tb_inner.addSubview(&fmt_pill);

        if listing.has_encrypted_entries || listing.headers_encrypted {
            let enc_w = 76.0;
            let lock_pill = ZipoCardView::new(
                CGRect::new(
                    CGPoint::new(w - badge_w - enc_w - 26.0, 8.0),
                    CGSize::new(enc_w, 20.0),
                ),
                SurfaceStyle::LockBadge,
                mtm,
            );
            let lock_lbl = make_label(
                lang.pick("已加密", "Encrypted"),
                CGRect::new(CGPoint::new(4.0, 2.0), CGSize::new(enc_w - 8.0, 16.0)),
                &NSFont::systemFontOfSize_weight(10.5, 0.35),
                &NSColor::systemOrangeColor(),
                NSTextAlignment::Center,
                mtm,
            );
            lock_pill.addSubview(&lock_lbl);
            tb_inner.addSubview(&lock_pill);
        }

        // Toolbar action buttons (y: 42)
        let btn_y = 42.0;
        let smart_btn = make_toolbar_button(
            lang.pick("智能解压", "Smart Extract"),
            "tray.and.arrow.up.fill",
            lang.pick(
                "自动判断根目录结构并解压到当前目录 (⌘E)",
                "Smart extract next to archive (⌘E)",
            ),
            CGRect::new(CGPoint::new(16.0, btn_y), CGSize::new(112.0, 30.0)),
            self,
            objc2::sel!(zipoSmartExtract:),
            true,
            mtm,
        );
        let extract_to_btn = make_toolbar_button(
            lang.pick("解压到…", "Extract To…"),
            "folder.badge.plus",
            lang.pick("选择目标文件夹解压全部文件", "Choose destination folder"),
            CGRect::new(CGPoint::new(136.0, btn_y), CGSize::new(98.0, 30.0)),
            self,
            objc2::sel!(zipoExtractToFolder:),
            false,
            mtm,
        );
        let selected_count = self.ivars().selected_paths.borrow().len();
        let sel_btn_title = if selected_count > 0 {
            format!("{} ({selected_count})", lang.pick("提取选中", "Extract"))
        } else {
            lang.pick("提取选中", "Extract Selected").to_string()
        };
        let extract_sel_btn = make_toolbar_button(
            &sel_btn_title,
            "checkmark.circle",
            lang.pick("仅解压列表中已选中的项目", "Extract only selected items"),
            CGRect::new(CGPoint::new(242.0, btn_y), CGSize::new(112.0, 30.0)),
            self,
            objc2::sel!(zipoExtractSelected:),
            false,
            mtm,
        );
        extract_sel_btn.setEnabled(selected_count > 0);
        *self.ivars().extract_sel_btn.borrow_mut() = Some(extract_sel_btn.clone());
        let new_btn = make_toolbar_button(
            lang.pick("加密压缩", "Compress"),
            "lock.doc",
            lang.pick("新建压缩包 (⌘N)", "Create new archive (⌘N)"),
            CGRect::new(CGPoint::new(362.0, btn_y), CGSize::new(96.0, 30.0)),
            self,
            objc2::sel!(zipoNewCompressBtn:),
            false,
            mtm,
        );

        let search_w = (w - 520.0).clamp(140.0, 260.0);
        let search_field = NSSearchField::initWithFrame(
            NSSearchField::alloc(mtm),
            CGRect::new(
                CGPoint::new(w - search_w - 52.0, btn_y + 2.0),
                CGSize::new(search_w, 26.0),
            ),
        );
        search_field.setPlaceholderString(Some(&NSString::from_str(
            lang.pick("搜索包内文件…", "Search entries…"),
        )));
        search_field.setStringValue(&NSString::from_str(&self.ivars().search_query.borrow()));
        unsafe {
            search_field.setTarget(Some(self));
            search_field.setAction(Some(objc2::sel!(zipoSearchChanged:)));
        }
        *self.ivars().search_field.borrow_mut() = Some(search_field.clone());

        let gear_btn = make_icon_button(
            "gearshape",
            lang.pick("偏好设置 (⌘,)", "Settings (⌘,)"),
            CGRect::new(CGPoint::new(w - 42.0, btn_y + 1.0), CGSize::new(28.0, 28.0)),
            self,
            objc2::sel!(zipoOpenSettingsBtn:),
            mtm,
        );

        tb_inner.addSubview(&win_title);
        tb_inner.addSubview(&smart_btn);
        tb_inner.addSubview(&extract_to_btn);
        tb_inner.addSubview(&extract_sel_btn);
        tb_inner.addSubview(&new_btn);
        tb_inner.addSubview(&search_field);
        tb_inner.addSubview(&gear_btn);
        toolbar.addSubview(&tb_inner);

        let sep_top = ZipoCardView::new(
            CGRect::new(CGPoint::new(0.0, 84.0), CGSize::new(w, 0.5)),
            SurfaceStyle::Hairline,
            mtm,
        );

        // 2. Breadcrumb & Column Header (y: 85..144)
        let cur_dir = self.ivars().current_dir.borrow().clone();
        let query = self.ivars().search_query.borrow().clone();
        let up_btn = make_push_button(
            lang.pick("← 上级", "← Up"),
            CGRect::new(CGPoint::new(16.0, 92.0), CGSize::new(72.0, 24.0)),
            self,
            objc2::sel!(zipoNavigateUp:),
            false,
            mtm,
        );
        up_btn.setEnabled(!cur_dir.is_empty());

        let breadcrumb_text = if !query.trim().is_empty() {
            match lang {
                Lang::Zh => format!("搜索结果：“{}”", query.trim()),
                Lang::En => format!("Search results for \"{}\"", query.trim()),
            }
        } else if cur_dir.is_empty() {
            lang.pick("根目录 /", "Root /").to_string()
        } else {
            format!("/ {cur_dir}")
        };
        let breadcrumb_lbl = make_label(
            &breadcrumb_text,
            CGRect::new(CGPoint::new(96.0, 95.0), CGSize::new(w - 116.0, 18.0)),
            &NSFont::systemFontOfSize_weight(12.0, 0.2),
            &NSColor::secondaryLabelColor(),
            NSTextAlignment::Left,
            mtm,
        );

        // Shared pixel-aligned column layout between header bar and list rows
        let list_w = w - 28.0;
        let row_origin_x = 14.0; // scroll_view.x (10) + row_view.x (4)
        let size_x_in_row = list_w - 332.0;
        let method_x_in_row = list_w - 242.0;
        let date_x_in_row = list_w - 140.0;

        // Column header bar (y: 120..144) with Select-All checkbox
        let select_all_chk = NSButton::initWithFrame(
            NSButton::alloc(mtm),
            CGRect::new(
                CGPoint::new(row_origin_x + 8.0, 121.0),
                CGSize::new(18.0, 18.0),
            ),
        );
        select_all_chk.setButtonType(NSButtonType::Switch);
        select_all_chk.setTitle(&NSString::from_str(""));
        select_all_chk.setToolTip(Some(&NSString::from_str(
            lang.pick("全选 / 取消全选", "Select All / Deselect All"),
        )));
        unsafe {
            select_all_chk.setTarget(Some(self));
            select_all_chk.setAction(Some(objc2::sel!(zipoToggleSelectAll:)));
        }
        *self.ivars().select_all_chk.borrow_mut() = Some(select_all_chk.clone());

        let col_name = make_label(
            lang.pick("名称", "Name"),
            CGRect::new(
                CGPoint::new(row_origin_x + 50.0, 122.0),
                CGSize::new(w - 400.0, 16.0),
            ),
            &NSFont::systemFontOfSize_weight(11.0, 0.3),
            &NSColor::tertiaryLabelColor(),
            NSTextAlignment::Left,
            mtm,
        );
        let col_size = make_label(
            lang.pick("大小", "Size"),
            CGRect::new(
                CGPoint::new(row_origin_x + size_x_in_row, 122.0),
                CGSize::new(82.0, 16.0),
            ),
            &NSFont::systemFontOfSize_weight(11.0, 0.3),
            &NSColor::tertiaryLabelColor(),
            NSTextAlignment::Right,
            mtm,
        );
        let col_method = make_label(
            lang.pick("算法", "Method"),
            CGRect::new(
                CGPoint::new(row_origin_x + method_x_in_row, 122.0),
                CGSize::new(96.0, 16.0),
            ),
            &NSFont::systemFontOfSize_weight(11.0, 0.3),
            &NSColor::tertiaryLabelColor(),
            NSTextAlignment::Left,
            mtm,
        );
        let col_date = make_label(
            lang.pick("修改时间", "Modified"),
            CGRect::new(
                CGPoint::new(row_origin_x + date_x_in_row, 122.0),
                CGSize::new(112.0, 16.0),
            ),
            &NSFont::systemFontOfSize_weight(11.0, 0.3),
            &NSColor::tertiaryLabelColor(),
            NSTextAlignment::Right,
            mtm,
        );
        let sep_hdr = ZipoCardView::new(
            CGRect::new(CGPoint::new(14.0, 142.0), CGSize::new(w - 28.0, 0.5)),
            SurfaceStyle::Hairline,
            mtm,
        );

        // 3. Scrollable Entries Table (y: 145 .. h - 38)
        let rows = build_display_rows(&listing.entries, &cur_dir, &query);
        self.ivars().anchor_row.set(None);
        self.ivars().row_controls.borrow_mut().clear();

        let scroll_h = (h - 145.0 - 38.0).max(160.0);
        let scroll_view = NSScrollView::initWithFrame(
            NSScrollView::alloc(mtm),
            CGRect::new(CGPoint::new(10.0, 145.0), CGSize::new(w - 20.0, scroll_h)),
        );
        scroll_view.setHasVerticalScroller(true);
        scroll_view.setDrawsBackground(false);

        let row_h = table::HEIGHT;
        let doc_h = ((rows.len() as f64) * row_h + 12.0).max(scroll_h);
        let doc_view = ZipoFlippedView::new(
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(list_w, doc_h)),
            mtm,
        );

        if rows.is_empty() {
            let empty_lbl = make_label(
                lang.pick("当前目录为空或无匹配项", "No matching items in this folder"),
                CGRect::new(CGPoint::new(20.0, 48.0), CGSize::new(list_w - 40.0, 22.0)),
                &NSFont::systemFontOfSize(13.0),
                &NSColor::tertiaryLabelColor(),
                NSTextAlignment::Center,
                mtm,
            );
            doc_view.addSubview(&empty_lbl);
        }
        self.ivars().rows.replace(rows);
        scroll_view.setDocumentView(Some(&doc_view));
        self.attach_table(&scroll_view);
        self.sync_selection_visuals();

        // 4. Bottom Status Bar (y: h - 36 .. h)
        let sep_btm = ZipoCardView::new(
            CGRect::new(CGPoint::new(0.0, h - 36.0), CGSize::new(w, 0.5)),
            SurfaceStyle::Hairline,
            mtm,
        );
        let status_slot = InlineFeedbackSlot::new(
            CGRect::new(CGPoint::new(16.0, h - 27.0), CGSize::new(16.0, 16.0)),
            "archivebox",
            mtm,
        );
        let status_label = make_label(
            &build_status_summary(listing),
            CGRect::new(CGPoint::new(40.0, h - 26.0), CGSize::new(w - 56.0, 16.0)),
            &NSFont::systemFontOfSize(11.5),
            &NSColor::secondaryLabelColor(),
            NSTextAlignment::Left,
            mtm,
        );
        root.addSubview(status_slot.view());
        root.addSubview(&status_label);
        *self.ivars().status_slot.borrow_mut() = Some(status_slot);
        *self.ivars().status_label.borrow_mut() = Some(status_label);

        root.addSubview(&toolbar);
        root.addSubview(&sep_top);
        root.addSubview(&up_btn);
        root.addSubview(&breadcrumb_lbl);
        root.addSubview(&select_all_chk);
        root.addSubview(&col_name);
        root.addSubview(&col_size);
        root.addSubview(&col_method);
        root.addSubview(&col_date);
        root.addSubview(&sep_hdr);
        root.addSubview(&scroll_view);
        root.addSubview(&sep_btm);

        let drop_overlay = ZipoDropView::new(
            rect,
            None,
            |paths| {
                if let Some(mtm2) = MainThreadMarker::new() {
                    handle_dropped_paths(paths, mtm2);
                }
            },
            mtm,
        );
        drop_overlay.addSubview(&root);
        self.ivars().window.setContentView(Some(&drop_overlay));
    }
}
