use super::*;

impl SiftoAppController {
    pub(super) fn rebuild_content_pane(&self) {
        let settings_y = self
            .ivars()
            .views
            .borrow()
            .as_ref()
            .and_then(|vw| vw.settings_live.as_ref())
            .map_or(0.0, |sl| sl.scroll.contentView().bounds().origin.y);

        self.detach_content();
        let (w, h) = self.current_window_size();
        let pane_w = (w - SIDEBAR_W - 0.5).max(400.0);
        let content_host = {
            let mut guard = self.ivars().views.borrow_mut();
            let Some(ref mut vw) = *guard else {
                return;
            };
            vw.stat_label = None;
            vw.empty = None;
            vw.empty_title = None;
            vw.inspector_content = None;
            vw.scroll_view = None;
            vw.doc_view = None;
            vw.inspector_host = None;
            vw.content_host.clone()
        };

        let subs: Vec<Retained<NSView>> = content_host.subviews().to_vec();
        for s in subs {
            s.removeFromSuperview();
        }

        let mtm = self.mtm();
        let lang = current_lang();
        let target: &AnyObject = self;

        if self.ivars().session.borrow().showing_settings {
            self.discard_thumbnails();
            let cfg = self.ivars().config.borrow().clone();
            let (volumes, total_indexed, snapshot_bytes) = {
                let eng = self.ivars().index.view();
                (
                    eng.volume_summaries(),
                    eng.total_live_nodes(),
                    eng.total_snapshot_bytes(),
                )
            };
            let (update_status, index_fb, update_fb) = {
                let s = self.ivars().session.borrow();
                (
                    s.update_status.clone(),
                    s.index_feedback.clone(),
                    s.update_feedback.clone(),
                )
            };
            let st = SettingsRenderState {
                lang,
                config: &cfg,
                has_fda: self.ivars().index.access.load(Ordering::Acquire),
                volumes: &volumes,
                total_indexed,
                snapshot_bytes,
                offline: &self.ivars().index.offline(),
                incomplete: self.ivars().index.incomplete.load(Ordering::Acquire),
                scanning: self.ivars().index.scanning.load(Ordering::Relaxed),
                scanning_nodes: self.ivars().index.scanned.load(Ordering::Relaxed),
                index_feedback: &index_fb,
                update_feedback: &update_fb,
                auto_update_enabled: mistkit::preferences::load_auto_check_pref(),
                update_status: &update_status,
            };
            let (scroll, settings_live) = build_settings_scroll(
                CGRect::new(CGPoint::ZERO, CGSize::new(pane_w, h)),
                &st,
                target,
                mtm,
            );
            content_host.addSubview(&scroll);
            let clip = scroll.contentView();
            if settings_y > 0.0 {
                let end = (clip.documentRect().size.height - clip.bounds().size.height).max(0.0);
                clip.scrollToPoint(CGPoint::new(0.0, settings_y.min(end)));
                scroll.reflectScrolledClipView(&clip);
            }
            if let Some(ref mut vw) = *self.ivars().views.borrow_mut() {
                vw.settings_live = Some(settings_live);
            }
            return;
        }

        let pad_x = 22.0;
        let top_y = 18.0;
        let inner_w = (pane_w - pad_x * 2.0).max(360.0);
        let cfg = self.ivars().config.borrow().clone();
        let sess = self.ivars().session.borrow();

        // 1. Top Unified Search Bar + Sequoia Sort Segmented Control + Quiet Toolbar Icons
        let sort_labels = [
            lang.pick("相关", "Best"),
            if sess.sort_col == SortColumn::Size {
                match sess.sort_order {
                    SortOrder::Desc => lang.pick("大小 ↓", "Size ↓"),
                    SortOrder::Asc => lang.pick("大小 ↑", "Size ↑"),
                }
            } else {
                lang.pick("大小", "Size")
            },
            if sess.sort_col == SortColumn::Modified {
                match sess.sort_order {
                    SortOrder::Desc => lang.pick("时间 ↓", "Date ↓"),
                    SortOrder::Asc => lang.pick("时间 ↑", "Date ↑"),
                }
            } else {
                lang.pick("时间", "Date")
            },
        ];
        let sort_idx = match sess.sort_col {
            SortColumn::Relevance | SortColumn::Name => 0,
            SortColumn::Size => 1,
            SortColumn::Modified => 2,
        };
        let (sort_seg, sort_w) = make_apple_scope_tabs(
            &sort_labels,
            sort_idx,
            CGPoint::ZERO,
            28.0,
            target,
            sel!(siftoSortSegment:),
            mtm,
        );

        let icons_w = 28.0 * 3.0 + 8.0;
        let icons_x = pad_x + inner_w - icons_w;
        let sort_x = icons_x - sort_w - 10.0;
        let search_w = (sort_x - pad_x - 42.0).max(170.0);

        let sf = NSSearchField::initWithFrame(
            NSSearchField::alloc(mtm),
            CGRect::new(CGPoint::new(pad_x, top_y), CGSize::new(search_w, 32.0)),
        );
        sf.setPlaceholderString(Some(&ns(
            lang.pick("搜索文件名或拼音首字母", "Search by name or initials")
        )));
        sf.setStringValue(&ns(&sess.query));
        let sf_del = ProtocolObject::from_ref(self);
        unsafe { sf.setDelegate(Some(sf_del)) };
        content_host.addSubview(&sf);
        let syntax = make_toolbar_icon_button(
            CGRect::new(
                CGPoint::new(pad_x + search_w + 4.0, top_y + 2.0),
                CGSize::new(28.0, 28.0),
            ),
            "questionmark.circle",
            false,
            lang.pick("搜索语法与快捷键", "Search syntax and shortcuts"),
            0,
            sel!(siftoShowSyntax:),
            mtm,
        );
        content_host.addSubview(&syntax);

        sort_seg.setFrame(CGRect::new(
            CGPoint::new(sort_x, top_y + 2.0),
            CGSize::new(sort_w, 28.0),
        ));
        content_host.addSubview(&sort_seg);

        let hidden_btn = make_toolbar_icon_button(
            CGRect::new(CGPoint::new(icons_x, top_y + 2.0), CGSize::new(28.0, 28.0)),
            if cfg.show_hidden { "eye" } else { "eye.slash" },
            cfg.show_hidden,
            lang.pick("显示或隐藏隐藏文件 (⌘.)", "Show/Hide hidden files (⌘.)"),
            0,
            sel!(siftoToggleHidden:),
            mtm,
        );
        content_host.addSubview(&hidden_btn);

        let refresh_slot = SiftoToolbarRefreshSlot::new(
            CGRect::new(
                CGPoint::new(icons_x + 32.0, top_y + 2.0),
                CGSize::new(28.0, 28.0),
            ),
            lang.pick("重新扫描存储卷 (⌘R)", "Rescan volumes (⌘R)"),
            &sess.index_feedback,
            sel!(siftoRebuildIndex:),
            mtm,
        );
        content_host.addSubview(&refresh_slot);

        let insp_btn = make_toolbar_icon_button(
            CGRect::new(
                CGPoint::new(icons_x + 64.0, top_y + 2.0),
                CGSize::new(28.0, 28.0),
            ),
            "sidebar.right",
            cfg.inspector_open,
            lang.pick("切换右侧预览检查器 (⌘I)", "Toggle right inspector (⌘I)"),
            0,
            sel!(siftoToggleInspector:),
            mtm,
        );
        content_host.addSubview(&insp_btn);

        // 2. Context Caption Row (Scope + Volume Summary + Timing Stat)
        let ctx_y = top_y + 42.0;
        let scope_lbl = make_label(sess.scope.label(lang), 12.0, true, false, mtm);
        scope_lbl.sizeToFit();
        let sw = scope_lbl.frame().size.width.ceil();
        scope_lbl.setFrame(CGRect::new(
            CGPoint::new(pad_x + 2.0, ctx_y),
            CGSize::new(sw, 16.0),
        ));
        content_host.addSubview(&scope_lbl);

        let vol_desc = self.active_volume_summary_text(lang, sess.volume_uuid.as_deref());
        let vol_lbl = make_label(&vol_desc, 12.0, false, true, mtm);
        vol_lbl.setFrame(CGRect::new(
            CGPoint::new(pad_x + sw + 10.0, ctx_y),
            CGSize::new((inner_w - sw - 230.0).max(120.0), 16.0),
        ));
        content_host.addSubview(&vol_lbl);

        let stat_text =
            Self::format_stat_text(sess.hits.len(), sess.total_matched, sess.elapsed_us, lang);
        let stat_lbl = make_mono_digit_label(&stat_text, 11.5, false, true, mtm);
        stat_lbl.setAlignment(NSTextAlignment::Right);
        stat_lbl.setTextColor(Some(&NSColor::tertiaryLabelColor()));
        stat_lbl.setFrame(CGRect::new(
            CGPoint::new(pad_x + inner_w - 210.0, ctx_y),
            CGSize::new(208.0, 16.0),
        ));
        content_host.addSubview(&stat_lbl);

        // 3. Workspace Split: Elevated Result Card + Optional Collapsible Inspector Card
        let ws_y = ctx_y + 24.0;
        let footer_h = 34.0;
        let ws_h = (h - ws_y - footer_h - 6.0).max(200.0);

        let (results_w, inspector_x) = if cfg.inspector_open {
            let rw = inner_w - INSPECTOR_W - 14.0;
            (rw, Some(pad_x + rw + 14.0))
        } else {
            (inner_w, None)
        };

        let results_card = MistCardView::new(
            CGRect::new(CGPoint::new(pad_x, ws_y), CGSize::new(results_w, ws_h)),
            SurfaceStyle::ElevatedCard,
            true,
            mtm,
        );

        let tbl_hdr = build_table_header(results_w, lang, mtm);
        results_card.addSubview(&tbl_hdr);

        let scroll_h = (ws_h - 32.0).max(100.0);
        let total_doc_h = ((sess.hits.len() as f64) * ROW_HEIGHT + 8.0).max(scroll_h);
        let doc = SiftoResultList::new(
            CGRect::new(CGPoint::ZERO, CGSize::new(results_w, total_doc_h)),
            mtm,
        );
        let scroll = NSScrollView::initWithFrame(
            NSScrollView::alloc(mtm),
            CGRect::new(CGPoint::new(0.0, 32.0), CGSize::new(results_w, scroll_h)),
        );
        scroll.setDrawsBackground(false);
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setScrollerStyle(NSScrollerStyle::Overlay);
        scroll.setDocumentView(Some(&doc));

        let saved_scroll_y = sess.saved_scroll_y;
        let clip = scroll.contentView();
        results_card.addSubview(&scroll);
        let empty = MistFlippedView::new(
            CGRect::new(CGPoint::new(0.0, 32.0), CGSize::new(results_w, scroll_h)),
            mtm,
        );
        empty.setHidden(true);
        results_card.addSubview(&empty);
        content_host.addSubview(&results_card);

        let inspector_host = inspector_x.map(|ix| {
            let host = MistFlippedView::new(
                CGRect::new(CGPoint::new(ix, ws_y), CGSize::new(INSPECTOR_W, ws_h)),
                mtm,
            );
            content_host.addSubview(&host);
            host
        });

        // 4. Quiet Single-Line MistRipple Footer (matching Tido)
        let foot_y = ws_y + ws_h + 9.0;
        let info_iv = make_symbol_icon_view(
            "info.circle",
            CGRect::new(
                CGPoint::new(pad_x + 2.0, foot_y + 1.0),
                CGSize::new(14.0, 14.0),
            ),
            11.5,
            false,
            &NSColor::tertiaryLabelColor(),
            mtm,
        );
        content_host.addSubview(&info_iv);

        let foot_text = lang.pick(
            "按 ↩ 打开 · ⌘↩ 访达定位 · Space / ⌘Y 原生预览 · 支持直接拖出文件",
            "↩ Open · ⌘↩ Reveal in Finder · Space / ⌘Y Quick Look · Drag files out",
        );
        let foot_lbl =
            make_colored_label(foot_text, 11.0, false, &NSColor::tertiaryLabelColor(), mtm);
        foot_lbl.setFrame(CGRect::new(
            CGPoint::new(pad_x + 20.0, foot_y),
            CGSize::new((inner_w - 150.0).max(160.0), 16.0),
        ));
        content_host.addSubview(&foot_lbl);

        let hk_hint = format!(
            "{} {}",
            lang.pick("全局呼出", "Hotkey"),
            cfg.hotkey.display_string()
        );
        let hk_lbl = make_colored_label(&hk_hint, 11.0, false, &NSColor::tertiaryLabelColor(), mtm);
        hk_lbl.setAlignment(NSTextAlignment::Right);
        hk_lbl.setFrame(CGRect::new(
            CGPoint::new(pad_x + inner_w - 130.0, foot_y),
            CGSize::new(128.0, 16.0),
        ));
        content_host.addSubview(&hk_lbl);

        drop(sess);

        if saved_scroll_y > 0.5 && total_doc_h > scroll_h {
            let max_y = (total_doc_h - scroll_h).max(0.0);
            clip.scrollToPoint(CGPoint::new(0.0, saved_scroll_y.clamp(0.0, max_y)));
            scroll.reflectScrolledClipView(&clip);
        }
        clip.setPostsBoundsChangedNotifications(true);
        unsafe {
            NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
                self,
                sel!(siftoTableScrolled:),
                Some(NSViewBoundsDidChangeNotification),
                Some(&clip),
            );
        }

