use super::*;

impl SettingsWindowController {
    pub(super) fn build_history_tab(
        &self,
        lang: Lang,
        pal: ThemePalette,
        mtm: MainThreadMarker,
    ) -> f64 {
        let snap = self.snapshot.borrow();
        let s = snap.settings.clone();
        let pinboards = snap.pinboards.clone();
        let stats = snap.db_stats;
        let disk_bytes = snap.disk_bytes;
        drop(snap);

        let mut y = 24.0;
        self.add_heading(
            lang.t("历史保留与分组收藏夹", "History & Pinboards"),
            y,
            pal,
            mtm,
        );
        y += 38.0;

        let card = self.make_card(y, ROW_H * 4.0, pal, mtm);
        let max_idx = match s.max_items {
            0..=200 => 0,
            201..=500 => 1,
            501..=1000 => 2,
            _ => 3,
        };
        self.add_popup_row(
            &card,
            lang.t("历史记录最大保留条数", "Maximum history items"),
            lang.t(
                "已置顶与 Pinboard 分组条目始终豁免淘汰",
                "Pinned items and Pinboards are always exempt",
            ),
            &[
                lang.t("200 条", "200 items"),
                lang.t("500 条（推荐）", "500 items (Recommended)"),
                lang.t("1,000 条", "1,000 items"),
                lang.t("5,000 条", "5,000 items"),
            ],
            max_idx,
            0.0,
            pal,
            ControlAction::ChangeMaxItems,
            mtm,
        );
        self.add_hairline(&card, ROW_H, pal, mtm);
        let img_idx = match s.max_image_disk_mb {
            0..=200 => 0,
            201..=500 => 1,
            501..=1024 => 2,
            _ => 3,
        };
        let storage_sub = match lang {
            Lang::Zh => format!(
                "当前共 {} 条（置顶 {} / 图片 {}），本地占用 {}",
                stats.total_items,
                stats.pinned_items,
                stats.image_items,
                format_byte_size(disk_bytes as i64)
            ),
            Lang::En => format!(
                "{} items ({} pinned / {} images), using {}",
                stats.total_items,
                stats.pinned_items,
                stats.image_items,
                format_byte_size(disk_bytes as i64)
            ),
        };
        self.add_popup_row(
            &card,
            lang.t("图片缓存磁盘上限", "Image disk cache limit"),
            &storage_sub,
            &[
                "200 MB",
                lang.t("500 MB（推荐）", "500 MB (Recommended)"),
                "1 GB",
                "2 GB",
            ],
            img_idx,
            ROW_H,
            pal,
            ControlAction::ChangeMaxImageMb,
            mtm,
        );
        self.add_hairline(&card, ROW_H * 2.0, pal, mtm);
        let exp_idx = match s.expire_days {
            0 => 0,
            1..=7 => 1,
            8..=30 => 2,
            _ => 3,
        };
        self.add_popup_row(
            &card,
            lang.t("按天数自动清理旧记录", "Auto-expire older items"),
            lang.t(
                "超过指定天数未使用的普通记录将自动回收",
                "Automatically removes unused unpinned items after N days",
            ),
            &[
                lang.t("不按天过期（推荐）", "Never expire (Recommended)"),
                lang.t("7 天", "7 days"),
                lang.t("30 天", "30 days"),
                lang.t("90 天", "90 days"),
            ],
            exp_idx,
            ROW_H * 2.0,
            pal,
            ControlAction::ChangeExpireDays,
            mtm,
        );
        self.add_hairline(&card, ROW_H * 3.0, pal, mtm);
        self.add_switch_row(
            &card,
            lang.t(
                "清空历史时同步清空系统剪贴板",
                "Also clear system clipboard on Clear",
            ),
            lang.t(
                "避免清空历史后顺手按 ⌘V 仍贴出最后一条敏感内容",
                "Prevents accidentally pasting the last sensitive item after clearing",
            ),
            s.clear_system_pasteboard_on_clear,
            ROW_H * 3.0,
            pal,
            ControlAction::ToggleClearSystemPb,
            mtm,
        );
        self.detail_doc.addSubview(&card);
        y += ROW_H * 4.0 + 16.0;

        // Pinboards management card
        let pb_rows_h = if pinboards.is_empty() {
            42.0
        } else {
            pinboards.len() as f64 * 36.0 + 8.0
        };
        let pb_card = self.make_card(y, 48.0 + pb_rows_h, pal, mtm);
        let pb_title = match lang {
            Lang::Zh => format!("自定义分组收藏夹（Pinboards · 共 {} 个）", pinboards.len()),
            Lang::En => format!("Pinboards ({})", pinboards.len()),
        };
        let pb_lbl = make_label(
            &pb_title,
            CGRect::new(CGPoint::new(16.0, 14.0), CGSize::new(250.0, 18.0)),
            13.0,
            unsafe { NSFontWeightSemibold },
            &ThemePalette::color(pal.text_primary),
            mtm,
        );
        pb_card.addSubview(&pb_lbl);

        let add_pb = make_pill_button(
            lang.t("+ 新建分组", "+ New Board"),
            CGRect::new(CGPoint::new(CARD_W - 214.0, 11.0), CGSize::new(92.0, 26.0)),
            pal.accent_bg,
            &NSColor::whiteColor(),
            11.5,
            unsafe { NSFontWeightSemibold },
            7.0,
            mtm,
        );
        self.wire_control(&add_pb, ControlAction::CreatePinboard);
        pb_card.addSubview(&add_pb);

        let clear_btn = make_pill_button(
            lang.t("清空未置顶", "Clear History"),
            CGRect::new(CGPoint::new(CARD_W - 114.0, 11.0), CGSize::new(98.0, 26.0)),
            pal.danger_bg,
            &NSColor::whiteColor(),
            11.5,
            unsafe { NSFontWeightMedium },
            7.0,
            mtm,
        );
        self.wire_control(&clear_btn, ControlAction::ClearHistory);
        pb_card.addSubview(&clear_btn);
        self.add_hairline(&pb_card, 46.0, pal, mtm);

        if pinboards.is_empty() {
            let empty = make_label(
                lang.t(
                    "尚未创建分组；新建分组后可在浮窗顶部一键筛选，组内条目永不自动淘汰。",
                    "No pinboards yet. Items added to a pinboard are protected from auto-cleanup.",
                ),
                CGRect::new(CGPoint::new(16.0, 58.0), CGSize::new(CARD_W - 32.0, 18.0)),
                11.5,
                unsafe { NSFontWeightRegular },
                &ThemePalette::color(pal.text_secondary),
                mtm,
            );
            pb_card.addSubview(&empty);
        } else {
            let mut ry = 54.0;
            for pb in &pinboards {
                let row_lbl = make_label(
                    &format!("● {}", pb.name),
                    CGRect::new(
                        CGPoint::new(16.0, ry + 4.0),
                        CGSize::new(CARD_W - 96.0, 18.0),
                    ),
                    12.5,
                    unsafe { NSFontWeightMedium },
                    &ThemePalette::color(pal.text_primary),
                    mtm,
                );
                pb_card.addSubview(&row_lbl);
                let del_btn = make_pill_button(
                    lang.t("删除", "Delete"),
                    CGRect::new(
                        CGPoint::new(CARD_W - 72.0, ry + 1.0),
                        CGSize::new(56.0, 24.0),
                    ),
                    pal.surface_pill,
                    &ThemePalette::color(pal.danger_text),
                    11.0,
                    unsafe { NSFontWeightMedium },
                    6.0,
                    mtm,
                );
                self.wire_control(&del_btn, ControlAction::DeletePinboard(pb.id));
                pb_card.addSubview(&del_btn);
                ry += 36.0;
            }
        }
        self.detail_doc.addSubview(&pb_card);
        y += 48.0 + pb_rows_h + 28.0;
        y
    }

