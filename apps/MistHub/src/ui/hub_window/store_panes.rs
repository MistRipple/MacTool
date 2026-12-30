use super::*;

pub(super) struct StoreLiveLayout {
    scroll: Retained<NSScrollView>,
    doc: Retained<MistFlippedView>,
    left_anchored: Vec<(Retained<NSView>, f64)>,
    right_anchored: Vec<(Retained<NSView>, f64)>,
    banner: Option<Retained<MistCardView>>,
    spotlight_hdr_left: Option<Retained<NSTextField>>,
    spotlight_hdr_right: Option<Retained<NSTextField>>,
    spotlight_cards: Vec<Retained<MistCardView>>,
    spotlight_y: f64,
    more_hdr_left: Option<Retained<NSTextField>>,
    more_hdr_right: Option<Retained<NSTextField>>,
    more_hdr_y: f64,
    empty_card: Option<Retained<MistCardView>>,
    empty_y: f64,
    grid_indices: Vec<usize>,
    grid_start_y: f64,
    last_compact: bool,
    last_content_h: f64,
}

impl HubWindowController {
    pub(super) fn relayout_store_pane(&self, mtm: MainThreadMarker) -> bool {
        let (pane_w, win_h, pad_x, card_w) = self.content_metrics();
        let scroll_y = 60.0;
        let scroll_h = (win_h - scroll_y).max(120.0);

        let grid_update: Option<(Vec<(usize, CGRect)>, bool)> = {
            let mut layout_guard = self.ivars().store_layout.borrow_mut();
            let Some(st) = layout_guard.as_mut() else {
                return false;
            };

            for (view, offset) in &st.left_anchored {
                let mut f = view.frame();
                f.origin.x = pad_x + *offset;
                view.setFrame(f);
            }
            for (view, offset_from_right) in &st.right_anchored {
                let mut f = view.frame();
                f.origin.x = pane_w - pad_x - *offset_from_right;
                view.setFrame(f);
            }

            st.scroll.setFrame(CGRect::new(
                CGPoint::new(0.0, scroll_y),
                CGSize::new(pane_w, scroll_h),
            ));

            if let Some(ref banner) = st.banner {
                let mut f = banner.frame();
                f.origin.x = pad_x;
                f.size.width = card_w;
                banner.setFrame(f);
            }

            if let Some(ref lbl) = st.spotlight_hdr_left {
                let mut f = lbl.frame();
                f.origin.x = pad_x + 2.0;
                lbl.setFrame(f);
            }
            if let Some(ref lbl) = st.spotlight_hdr_right {
                let mut f = lbl.frame();
                let sync_w = (card_w - 210.0).max(240.0);
                f.origin.x = pad_x + card_w - sync_w - 2.0;
                f.size.width = sync_w;
                lbl.setFrame(f);
            }

            if !st.spotlight_cards.is_empty() {
                let spot_count = st.spotlight_cards.len();
                let spot_gap = 12.0;
                let spot_w = ((card_w - spot_gap * (spot_count.saturating_sub(1)) as f64)
                    / spot_count as f64)
                    .floor();
                let spot_h = 192.0;
                for (slot_i, spot) in st.spotlight_cards.iter().enumerate() {
                    let sx = pad_x + slot_i as f64 * (spot_w + spot_gap);
                    spot.setFrame(CGRect::new(
                        CGPoint::new(sx, st.spotlight_y),
                        CGSize::new(spot_w, spot_h),
                    ));
                }
            }

            if let Some(ref lbl) = st.more_hdr_left {
                let mut f = lbl.frame();
                f.origin.x = pad_x + 2.0;
                f.origin.y = st.more_hdr_y;
                lbl.setFrame(f);
            }
            if let Some(ref lbl) = st.more_hdr_right {
                let mut f = lbl.frame();
                let hint_w = (card_w - 190.0).max(200.0);
                f.origin.x = pad_x + card_w - hint_w - 2.0;
                f.origin.y = st.more_hdr_y + 2.0;
                f.size.width = hint_w;
                lbl.setFrame(f);
            }

            if let Some(ref empty) = st.empty_card {
                empty.setFrame(CGRect::new(
                    CGPoint::new(pad_x, st.empty_y),
                    CGSize::new(card_w, 176.0),
                ));
            }

            let update = if !st.grid_indices.is_empty() {
                let (entries, end_y, _cols, compact) = catalog_view::compute_grid_entries(
                    &st.grid_indices,
                    pad_x,
                    card_w,
                    st.grid_start_y,
                );
                let force_remount = compact != st.last_compact;
                st.last_compact = compact;
                st.last_content_h = end_y + 12.0;
                Some((entries, force_remount))
            } else {
                None
            };

            let needs_scroll = st.last_content_h > scroll_h + 1.0;
            let total_h = if needs_scroll {
                st.last_content_h
            } else {
                scroll_h
            };
            st.doc
                .setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(pane_w, total_h)));
            st.scroll.setHasVerticalScroller(needs_scroll);
            update
        };

        if let Some((entries, force_remount)) = grid_update {
            self.relayout_catalog_entries(entries, force_remount, mtm);
        }
        true
    }

    pub(super) fn build_store_pane(
        &self,
        host: &MistFlippedView,
        filter: StoreFilter,
        mtm: MainThreadMarker,
    ) {
        let lang = self.ivars().lang.get();
        let target: &AnyObject = self;
        let (pane_w, win_h, pad_x, card_w) = self.content_metrics();
        let (_, updatable_count) = self.count_summary();
        let query = self.ivars().search_query.borrow().trim().to_string();

        let mut left_anchored: Vec<(Retained<NSView>, f64)> = Vec::new();
        let mut right_anchored: Vec<(Retained<NSView>, f64)> = Vec::new();

        // Direction B Top Workspace Header: Title + Inline Category Pills on left, Refresh + Search on right
        let is_explore_scope = matches!(filter, StoreFilter::All | StoreFilter::Category(_));
        let title_str = if !query.is_empty() {
            match lang {
                Lang::Zh => format!("搜索 “{query}”"),
                Lang::En => format!("Search “{query}”"),
            }
        } else if is_explore_scope {
            lang.pick("精选探索", "Discover").to_string()
        } else {
            lang.pick("已安装", "Installed").to_string()
        };
        let header_title = make_bold_title(&title_str, 22.0, mtm);
        header_title.sizeToFit();
        let title_w = header_title.frame().size.width.min(260.0);
        header_title.setFrame(CGRect::new(
            CGPoint::new(pad_x, 21.0),
            CGSize::new(title_w + 4.0, 28.0),
        ));
        host.addSubview(&header_title);
        left_anchored.push((
            Retained::into_super(Retained::into_super(header_title)),
            0.0,
        ));

        // Inline Category Filter Pills right next to the page title (zero extra row!)
        if is_explore_scope && query.is_empty() {
            let active_tab = self.ivars().active_tab.get();
            let cats: [(isize, NavTab, &str); 4] = [
                (0, NavTab::Featured, lang.pick("全部", "All")),
                (1, NavTab::System, lang.pick("系统", "System")),
                (2, NavTab::Media, lang.pick("媒体", "Media")),
                (3, NavTab::Developer, lang.pick("开发", "Dev")),
            ];
            let mut cx = pad_x + title_w + 18.0;
            for (tag, tab, label) in cats {
                let selected = active_tab == tab;
                let pw = if lang == Lang::Zh { 44.0 } else { 56.0 };
                let pill = MistCardView::new(
                    CGRect::new(CGPoint::new(cx, 22.0), CGSize::new(pw, 26.0)),
                    SurfaceStyle::InlineCategoryPill { selected },
                    false,
                    mtm,
                );
                let color = if selected {
                    NSColor::labelColor()
                } else {
                    NSColor::secondaryLabelColor()
                };
                let lbl = make_colored_label(label, 12.5, selected, &color, mtm);
                lbl.setAlignment(NSTextAlignment::Center);
                lbl.setFrame(CGRect::new(CGPoint::new(0.0, 5.0), CGSize::new(pw, 16.0)));
                pill.addSubview(&lbl);

                let hit = make_transparent_hit_button(
                    CGRect::new(CGPoint::ZERO, CGSize::new(pw, 26.0)),
                    tag,
                    mtm,
                );
                unsafe {
                    hit.setTarget(Some(target));
                    hit.setAction(Some(objc2::sel!(hubSelectNav:)));
                }
                pill.addSubview(&hit);
                host.addSubview(&pill);
                left_anchored.push((Retained::into_super(pill), cx - pad_x));
                cx += pw + 4.0;
            }
        }

        // Top-right controls sit cleanly to the left of the persistent `search_field`
        let mut rx = pane_w - pad_x - SEARCH_FIELD_W - 8.0;
        let refresh_w = 84.0;
        rx -= refresh_w;
        let refresh_slot = self.mount_three_state_capsule(
            host,
            "refresh_all",
            lang.pick("检查更新", "Refresh"),
            CGRect::new(CGPoint::new(rx, 21.0), CGSize::new(refresh_w, 28.0)),
            CapsuleTone::SoftNeutral,
            12.0,
            0,
            !self.ivars().is_refreshing.get(),
            target,
            objc2::sel!(hubRefreshAll:),
            mtm,
        );
        right_anchored.push((Retained::into_super(refresh_slot), pane_w - pad_x - rx));

        if updatable_count > 0 {
            let upd_w = 104.0;
            rx -= upd_w + 8.0;
            let upd_btn = MistCapsuleButton::new(
                &match lang {
                    Lang::Zh => format!("更新 ({updatable_count})"),
                    Lang::En => format!("Update ({updatable_count})"),
                },
                CGRect::new(CGPoint::new(rx, 21.0), CGSize::new(upd_w, 28.0)),
                CapsuleTone::UpdateAmber,
                12.0,
                0,
                target,
                objc2::sel!(hubUpdateAll:),
                mtm,
            );
            host.addSubview(&upd_btn);
            right_anchored.push((Retained::into_super(upd_btn), pane_w - pad_x - rx));
        }

        let scroll_y = 60.0;
        let scroll_h = win_h - scroll_y;
        let scroll = NSScrollView::initWithFrame(
            NSScrollView::alloc(mtm),
            CGRect::new(CGPoint::new(0.0, scroll_y), CGSize::new(pane_w, scroll_h)),
        );
        scroll.setDrawsBackground(false);

        let catalog = self.ivars().catalog.borrow();
        let local_map = self.ivars().local_apps.borrow();
        let active_tasks = self.ivars().active_tasks.borrow();
        let self_upd = self.ivars().install_queue.borrow().manifest().cloned();
        let now_ts = unix_now_secs();
        let is_discover_home = matches!(filter, StoreFilter::All) && query.is_empty();

        let (featured_indices, explore_indices) = if is_discover_home {
            curate_featured_sections(&catalog, now_ts)
        } else {
            let mut idx_list: Vec<usize> = catalog
                .iter()
                .enumerate()
                .filter(|(_, spec)| {
                    let matches_tab = match filter {
                        StoreFilter::All => true,
                        StoreFilter::Category(cat) => spec.category == cat,
                        StoreFilter::Installed => local_map.contains_key(&spec.id),
                    };
                    matches_tab && spec.matches_query(&query)
                })
                .map(|(idx, _)| idx)
                .collect();
            sort_catalog_indices(&mut idx_list, &catalog, now_ts);
            (idx_list, Vec::new())
        };
        let total_visible = featured_indices.len() + explore_indices.len();

        let doc = MistFlippedView::new(
            CGRect::new(CGPoint::ZERO, CGSize::new(pane_w, scroll_h)),
            mtm,
        );
        let mut cur_y = 10.0;
        let mut entries = Vec::new();
        let mut banner_ref: Option<Retained<MistCardView>> = None;
        let mut spotlight_hdr_left: Option<Retained<NSTextField>> = None;
        let mut spotlight_hdr_right: Option<Retained<NSTextField>> = None;
        let mut spotlight_cards: Vec<Retained<MistCardView>> = Vec::new();
        let mut spotlight_y = 0.0;
        let mut more_hdr_left: Option<Retained<NSTextField>> = None;
        let mut more_hdr_right: Option<Retained<NSTextField>> = None;
        let mut more_hdr_y = 0.0;
        let mut empty_card_ref: Option<Retained<MistCardView>> = None;
        let mut empty_y = 0.0;

        if let Some(m) = self_upd {
            let banner = self.build_self_update_banner(&m, card_w, mtm);
            banner.setFrame(CGRect::new(
                CGPoint::new(pad_x, cur_y),
                CGSize::new(card_w, 48.0),
            ));
            doc.addSubview(&banner);
            banner_ref = Some(banner);
            cur_y += 60.0;
        }

        // Direction B Discover Spotlight: 3-Up Architectural Pedestal Cards (auto-synced with Top 3 Featured!)
        let mut grid_indices: Vec<usize> = Vec::new();
        if is_discover_home && !featured_indices.is_empty() {
            let sec_lbl = make_bold_title(lang.pick("本期编辑推荐", "Editor's Picks"), 14.5, mtm);
            sec_lbl.setFrame(CGRect::new(
                CGPoint::new(pad_x + 2.0, cur_y),
                CGSize::new(200.0, 20.0),
            ));
            doc.addSubview(&sec_lbl);
            spotlight_hdr_left = Some(sec_lbl);

            let sync_idle = if self.ivars().synced_registry.get() {
                match lang {
                    Lang::Zh => format!(
                        "自动匹配本机芯片 · 已验签 {} 项",
                        self.ivars().verified_manifests.get()
                    ),
                    Lang::En => format!(
                        "Auto chip match · {} verified",
                        self.ivars().verified_manifests.get()
                    ),
                }
            } else {
                lang.pick(
                    "自动匹配芯片 · 支持 .zip / .dmg",
                    "Auto chip match · .zip & .dmg",
                )
                .to_string()
            };
            let sync_loading = lang
                .pick(
                    "正在同步 misthub-registry 最新目录…",
                    "Syncing misthub-registry…",
                )
                .to_string();
            let sync_note = make_colored_label(
                if self.ivars().is_refreshing.get() {
                    &sync_loading
                } else {
                    &sync_idle
                },
                11.5,
                false,
                &NSColor::tertiaryLabelColor(),
                mtm,
            );
            sync_note.setAlignment(NSTextAlignment::Right);
            sync_note.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
            let sync_w = (card_w - 210.0).max(240.0);
            sync_note.setFrame(CGRect::new(
                CGPoint::new(pad_x + card_w - sync_w - 2.0, cur_y + 2.0),
                CGSize::new(sync_w, 16.0),
            ));
            self.register_feedback_subtitle("refresh_all", &sync_note, sync_idle, sync_loading);
            doc.addSubview(&sync_note);
            spotlight_hdr_right = Some(sync_note);
            cur_y += 28.0;

            let spot_count = featured_indices.len().min(3);
            let spot_gap = 12.0;
            let spot_w = ((card_w - spot_gap * (spot_count.saturating_sub(1)) as f64)
                / spot_count as f64)
                .floor();
            let spot_h = 192.0;
            spotlight_y = cur_y;
            for (slot_i, &idx) in featured_indices[..spot_count].iter().enumerate() {
                let spec = &catalog[idx];
                let spot = self.build_spotlight_card(
                    idx as isize,
                    spec,
                    local_map.get(&spec.id),
                    self.ivars().remote_apps.borrow().get(&spec.id),
                    active_tasks.get(&spec.id),
                    spot_w,
                    spot_h,
                    mtm,
                );
                let sx = pad_x + slot_i as f64 * (spot_w + spot_gap);
                spot.setFrame(CGRect::new(
                    CGPoint::new(sx, cur_y),
                    CGSize::new(spot_w, spot_h),
                ));
                doc.addSubview(&spot);
                spotlight_cards.push(spot);
            }
            cur_y += spot_h + 22.0;

            grid_indices.extend_from_slice(&featured_indices[spot_count..]);
            grid_indices.extend_from_slice(&explore_indices);

            if !grid_indices.is_empty() {
                more_hdr_y = cur_y;
                let more_lbl = make_bold_title(lang.pick("探索更多", "Explore More"), 14.5, mtm);
                more_lbl.setFrame(CGRect::new(
                    CGPoint::new(pad_x + 2.0, cur_y),
                    CGSize::new(180.0, 20.0),
                ));
                doc.addSubview(&more_lbl);
                more_hdr_left = Some(more_lbl);

                let hint_lbl = make_colored_label(
                    lang.pick(
                        "最近更新与芯片适配优先",
                        "Recently updated & chip-matched first",
                    ),
                    11.5,
                    false,
                    &NSColor::tertiaryLabelColor(),
                    mtm,
                );
                hint_lbl.setAlignment(NSTextAlignment::Right);
                let hint_w = (card_w - 190.0).max(200.0);
                hint_lbl.setFrame(CGRect::new(
                    CGPoint::new(pad_x + card_w - hint_w - 2.0, cur_y + 2.0),
                    CGSize::new(hint_w, 16.0),
                ));
                doc.addSubview(&hint_lbl);
                more_hdr_right = Some(hint_lbl);
                cur_y += 28.0;
            }
        } else {
            grid_indices.extend_from_slice(&featured_indices);
            grid_indices.extend_from_slice(&explore_indices);
        }

        let grid_start_y = cur_y;
        let mut last_compact = true;
        if total_visible == 0 {
            empty_y = cur_y + 6.0;
            let empty_card = MistCardView::new(
                CGRect::new(CGPoint::new(pad_x, empty_y), CGSize::new(card_w, 176.0)),
                SurfaceStyle::ElevatedCard,
                false,
                mtm,
            );
            let is_refreshing = self.ivars().is_refreshing.get();
            let (sym, e_title, e_sub, btn_title, btn_tag, btn_sel) = if !query.is_empty() {
                (
                    "magnifyingglass",
                    lang.pick("未找到匹配的 Rust 工具", "No Matching Rust Tools"),
                    lang.pick(
                        "试试换一个关键词，或者点击下方浏览全部精选应用。",
                        "Try another keyword, or browse all curated Rust apps.",
                    ),
                    Some(lang.pick("浏览精选探索", "Browse Discover")),
                    0isize,
                    objc2::sel!(hubSelectNav:),
                )
            } else if catalog.is_empty() && is_refreshing {
                (
                    "arrow.triangle.2.circlepath",
                    lang.pick("正在同步公开软件注册表…", "Syncing Public App Registry…"),
                    lang.pick(
                        "正在从 MistRipple/misthub-registry 拉取最新 Rust 应用目录，请稍候片刻。",
                        "Fetching the latest Rust macOS catalog from MistRipple/misthub-registry…",
                    ),
                    None,
                    0isize,
                    objc2::sel!(hubRefreshAll:),
                )
            } else if catalog.is_empty() {
                (
                    "wifi.exclamationmark",
                    lang.pick("暂时无法连接公开注册表", "Unable to Reach Public Registry"),
                    lang.pick(
                        "MistHub 完全由 MistRipple/misthub-registry 驱动，当前离线且暂无本地缓存。请检查网络后重新同步。",
                        "MistHub is 100% driven by MistRipple/misthub-registry. No local cache yet — check your connection and retry.",
                    ),
                    Some(lang.pick("重新同步目录", "Retry Sync")),
                    0isize,
                    objc2::sel!(hubRefreshAll:),
                )
            } else if matches!(filter, StoreFilter::Category(AppCategory::Developer)) {
                (
                    "chevron.left.forwardslash.chevron.right",
                    lang.pick("编程开发分类虚位以待", "Developer Tools Coming Soon"),
                    lang.pick(
                        "MistHub 收录以 Rust 为核心的 macOS 桌面应用（不限前端框架，支持 .zip / .dmg 自动芯片匹配与验签安装）。欢迎提交编辑器、终端与开发效率神器！",
                        "MistHub curates Rust-powered macOS apps (.zip & .dmg verified with auto chip matching). Built a Rust dev tool? Submit it to be featured!",
                    ),
                    Some(lang.pick("查看开发者上架指南", "Open Submission Guide")),
                    6isize,
                    objc2::sel!(hubSelectNav:),
                )
            } else {
                (
                    "square.grid.2x2",
                    lang.pick("还没有安装任何已收录工具", "No Listed Tools Installed Yet"),
                    lang.pick(
                        "前往「精选探索」即可一键安装经过校验的 Rust macOS 桌面工具。",
                        "Open Discover to install verified Rust macOS apps.",
                    ),
                    Some(lang.pick("前往精选探索", "Browse Discover")),
                    0isize,
                    objc2::sel!(hubSelectNav:),
                )
            };

            let iv = NSImageView::initWithFrame(
                NSImageView::alloc(mtm),
                CGRect::new(
                    CGPoint::new((card_w - 30.0) * 0.5, 22.0),
                    CGSize::new(30.0, 30.0),
                ),
            );
            iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            iv.setAutoresizingMask(
                NSAutoresizingMaskOptions::ViewMinXMargin
                    | NSAutoresizingMaskOptions::ViewMaxXMargin,
            );
            if let Some(img) = sf_symbol(sym, 24.0, false) {
                iv.setImage(Some(&img));
                iv.setContentTintColor(Some(&NSColor::tertiaryLabelColor()));
            }
            empty_card.addSubview(&iv);

            let title_lbl = make_bold_title(e_title, 15.5, mtm);
            title_lbl.setAlignment(NSTextAlignment::Center);
            title_lbl.setFrame(CGRect::new(
                CGPoint::new(28.0, 60.0),
                CGSize::new(card_w - 56.0, 22.0),
            ));
            title_lbl.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
            empty_card.addSubview(&title_lbl);

            let sub_lbl = make_wrapped_label(
                e_sub,
                12.5,
                true,
                CGRect::new(CGPoint::new(54.0, 86.0), CGSize::new(card_w - 108.0, 36.0)),
                mtm,
            );
            sub_lbl.setAlignment(NSTextAlignment::Center);
            sub_lbl.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
            empty_card.addSubview(&sub_lbl);

            if let Some(action_title) = btn_title {
                let go_btn = MistCapsuleButton::new(
                    action_title,
                    CGRect::new(
                        CGPoint::new((card_w - 166.0) * 0.5, 132.0),
                        CGSize::new(166.0, 30.0),
                    ),
                    CapsuleTone::PrimaryAccent,
                    12.5,
                    btn_tag,
                    target,
                    btn_sel,
                    mtm,
                );
                go_btn.setAutoresizingMask(
                    NSAutoresizingMaskOptions::ViewMinXMargin
                        | NSAutoresizingMaskOptions::ViewMaxXMargin,
                );
                empty_card.addSubview(&go_btn);
            }
            doc.addSubview(&empty_card);
            empty_card_ref = Some(empty_card);
            cur_y += 186.0;
        } else if !grid_indices.is_empty() {
            let (computed, end_y, _cols, compact) =
                catalog_view::compute_grid_entries(&grid_indices, pad_x, card_w, cur_y);
            entries = computed;
            cur_y = end_y;
            last_compact = compact;
        }

        let content_h = cur_y + 12.0;
        self.finalize_scroll_pane(&scroll, &doc, pane_w, scroll_h, content_h);
        host.addSubview(&scroll);
        *self.ivars().store_layout.borrow_mut() = Some(StoreLiveLayout {
            scroll: scroll.clone(),
            doc: doc.clone(),
            left_anchored,
            right_anchored,
            banner: banner_ref,
            spotlight_hdr_left,
            spotlight_hdr_right,
            spotlight_cards,
            spotlight_y,
            more_hdr_left,
            more_hdr_right,
            more_hdr_y,
            empty_card: empty_card_ref,
            empty_y,
            grid_indices,
            grid_start_y,
            last_compact,
            last_content_h: content_h,
        });
        self.attach_catalog_view(&scroll, doc, entries, mtm);
    }

    #[allow(clippy::too_many_arguments)]
    fn build_spotlight_card(
        &self,
        tag: isize,
        spec: &ManagedAppSpec,
        local: Option<&LocalAppInfo>,
        remote: Option<&RemoteReleaseInfo>,
        active_task: Option<&ActiveTaskState>,
        card_w: f64,
        card_h: f64,
        mtm: MainThreadMarker,
    ) -> Retained<MistCardView> {
        let lang = self.ivars().lang.get();
        let target: &AnyObject = self;
        let status = evaluate_app_status(local, remote);
        let is_busy = self.ivars().busy_quick_actions.borrow().contains(&spec.id);
        let (ar, ag, ab) = spec.accent_rgb();

        // Direction C: Ambient Accent Ceramic Showcase Card (diagonal per-app wash + recessed footer)
        let card = MistCardView::new(
            CGRect::new(CGPoint::ZERO, CGSize::new(card_w, card_h)),
            SurfaceStyle::AmbientSpotlightCard {
                r: ar,
                g: ag,
                b: ab,
            },
            true,
            mtm,
        );

        // 1. Compact Header Lockup: 48×48 elevated icon left + Name/Ver & Origin/Category right
        let icon_view = NSImageView::initWithFrame(
            NSImageView::alloc(mtm),
            CGRect::new(CGPoint::new(15.0, 14.0), CGSize::new(48.0, 48.0)),
        );
        icon_view.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        icon_view.setWantsLayer(true);
        if let Some(layer) = icon_view.layer() {
            layer.setShadowOpacity(0.14);
            layer.setShadowRadius(6.0);
            layer.setShadowOffset(CGSize::new(0.0, -2.0));
        }
        if let Some(img) = resolve_app_icon(&spec.id, local.map(|l| l.path.as_path())) {
            icon_view.setImage(Some(&img));
        } else if let Some(sym) = sf_symbol("app.fill", 26.0, false) {
            icon_view.setImage(Some(&sym));
        }
        card.addSubview(&icon_view);

        let head_x = 74.0;
        let head_avail = (card_w - head_x - 14.0).max(110.0);
        let ver_str = remote
            .map(|r| r.version.as_str())
            .unwrap_or(&spec.fallback_version);
        let ver_text = format!("v{ver_str}");
        let ver_lbl =
            make_colored_label(&ver_text, 10.5, false, &NSColor::tertiaryLabelColor(), mtm);
        ver_lbl.sizeToFit();
        let vw = ver_lbl.frame().size.width.ceil();

        let name_lbl = make_bold_title(&spec.name, 15.0, mtm);
        name_lbl.sizeToFit();
        let max_name_w = (head_avail - vw - 8.0).max(head_avail * 0.65);
        let nw = name_lbl.frame().size.width.ceil().min(max_name_w);
        name_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        name_lbl.setFrame(CGRect::new(
            CGPoint::new(head_x, 15.0),
            CGSize::new(nw + 3.0, 20.0),
        ));
        card.addSubview(&name_lbl);

        let vx = head_x + nw + 6.0;
        if vx + vw <= card_w - 12.0 {
            ver_lbl.setFrame(CGRect::new(
                CGPoint::new(vx, 18.5),
                CGSize::new(vw + 2.0, 14.0),
            ));
            card.addSubview(&ver_lbl);
        }

        // Line 2 of Header Lockup: Origin Pill + Category MetaChip
        let is_official = matches!(spec.trust_tier, AppTrustTier::Official);
        let (pill_style, pill_fg) = if is_official {
            (
                SurfaceStyle::Pill {
                    r: 0.0,
                    g: 0.478,
                    b: 1.0,
                    alpha: 0.13,
                },
                NSColor::controlAccentColor(),
            )
        } else {
            (
                SurfaceStyle::Pill {
                    r: 0.06,
                    g: 0.72,
                    b: 0.50,
                    alpha: 0.14,
                },
                NSColor::systemGreenColor(),
            )
        };
        let (badge, bw) = make_pill(
            spec.trust_tier.badge_label(lang),
            pill_style,
            &pill_fg,
            CGPoint::new(head_x, 40.0),
            mtm,
        );
        card.addSubview(&badge);

        let (cat_chip, cw) = make_pill(
            spec.category.title(lang),
            SurfaceStyle::MetaChip,
            &NSColor::secondaryLabelColor(),
            CGPoint::new(head_x + bw + 5.0, 40.0),
            mtm,
        );
        if head_x + bw + 5.0 + cw <= card_w - 12.0 {
            card.addSubview(&cat_chip);
        }

        // 2. Middle: Crisp 2-line description + compact capability/highlight chips
        let desc = make_wrapped_label(
            lang.pick(&spec.tagline_zh, &spec.tagline_en),
            11.8,
            true,
            CGRect::new(CGPoint::new(15.0, 73.0), CGSize::new(card_w - 30.0, 35.0)),
            mtm,
        );
        desc.setUsesSingleLineMode(false);
        desc.setMaximumNumberOfLines(2);
        desc.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
        if let Some(cell) = desc.cell() {
            cell.setTruncatesLastVisibleLine(true);
        }
        desc.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        card.addSubview(&desc);

        let mut chip_x = 15.0;
        for chip_txt in spec.spotlight_chips(remote, lang) {
            let (chip, chip_w) = make_pill(
                &chip_txt,
                SurfaceStyle::MetaChip,
                &NSColor::secondaryLabelColor(),
                CGPoint::new(chip_x, 117.0),
                mtm,
            );
            if chip_x + chip_w <= card_w - 14.0 {
                card.addSubview(&chip);
                chip_x += chip_w + 6.0;
            }
        }

        // Transparent detail-open hit zone across upper card body
        let footer_h = 40.0;
        let detail_hit = make_transparent_hit_button(
            CGRect::new(CGPoint::ZERO, CGSize::new(card_w, card_h - footer_h)),
            tag,
            mtm,
        );
        unsafe {
            detail_hit.setTarget(Some(target));
            detail_hit.setAction(Some(objc2::sel!(hubOpenAppDetail:)));
        }
        detail_hit.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        card.addSubview(&detail_hit);

        // 3. Recessed Footer Strip: hairline divider + Author/Metric left + Capsule CTA right
        let footer = MistCardView::new(
            CGRect::new(
                CGPoint::new(0.0, card_h - footer_h),
                CGSize::new(card_w, footer_h),
            ),
            SurfaceStyle::SpotlightFooterStrip,
            false,
            mtm,
        );
        footer.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);

        let foot_sep = MistCardView::new(
            CGRect::new(CGPoint::ZERO, CGSize::new(card_w, 0.5)),
            SurfaceStyle::Hairline,
            false,
            mtm,
        );
        foot_sep.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        footer.addSubview(&foot_sep);

        let size_str = remote
            .and_then(|r| r.size_bytes)
            .map(format_file_size)
            .unwrap_or_else(|| spec.fallback_size_label.clone());
        let metric = if matches!(spec.trust_tier, AppTrustTier::Community) {
            size_str
        } else {
            remote
                .and_then(|r| r.downloads)
                .or(spec.github_downloads)
                .filter(|&d| d > 0)
                .map(|d| format_downloads_compact(d, lang))
                .unwrap_or(size_str)
        };
        let foot_text = if spec.author.trim().is_empty() {
            metric
        } else {
            format!("{} · {metric}", spec.author.trim())
        };
        let foot_lbl = make_colored_label(
            &foot_text,
            11.0,
            false,
            &NSColor::secondaryLabelColor(),
            mtm,
        );
        foot_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        foot_lbl.setFrame(CGRect::new(
            CGPoint::new(15.0, 12.5),
            CGSize::new((card_w - 104.0).max(76.0), 15.0),
        ));
        foot_lbl.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        footer.addSubview(&foot_lbl);

        let cta_y = (footer_h - 25.0) * 0.5;
        if let Some(task) = active_task {
            let (frac, short_txt, can_cancel, tip) = progress_capsule_state(&task.stage, lang);
            let tone = if task.is_fresh_install {
                CapsuleTone::ProgressAccent
            } else {
                CapsuleTone::ProgressAmber
            };
            let bw = 64.0;
            let btn = MistCapsuleButton::new_progress(
                &short_txt,
                can_cancel.then(|| lang.pick("取消", "Cancel")),
                frac,
                CGRect::new(
                    CGPoint::new(card_w - bw - 14.0, cta_y),
                    CGSize::new(bw, 25.0),
                ),
                tone,
                11.5,
                tag,
                target,
                objc2::sel!(hubCancelTask:),
                mtm,
            );
            btn.set_enabled(can_cancel);
            btn.setToolTip(Some(&NSString::from_str(&tip)));
            btn.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
            footer.addSubview(&btn);

            self.ivars().live_progress_views.borrow_mut().insert(
                spec.id.clone(),
                LiveProgressRefs {
                    button: btn,
                    detail_label: None,
                },
            );
        } else if self.ivars().install_queue.borrow().contains_app(&spec.id) {
            let bw = 64.0;
            let btn = make_queued_capsule(
                CGRect::new(
                    CGPoint::new(card_w - bw - 14.0, cta_y),
                    CGSize::new(bw, 25.0),
                ),
                local.is_none(),
                11.5,
                tag,
                target,
                lang,
                mtm,
            );
            btn.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
            footer.addSubview(&btn);
        } else {
            let host_supported = spec.is_supported_on_host();
            let unsupported_label = local
                .is_none()
                .then(|| spec.unsupported_button_label(lang))
                .flatten();
            if let Some(ref disabled_title) = unsupported_label {
                let bw = 88.0;
                let btn = MistCapsuleButton::new(
                    disabled_title,
                    CGRect::new(
                        CGPoint::new(card_w - bw - 14.0, cta_y),
                        CGSize::new(bw, 25.0),
                    ),
                    CapsuleTone::SoftNeutral,
                    11.0,
                    tag,
                    target,
                    objc2::sel!(hubPrimaryAppAction:),
                    mtm,
                );
                btn.set_enabled(false);
                btn.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
                if let Some(reason) = spec.unsupported_reason(lang) {
                    btn.setToolTip(Some(&NSString::from_str(&reason)));
                }
                footer.addSubview(&btn);
            } else {
                let (primary_title, tone, bw) = match status {
                    AppStatus::NotInstalled if !spec.supports_verified_direct_install() => {
                        (lang.pick("官网", "Web"), CapsuleTone::PrimaryAccent, 64.0)
                    }
                    AppStatus::NotInstalled => {
                        (lang.pick("获取", "Get"), CapsuleTone::PrimaryAccent, 64.0)
                    }
                    AppStatus::UpdateAvailable { .. } if host_supported => {
                        (lang.pick("更新", "Update"), CapsuleTone::UpdateAmber, 64.0)
                    }
                    AppStatus::Unknown
                    | AppStatus::UpToDate
                    | AppStatus::UpdateAvailable { .. }
                        if local.is_some_and(|l| l.has_quarantine) =>
                    {
                        (lang.pick("授权", "Auth"), CapsuleTone::PrimaryAccent, 64.0)
                    }
                    AppStatus::Unknown
                    | AppStatus::UpToDate
                    | AppStatus::UpdateAvailable { .. } => {
                        (lang.pick("打开", "Open"), CapsuleTone::SoftAccent, 64.0)
                    }
                };
                let install_key = format!("install_done:{}", spec.id);
                let slot = self.mount_three_state_capsule(
                    &footer,
                    &install_key,
                    primary_title,
                    CGRect::new(
                        CGPoint::new(card_w - bw - 14.0, cta_y),
                        CGSize::new(bw, 25.0),
                    ),
                    tone,
                    12.0,
                    tag,
                    !is_busy,
                    target,
                    objc2::sel!(hubPrimaryAppAction:),
                    mtm,
                );
                slot.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
            }
        }
        card.addSubview(&footer);

        card
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn build_app_card(
        &self,
        tag: isize,
        spec: &ManagedAppSpec,
        local: Option<&LocalAppInfo>,
        remote: Option<&RemoteReleaseInfo>,
        active_task: Option<&ActiveTaskState>,
        card_w: f64,
        mtm: MainThreadMarker,
    ) -> Retained<MistCardView> {
        let lang = self.ivars().lang.get();
        let target: &AnyObject = self;
        let status = evaluate_app_status(local, remote);
        let compact = card_w < 540.0;
        let card_h = catalog_view::card_height_for_width(card_w);

        let card = MistCardView::new(
            CGRect::new(CGPoint::ZERO, CGSize::new(card_w, card_h)),
            SurfaceStyle::ElevatedCard,
            false,
            mtm,
        );

        let icon_sz = if compact { 44.0 } else { 60.0 };
        let icon_x = if compact { 14.0 } else { 18.0 };
        let icon_y = if compact { 21.0 } else { 20.0 };
        let icon_view = NSImageView::initWithFrame(
            NSImageView::alloc(mtm),
            CGRect::new(CGPoint::new(icon_x, icon_y), CGSize::new(icon_sz, icon_sz)),
        );
        icon_view.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        if let Some(img) = resolve_app_icon(&spec.id, local.map(|l| l.path.as_path())) {
            icon_view.setImage(Some(&img));
        } else if let Some(sym) = sf_symbol("app.fill", if compact { 24.0 } else { 32.0 }, false) {
            icon_view.setImage(Some(&sym));
        }
        card.addSubview(&icon_view);

        // Right-side Capsule CTA (or in-button live progress) + persistent `•••` menu
        let is_busy = self.ivars().busy_quick_actions.borrow().contains(&spec.id);
        let mut rx = card_w - if compact { 12.0 } else { 18.0 };
        let cta_y = if compact { 30.0 } else { 34.0 };
        let cta_h = if compact { 26.0 } else { 28.0 };
        let more_sz = if compact { 22.0 } else { 26.0 };
        rx -= more_sz;
        let more_btn = make_symbol_button(
            "ellipsis.circle",
            lang.pick("更多操作（日志、访达定位、重装、卸载）", "More actions"),
            CGRect::new(
                CGPoint::new(rx, cta_y + (cta_h - more_sz) * 0.5),
                CGSize::new(more_sz, more_sz),
            ),
            tag,
            None,
            target,
            objc2::sel!(hubOpenAppMenu:),
            mtm,
        );
        let is_queued =
            active_task.is_none() && self.ivars().install_queue.borrow().contains_app(&spec.id);
        more_btn.setEnabled(!is_busy && active_task.is_none() && !is_queued);
        more_btn.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
        card.addSubview(&more_btn);

        rx -= if compact { 5.0 } else { 8.0 };
        if let Some(task) = active_task {
            let (frac, short_txt, can_cancel, tip) = progress_capsule_state(&task.stage, lang);
            let tone = if task.is_fresh_install {
                CapsuleTone::ProgressAccent
            } else {
                CapsuleTone::ProgressAmber
            };
            let primary_w = if compact { 64.0 } else { 76.0 };
            rx -= primary_w;
            let btn = MistCapsuleButton::new_progress(
                &short_txt,
                can_cancel.then(|| lang.pick("取消", "Cancel")),
                frac,
                CGRect::new(CGPoint::new(rx, cta_y), CGSize::new(primary_w, cta_h)),
                tone,
                if compact { 11.5 } else { 12.0 },
                tag,
                target,
                objc2::sel!(hubCancelTask:),
                mtm,
            );
            btn.set_enabled(can_cancel);
            btn.setToolTip(Some(&NSString::from_str(&tip)));
            btn.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
            card.addSubview(&btn);

            self.ivars().live_progress_views.borrow_mut().insert(
                spec.id.clone(),
                LiveProgressRefs {
                    button: btn,
                    detail_label: None,
                },
            );
        } else if is_queued {
            let primary_w = if compact { 64.0 } else { 76.0 };
            rx -= primary_w;
            let btn = make_queued_capsule(
                CGRect::new(CGPoint::new(rx, cta_y), CGSize::new(primary_w, cta_h)),
                local.is_none(),
                if compact { 11.5 } else { 12.0 },
                tag,
                target,
                lang,
                mtm,
            );
            btn.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
            card.addSubview(&btn);
        } else {
            let host_supported = spec.is_supported_on_host();
            let unsupported_label = local
                .is_none()
                .then(|| spec.unsupported_button_label(lang))
                .flatten();
            if let Some(ref disabled_title) = unsupported_label {
                let primary_w: f64 = if compact {
                    88.0
                } else if lang == Lang::Zh {
                    112.0
                } else {
                    116.0
                };
                rx -= primary_w;
                let primary_frame =
                    CGRect::new(CGPoint::new(rx, cta_y), CGSize::new(primary_w, cta_h));
                let btn = MistCapsuleButton::new(
                    disabled_title,
                    primary_frame,
                    CapsuleTone::SoftNeutral,
                    if compact { 11.0 } else { 12.0 },
                    tag,
                    target,
                    objc2::sel!(hubPrimaryAppAction:),
                    mtm,
                );
                btn.set_enabled(false);
                btn.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
                if let Some(reason) = spec.unsupported_reason(lang) {
                    btn.setToolTip(Some(&NSString::from_str(&reason)));
                }
                card.addSubview(&btn);
            } else {
                let (primary_title, tone, primary_w) = match status {
                    AppStatus::NotInstalled if !spec.supports_verified_direct_install() => (
                        lang.pick(if compact { "官网" } else { "官网下载" }, "Website"),
                        CapsuleTone::PrimaryAccent,
                        if compact { 60.0 } else { 88.0 },
                    ),
                    AppStatus::NotInstalled => (
                        lang.pick("获取", "Get"),
                        CapsuleTone::PrimaryAccent,
                        if compact { 64.0 } else { 76.0 },
                    ),
                    AppStatus::UpdateAvailable { .. } if host_supported => (
                        lang.pick("更新", "Update"),
                        CapsuleTone::UpdateAmber,
                        if compact { 64.0 } else { 76.0 },
                    ),
                    AppStatus::Unknown
                    | AppStatus::UpToDate
                    | AppStatus::UpdateAvailable { .. }
                        if local.is_some_and(|l| l.has_quarantine) =>
                    {
                        (
                            lang.pick(if compact { "授权" } else { "授权并打开" }, "Authorize"),
                            CapsuleTone::PrimaryAccent,
                            if compact { 64.0 } else { 96.0 },
                        )
                    }
                    AppStatus::Unknown
                    | AppStatus::UpToDate
                    | AppStatus::UpdateAvailable { .. } => (
                        lang.pick("打开", "Open"),
                        CapsuleTone::SoftAccent,
                        if compact { 64.0 } else { 76.0 },
                    ),
                };
                rx -= primary_w;
                let primary_frame =
                    CGRect::new(CGPoint::new(rx, cta_y), CGSize::new(primary_w, cta_h));
                let install_key = format!("install_done:{}", spec.id);
                let slot = self.mount_three_state_capsule(
                    &card,
                    &install_key,
                    primary_title,
                    primary_frame,
                    tone,
                    if compact { 12.0 } else { 13.0 },
                    tag,
                    !is_busy,
                    target,
                    objc2::sel!(hubPrimaryAppAction:),
                    mtm,
                );
                slot.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
            }
        }

        // Clean 3-line editorial typography bounded cleanly before `rx`
        let text_x = if compact { 68.0 } else { 94.0 };
        let text_max_w = (rx - text_x - 10.0).max(80.0);
        let name_y = if compact { 14.0 } else { 19.0 };
        let name_lbl = make_bold_title(&spec.name, if compact { 14.0 } else { 16.5 }, mtm);
        name_lbl.sizeToFit();
        let name_w = name_lbl.frame().size.width.min(text_max_w * 0.65);
        name_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        name_lbl.setFrame(CGRect::new(
            CGPoint::new(text_x, name_y),
            CGSize::new(name_w + 4.0, if compact { 18.0 } else { 21.0 }),
        ));
        card.addSubview(&name_lbl);

        let latest_ver = remote
            .map(|r| r.version.as_str())
            .unwrap_or(&spec.fallback_version);
        let badge_x = text_x + name_w + 7.0;
        let badge_avail = (rx - badge_x - 8.0).max(0.0);
        if badge_avail > 28.0 {
            match &status {
                AppStatus::UpdateAvailable { latest_version } => {
                    let installed_ver = local.map(|l| l.version.as_str()).unwrap_or("?");
                    let txt = if compact {
                        format!("→ v{latest_version}")
                    } else {
                        format!("v{installed_ver} → v{latest_version}")
                    };
                    let (pill, _) = make_pill(
                        &txt,
                        SurfaceStyle::Pill {
                            r: 0.94,
                            g: 0.48,
                            b: 0.08,
                            alpha: 0.16,
                        },
                        &NSColor::systemOrangeColor(),
                        CGPoint::new(badge_x, name_y + 1.0),
                        mtm,
                    );
                    card.addSubview(&pill);
                }
                AppStatus::Unknown | AppStatus::UpToDate => {
                    let installed_ver = local.map(|l| l.version.as_str()).unwrap_or(latest_ver);
                    if local.is_some_and(|l| l.has_quarantine) {
                        let (pill, _) = make_pill(
                            lang.pick("需解除隔离", "Quarantined"),
                            SurfaceStyle::Pill {
                                r: 0.94,
                                g: 0.48,
                                b: 0.08,
                                alpha: 0.16,
                            },
                            &NSColor::systemOrangeColor(),
                            CGPoint::new(badge_x, name_y + 1.0),
                            mtm,
                        );
                        card.addSubview(&pill);
                    } else {
                        let ver_text = if compact {
                            format!("v{installed_ver}")
                        } else if matches!(status, AppStatus::Unknown) {
                            format!(
                                "v{installed_ver} · {}",
                                lang.pick("未能检查更新", "Update status unknown")
                            )
                        } else if local.is_some_and(|l| l.via_homebrew) {
                            format!("v{installed_ver} · Homebrew")
                        } else {
                            format!("v{installed_ver}")
                        };
                        let ver_lbl = make_colored_label(
                            &ver_text,
                            if compact { 10.5 } else { 11.5 },
                            false,
                            &NSColor::tertiaryLabelColor(),
                            mtm,
                        );
                        ver_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
                        ver_lbl.setFrame(CGRect::new(
                            CGPoint::new(badge_x, name_y + 2.5),
                            CGSize::new(badge_avail, 15.0),
                        ));
                        ver_lbl.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
                        card.addSubview(&ver_lbl);
                    }
                }
                AppStatus::NotInstalled => {
                    let ver_text = match spec.release_date_ymd() {
                        Some(d) if compact => {
                            let short_d = d.get(5..).unwrap_or(d);
                            format!("v{latest_ver} · {short_d}")
                        }
                        Some(d) => match lang {
                            Lang::Zh => format!("v{latest_ver} · {d} 更新"),
                            Lang::En => format!("v{latest_ver} · {d}"),
                        },
                        None => format!("v{latest_ver}"),
                    };
                    let ver_lbl = make_colored_label(
                        &ver_text,
                        if compact { 10.5 } else { 11.5 },
                        false,
                        &NSColor::tertiaryLabelColor(),
                        mtm,
                    );
                    ver_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
                    ver_lbl.setFrame(CGRect::new(
                        CGPoint::new(badge_x, name_y + 2.5),
                        CGSize::new(badge_avail, 15.0),
                    ));
                    ver_lbl.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
                    card.addSubview(&ver_lbl);
                }
            }
        }

        // Line 2: Clean tagline
        let tagline = make_label(
            lang.pick(&spec.tagline_zh, &spec.tagline_en),
            if compact { 12.0 } else { 13.0 },
            false,
            false,
            mtm,
        );
        tagline.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        tagline.setFrame(CGRect::new(
            CGPoint::new(text_x, if compact { 36.0 } else { 44.0 }),
            CGSize::new(text_max_w, 17.0),
        ));
        tagline.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        card.addSubview(&tagline);

        // Line 3: Calm compact metadata leading with Author + Origin
        let size_str = remote
            .and_then(|r| r.size_bytes)
            .map(format_file_size)
            .unwrap_or_else(|| spec.fallback_size_label.clone());
        let dl_part = remote
            .and_then(|r| r.downloads)
            .or(spec.github_downloads)
            .filter(|&d| d > 0)
            .map(|d| format!(" · {}", format_downloads(d, lang)))
            .or_else(|| {
                spec.github_stars
                    .filter(|&s| s > 0)
                    .map(|s| format!(" · ★ {s}"))
            })
            .unwrap_or_default();
        let author = spec.author.trim();
        let origin = spec.trust_tier.badge_label(lang);
        let author_origin = if author.is_empty() {
            origin.to_string()
        } else {
            format!("{author} · {origin}")
        };
        let meta = if let Some(reason) = spec.unsupported_reason(lang) {
            format!("{author_origin} · {reason}")
        } else if compact {
            format!("{author_origin}{dl_part}")
        } else {
            format!(
                "{author_origin} · {} · {size_str}{dl_part}",
                spec.category.title(lang),
            )
        };
        let meta_lbl = make_colored_label(
            &meta,
            if compact { 10.5 } else { 11.5 },
            false,
            &NSColor::tertiaryLabelColor(),
            mtm,
        );
        meta_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        meta_lbl.setFrame(CGRect::new(
            CGPoint::new(text_x, if compact { 56.0 } else { 65.0 }),
            CGSize::new(text_max_w, 15.0),
        ));
        meta_lbl.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        card.addSubview(&meta_lbl);

        // Transparent hit zone on the left info area to open App Detail View
        let hit_w = (rx - 8.0).max(160.0);
        let detail_hit = make_transparent_hit_button(
            CGRect::new(
                CGPoint::ZERO,
                CGSize::new(hit_w, if compact { 82.0 } else { 96.0 }),
            ),
            tag,
            mtm,
        );
        unsafe {
            detail_hit.setTarget(Some(target));
            detail_hit.setAction(Some(objc2::sel!(hubOpenAppDetail:)));
        }
        detail_hit.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        card.addSubview(&detail_hit);

        card
    }

    pub(super) fn build_updates_pane(&self, host: &MistFlippedView, mtm: MainThreadMarker) {
        let lang = self.ivars().lang.get();
        let target: &AnyObject = self;
        let (pane_w, win_h, pad_x, card_w) = self.content_metrics();
        let (_, updatable_count) = self.count_summary();
        let (self_ver, self_build, _) = current_bundle_info(env!("CARGO_PKG_VERSION"));

        let title = make_bold_title(lang.pick("软件更新", "Updates"), 24.0, mtm);
        title.setFrame(CGRect::new(
            CGPoint::new(pad_x, 24.0),
            CGSize::new(300.0, 30.0),
        ));
        host.addSubview(&title);

        let mut rx = pane_w - pad_x;
        let check_w = 104.0;
        rx -= check_w;
        self.mount_three_state_capsule(
            host,
            "refresh_all",
            lang.pick("检查全部更新", "Check Updates"),
            CGRect::new(CGPoint::new(rx, 26.0), CGSize::new(check_w, 28.0)),
            CapsuleTone::SoftNeutral,
            12.0,
            0,
            !self.ivars().is_refreshing.get(),
            target,
            objc2::sel!(hubRefreshAll:),
            mtm,
        );

        if updatable_count > 0 {
            let upd_w = 114.0;
            rx -= upd_w + 8.0;
            let upd_btn = MistCapsuleButton::new(
                &match lang {
                    Lang::Zh => format!("全部更新 ({updatable_count})"),
                    Lang::En => format!("Update All ({updatable_count})"),
                },
                CGRect::new(CGPoint::new(rx, 26.0), CGSize::new(upd_w, 28.0)),
                CapsuleTone::UpdateAmber,
                12.0,
                0,
                target,
                objc2::sel!(hubUpdateAll:),
                mtm,
            );
            host.addSubview(&upd_btn);
        }

        let scroll_y = 68.0;
        let scroll_h = win_h - scroll_y;
        let scroll = NSScrollView::initWithFrame(
            NSScrollView::alloc(mtm),
            CGRect::new(CGPoint::new(0.0, scroll_y), CGSize::new(pane_w, scroll_h)),
        );
        scroll.setDrawsBackground(false);

        let doc = MistFlippedView::new(
            CGRect::new(CGPoint::ZERO, CGSize::new(pane_w, scroll_h)),
            mtm,
        );
        let mut cur_y = 14.0;
        let mut entries = Vec::new();

        let self_upd = self.ivars().install_queue.borrow().manifest().cloned();
        if let Some(m) = self_upd {
            let banner = self.build_self_update_banner(&m, card_w, mtm);
            banner.setFrame(CGRect::new(
                CGPoint::new(pad_x, cur_y),
                CGSize::new(card_w, 48.0),
            ));
            doc.addSubview(&banner);
            cur_y += 62.0;
        } else {
            let hub_card = MistCardView::new(
                CGRect::new(CGPoint::new(pad_x, cur_y), CGSize::new(card_w, 72.0)),
                SurfaceStyle::ElevatedCard,
                false,
                mtm,
            );
            let t = make_bold_title(&format!("MistHub v{self_ver}"), 14.5, mtm);
            t.setFrame(CGRect::new(
                CGPoint::new(18.0, 16.0),
                CGSize::new((card_w - 152.0).max(260.0), 19.0),
            ));
            hub_card.addSubview(&t);

            let self_fb = self.feedback_state("self_update");
            let self_idle = match lang {
                Lang::Zh => format!("Build {self_build} · 商店本体支持 Ed25519 + APFS 原子热更新"),
                Lang::En => format!("Build {self_build} · Ed25519 + APFS atomic self-update ready"),
            };
            let self_loading = lang
                .pick("正在检查 MistHub 新版本…", "Checking for MistHub updates…")
                .to_string();
            let s = make_label(
                if matches!(self_fb, InlineFeedbackState::Loading) {
                    &self_loading
                } else {
                    &self_idle
                },
                12.0,
                false,
                true,
                mtm,
            );
            s.setFrame(CGRect::new(
                CGPoint::new(18.0, 38.0),
                CGSize::new((card_w - 152.0).max(300.0), 16.0),
            ));
            self.register_feedback_subtitle("self_update", &s, self_idle, self_loading);
            hub_card.addSubview(&s);

            self.mount_three_state_capsule(
                &hub_card,
                "self_update",
                lang.pick("检查商店更新", "Check Client"),
                CGRect::new(CGPoint::new(card_w - 118.0, 22.0), CGSize::new(102.0, 28.0)),
                CapsuleTone::SoftAccent,
                12.0,
                0,
                !self.ivars().is_checking_self_update.get(),
                target,
                objc2::sel!(hubCheckSelfUpdate:),
                mtm,
            );
            doc.addSubview(&hub_card);
            cur_y += 88.0;
        }

        let catalog = self.ivars().catalog.borrow();
        let local_map = self.ivars().local_apps.borrow();
        let remote_map = self.ivars().remote_apps.borrow();
        let active_tasks = self.ivars().active_tasks.borrow();

        let updatable_apps: Vec<(usize, &ManagedAppSpec)> = catalog
            .iter()
            .enumerate()
            .filter(|(_, spec)| {
                (spec.is_supported_on_host()
                    && matches!(
                        evaluate_app_status(local_map.get(&spec.id), remote_map.get(&spec.id)),
                        AppStatus::UpdateAvailable { .. }
                    ))
                    || active_tasks.contains_key(&spec.id)
            })
            .collect();

        if updatable_apps.is_empty() {
            let ok_card = MistCardView::new(
                CGRect::new(CGPoint::new(pad_x, cur_y), CGSize::new(card_w, 72.0)),
                SurfaceStyle::ElevatedCard,
                false,
                mtm,
            );
            let iv = NSImageView::initWithFrame(
                NSImageView::alloc(mtm),
                CGRect::new(CGPoint::new(18.0, 22.0), CGSize::new(28.0, 28.0)),
            );
            iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            if let Some(img) = sf_symbol("checkmark.seal.fill", 24.0, true) {
                iv.setImage(Some(&img));
                iv.setContentTintColor(Some(&NSColor::systemGreenColor()));
            }
            ok_card.addSubview(&iv);

            let ok_title = make_bold_title(
                lang.pick(
                    "全部已安装软件均为最新版本",
                    "All Installed Apps Are Up to Date",
                ),
                14.0,
                mtm,
            );
            ok_title.setFrame(CGRect::new(
                CGPoint::new(56.0, 17.0),
                CGSize::new(400.0, 19.0),
            ));
            ok_card.addSubview(&ok_title);

            let ok_sub = make_label(
                lang.pick(
                    "点击下方任意应用卡片的「•••」可查看更新日志或执行重装修复。",
                    "Click “•••” on any installed app below to view release notes or reinstall.",
                ),
                12.0,
                false,
                true,
                mtm,
            );
            ok_sub.setFrame(CGRect::new(
                CGPoint::new(56.0, 39.0),
                CGSize::new(480.0, 16.0),
            ));
            ok_card.addSubview(&ok_sub);
            doc.addSubview(&ok_card);
            cur_y += 92.0;
        } else {
            for (idx, _spec) in updatable_apps {
                let h = catalog_view::card_height();
                entries.push((
                    idx,
                    CGRect::new(CGPoint::new(pad_x, cur_y), CGSize::new(card_w, h)),
                ));
                cur_y += h + 16.0;
            }
        }

        let recent_installed: Vec<(usize, &ManagedAppSpec)> = catalog
            .iter()
            .enumerate()
            .filter(|(_, spec)| {
                matches!(
                    evaluate_app_status(local_map.get(&spec.id), remote_map.get(&spec.id)),
                    AppStatus::UpToDate
                ) && !active_tasks.contains_key(&spec.id)
            })
            .collect();

        if !recent_installed.is_empty() {
            let sec = make_colored_label(
                lang.pick("已是最新", "UP TO DATE"),
                11.5,
                true,
                &NSColor::secondaryLabelColor(),
                mtm,
            );
            sec.setFrame(CGRect::new(
                CGPoint::new(pad_x + 4.0, cur_y),
                CGSize::new(card_w, 16.0),
            ));
            doc.addSubview(&sec);
            cur_y += 24.0;

            for (idx, _spec) in recent_installed {
                let h = catalog_view::card_height();
                entries.push((
                    idx,
                    CGRect::new(CGPoint::new(pad_x, cur_y), CGSize::new(card_w, h)),
                ));
                cur_y += h + 16.0;
            }
        }

        self.finalize_scroll_pane(&scroll, &doc, pane_w, scroll_h, cur_y + 12.0);
        host.addSubview(&scroll);
        self.attach_catalog_view(&scroll, doc, entries, mtm);
    }
}