        if let Some(ref mut vw) = *self.ivars().views.borrow_mut() {
            vw.search_field = Some(sf);
            vw.stat_label = Some(stat_lbl);
            vw.empty = Some(empty);
            vw.toolbar_refresh_slot = Some(refresh_slot);
            vw.scroll_view = Some(scroll);
            vw.clip_view = Some(clip);
            vw.doc_view = Some(doc);
            vw.inspector_host = inspector_host;
        }
        self.render_empty();
        self.refresh_inspector();
    }

    pub(super) fn render_empty(&self) {
        let Some(host) = self
            .ivars()
            .views
            .borrow()
            .as_ref()
            .and_then(|v| v.empty.clone())
        else {
            return;
        };
        let sess = self.ivars().session.borrow();
        if !sess.hits.is_empty() {
            if !host.isHidden() {
                host.setHidden(true);
            }
            return;
        }
        let lang = current_lang();
        let index = &self.ivars().index;
        let filtered = !sess.query.trim().is_empty()
            || sess.scope != ScopeFilter::All
            || sess.volume_uuid.is_some();
        let (symbol, title, detail, cta, action) = if sess.invalid {
            (
                "exclamationmark.circle",
                lang.pick("搜索条件有误", "Invalid search"),
                lang.pick(
                    "请检查日期、容量或正则表达式",
                    "Check dates, sizes and patterns",
                ),
                lang.pick("查看示例", "Examples"),
                sel!(siftoShowSyntax:),
            )
        } else if index.scanning.load(Ordering::Acquire) {
            (
                "magnifyingglass",
                lang.pick("正在建立索引", "Indexing files"),
                lang.pick(
                    "已处理的卷会陆续显示在这里",
                    "Results appear as each drive is ready",
                ),
                lang.pick("查看进度", "View progress"),
                sel!(siftoOpenSettings:),
            )
        } else if index.incomplete.load(Ordering::Acquire) {
            (
                "exclamationmark.triangle",
                lang.pick("索引尚未完成", "Index incomplete"),
                lang.pick(
                    "请检查存储卷连接和访问权限",
                    "Check drive connections and access",
                ),
                lang.pick("检查索引", "Review index"),
                sel!(siftoOpenSettings:),
            )
        } else if filtered {
            (
                "magnifyingglass",
                lang.pick("没有找到匹配项", "No matches"),
                lang.pick(
                    "试试更短的文件名或放宽搜索范围",
                    "Try fewer words or a wider scope",
                ),
                lang.pick("清除筛选", "Clear filters"),
                sel!(siftoClearFilters:),
            )
        } else if !index.access.load(Ordering::Acquire)
            || sess
                .version
                .volumes
                .iter()
                .any(|v| v.meta.skipped_permission_dirs > 0)
        {
            (
                "lock",
                lang.pick("部分文件夹无法访问", "Limited folder access"),
                lang.pick(
                    "在设置中查看可搜索的范围",
                    "Check searchable folders in Settings",
                ),
                lang.pick("管理权限", "Review access"),
                sel!(siftoOpenSettings:),
            )
        } else {
            (
                "externaldrive",
                lang.pick("暂无可搜索的文件", "No files indexed"),
                lang.pick("检查存储卷或重新扫描", "Check drives or scan again"),
                lang.pick("重建索引", "Rebuild"),
                sel!(siftoRebuildIndex:),
            )
        };
        if host.isHidden() {
            host.setHidden(false);
        }
        if let Some(vw) = self.ivars().views.borrow_mut().as_mut()
            && vw.empty_title.replace(title) == Some(title)
        {
            return;
        }
        for child in host.subviews().to_vec() {
            child.removeFromSuperview();
        }
        let mtm = self.mtm();
        let w = host.bounds().size.width;
        let y = (host.bounds().size.height - 138.0) * 0.5;
        let icon = make_symbol_icon_view(
            symbol,
            CGRect::new(CGPoint::new(w * 0.5 - 20.0, y), CGSize::new(40.0, 40.0)),
            26.0,
            false,
            &NSColor::secondaryLabelColor(),
            mtm,
        );
        host.addSubview(&icon);
        for (text, dy, size, bold) in [(title, 49.0, 16.0, true), (detail, 75.0, 12.0, false)] {
            let label = make_label(text, size, bold, !bold, mtm);
            label.setAlignment(NSTextAlignment::Center);
            label.setFrame(CGRect::new(
                CGPoint::new(8.0, y + dy),
                CGSize::new(w - 16.0, 22.0),
            ));
            host.addSubview(&label);
        }
        let btn = MistCapsuleButton::new(
            cta,
            CGRect::new(
                CGPoint::new((w - 134.0) * 0.5, y + 108.0),
                CGSize::new(134.0, 30.0),
            ),
            CapsuleTone::SoftAccent,
            12.0,
            0,
            self,
            action,
            mtm,
        );
        host.addSubview(&btn);
    }

    pub(super) fn active_volume_summary_text(
        &self,
        lang: Lang,
        selected_uuid: Option<&str>,
    ) -> String {
        let vols = self.ivars().index.view().volume_summaries();
        if let Some(uuid) = selected_uuid
            && let Some(v) = vols.iter().find(|v| v.uuid == uuid)
        {
            return if v.online {
                v.name.clone()
            } else {
                format!("{} ({})", v.name, lang.pick("离线快照", "Offline"))
            };
        }
        let offline = vols.iter().filter(|v| !v.online).count();
        match vols.len() {
            0 => lang.pick("尚未载入存储卷", "Loading drives…").into(),
            1 if offline == 0 => vols[0].name.clone(),
            count if offline > 0 => format!(
                "{} {} · {} {}",
                count - offline,
                lang.pick("个在线卷", "online"),
                offline,
                lang.pick("个离线卷", "offline")
            ),
            count => format!("{} {}", count, lang.pick("个存储卷", "drives")),
        }
    }

    pub(super) fn format_stat_text(
        shown: usize,
        total: usize,
        elapsed_us: u64,
        lang: Lang,
    ) -> String {
        if shown < total {
            return format!(
                "{} {} / {}",
                lang.pick("显示", "Showing"),
                format_thousands(shown as u64),
                format_thousands(total as u64)
            );
        }
        let ms = elapsed_us as f64 / 1000.0;
        let time_str = if ms < 0.1 {
            format!("{elapsed_us} µs")
        } else {
            format!("{ms:.1} ms")
        };
        format!(
            "{} {} · {time_str}",
            format_thousands(total as u64),
            lang.pick("项", "items")
        )
    }
}