    pub(super) fn build_privacy_tab(
        &self,
        lang: Lang,
        pal: ThemePalette,
        mtm: MainThreadMarker,
    ) -> f64 {
        let s = self.snapshot.borrow().settings.clone();
        let mut y = 24.0;
        self.add_heading(
            lang.t("隐私防护与应用黑名单", "Privacy & Ignored Apps"),
            y,
            pal,
            mtm,
        );
        y += 38.0;

        let card1 = self.make_card(y, ROW_H * 2.0, pal, mtm);
        self.add_switch_row(
            &card1,
            lang.t("忽略密码管理器", "Ignore password managers"),
            lang.t(
                "包括 Apple 密码、1Password、Bitwarden 和 KeePassXC",
                "Includes Apple Passwords, 1Password, Bitwarden and KeePassXC",
            ),
            s.ignore_password_managers,
            0.0,
            pal,
            ControlAction::ToggleIgnorePasswordManagers,
            mtm,
        );
        self.add_hairline(&card1, ROW_H, pal, mtm);
        let order_idx = match s.stack_order {
            StackOrder::Fifo => 0,
            StackOrder::Lifo => 1,
        };
        self.add_popup_row(
            &card1,
            lang.t("连续粘贴队列默认出队顺序", "Default Paste Stack order"),
            lang.t(
                "开启队列后，复制自动入队，按队列热键依次贴出",
                "Controls whether queued items paste first-in or last-in",
            ),
            &[
                lang.t("先进先出（FIFO 顺序）", "FIFO (First In, First Out)"),
                lang.t("后进先出（LIFO 倒序）", "LIFO (Last In, First Out)"),
            ],
            order_idx,
            ROW_H,
            pal,
            ControlAction::ChangeStackOrder,
            mtm,
        );
        self.detail_doc.addSubview(&card1);
        y += ROW_H * 2.0 + 16.0;

        let privacy_note = make_multiline_label(
            lang.t(
                "始终跳过标为机密或临时的内容。macOS 有时不提供写入者身份。启用应用规则后，切换应用时或已忽略应用运行期间，会跳过来源不明的复制。其他稳定期间可匿名记录。部分后台辅助进程无法关联到所属应用。",
                "Concealed and transient items are always skipped. macOS may omit the writer. With app rules on, unidentified copies are skipped during app switches or while an ignored app is running. Other stable copies may be saved without a source. Some background helpers cannot be linked to their app.",
            ),
            CGRect::new(CGPoint::new(PAD, y), CGSize::new(CARD_W, 82.0)),
            11.5,
            unsafe { NSFontWeightRegular },
            &ThemePalette::color(pal.text_secondary),
            5,
            mtm,
        );
        self.detail_doc.addSubview(&privacy_note);
        y += 90.0;

        let list_h = if s.ignored_bundle_ids.is_empty() {
            42.0
        } else {
            s.ignored_bundle_ids.len() as f64 * 36.0 + 8.0
        };
        let card2 = self.make_card(y, 48.0 + list_h, pal, mtm);
        let title_txt = match lang {
            Lang::Zh => format!("自定义忽略应用列表（共 {} 个）", s.ignored_bundle_ids.len()),
            Lang::En => format!("Custom Ignored Apps ({})", s.ignored_bundle_ids.len()),
        };
        let lbl = make_label(
            &title_txt,
            CGRect::new(CGPoint::new(16.0, 14.0), CGSize::new(300.0, 18.0)),
            13.0,
            unsafe { NSFontWeightSemibold },
            &ThemePalette::color(pal.text_primary),
            mtm,
        );
        card2.addSubview(&lbl);

        let pick_btn = make_pill_button(
            lang.t("+ 选择应用…", "+ Add App…"),
            CGRect::new(CGPoint::new(CARD_W - 116.0, 11.0), CGSize::new(100.0, 26.0)),
            pal.accent_bg,
            &NSColor::whiteColor(),
            11.5,
            unsafe { NSFontWeightSemibold },
            7.0,
            mtm,
        );
        self.wire_control(&pick_btn, ControlAction::PickIgnoredApp);
        card2.addSubview(&pick_btn);
        self.add_hairline(&card2, 46.0, pal, mtm);

        if s.ignored_bundle_ids.is_empty() {
            let empty = make_label(
                lang.t(
                    "尚未添加自定义忽略应用；也可在历史卡片上右键选择「忽略来自此应用的复制」。",
                    "No custom ignored apps yet. You can also right-click any clip to ignore its source app.",
                ),
                CGRect::new(CGPoint::new(16.0, 58.0), CGSize::new(CARD_W - 32.0, 18.0)),
                11.5,
                unsafe { NSFontWeightRegular },
                &ThemePalette::color(pal.text_secondary),
                mtm,
            );
            card2.addSubview(&empty);
        } else {
            let mut ry = 54.0;
            for bid in &s.ignored_bundle_ids {
                let row_lbl = make_label(
                    bid,
                    CGRect::new(
                        CGPoint::new(16.0, ry + 4.0),
                        CGSize::new(CARD_W - 96.0, 18.0),
                    ),
                    12.0,
                    unsafe { NSFontWeightRegular },
                    &ThemePalette::color(pal.text_primary),
                    mtm,
                );
                card2.addSubview(&row_lbl);
                let rm = make_pill_button(
                    lang.t("移除", "Remove"),
                    CGRect::new(
                        CGPoint::new(CARD_W - 76.0, ry + 1.0),
                        CGSize::new(60.0, 24.0),
                    ),
                    pal.surface_pill,
                    &ThemePalette::color(pal.danger_text),
                    11.0,
                    unsafe { NSFontWeightMedium },
                    6.0,
                    mtm,
                );
                self.wire_control(&rm, ControlAction::RemoveIgnoredApp(bid.clone()));
                card2.addSubview(&rm);
                ry += 36.0;
            }
        }
        self.detail_doc.addSubview(&card2);
        y += 48.0 + list_h + 28.0;
        y
    }
}
