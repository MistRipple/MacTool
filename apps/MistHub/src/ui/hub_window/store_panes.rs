use super::*;

impl HubWindowController {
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

        // Clean Apple Page Header
        let title_str = if !query.is_empty() {
            match lang {
                Lang::Zh => format!("搜索 “{query}”"),
                Lang::En => format!("Search “{query}”"),
            }
        } else {
            match filter {
                StoreFilter::All => lang.pick("精选探索", "Discover").to_string(),
                StoreFilter::Category(cat) => cat.title(lang).to_string(),
                StoreFilter::Installed => lang.pick("已安装", "Installed").to_string(),
            }
        };
        let header_title = make_bold_title(&title_str, 24.0, mtm);
        header_title.setFrame(CGRect::new(
            CGPoint::new(pad_x, 24.0),
            CGSize::new(380.0, 30.0),
        ));
        host.addSubview(&header_title);

        // Top-right soft capsule controls (native 3-state inline feedback)
        let mut rx = pane_w - pad_x;
        let refresh_w = 92.0;
        rx -= refresh_w;
        self.mount_three_state_capsule(
            host,
            "refresh_all",
            lang.pick("检查更新", "Refresh"),
            CGRect::new(CGPoint::new(rx, 26.0), CGSize::new(refresh_w, 28.0)),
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
                CapsuleTone::PrimaryAccent,
                12.0,
                0,
                target,
                objc2::sel!(hubUpdateAll:),
                mtm,
            );
            host.addSubview(&upd_btn);
        }

        let scroll_y = 66.0;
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

        let filtered: Vec<(usize, &ManagedAppSpec)> = catalog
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
            .collect();

        let doc = MistFlippedView::new(
            CGRect::new(CGPoint::ZERO, CGSize::new(pane_w, scroll_h)),
            mtm,
        );
        let mut cur_y = 14.0;
        let mut entries = Vec::new();

        if let Some(m) = self_upd {
            let banner = self.build_self_update_banner(&m, card_w, mtm);
            banner.setFrame(CGRect::new(
                CGPoint::new(pad_x, cur_y),
                CGSize::new(card_w, 48.0),
            ));
            doc.addSubview(&banner);
            cur_y += 62.0;
        }

        // Apple Mac App Store Editorial Hero Banner on Featured
        if matches!(filter, StoreFilter::All) && query.is_empty() {
            let hero = self.build_featured_hero(card_w, mtm);
            hero.setFrame(CGRect::new(
                CGPoint::new(pad_x, cur_y),
                CGSize::new(card_w, 174.0),
            ));
            doc.addSubview(&hero);
            cur_y += 194.0;

            let sec_lbl = make_bold_title(
                lang.pick("精选 Rust 桌面应用", "Curated Rust Essentials"),
                15.0,
                mtm,
            );
            sec_lbl.setFrame(CGRect::new(
                CGPoint::new(pad_x + 2.0, cur_y),
                CGSize::new(220.0, 20.0),
            ));
            doc.addSubview(&sec_lbl);

            let sync_idle = if self.ivars().synced_registry.get() {
                match lang {
                    Lang::Zh => format!(
                        "已直连 misthub-registry · 已验签 {} 项 · 支持 .zip / .dmg",
                        self.ivars().verified_manifests.get()
                    ),
                    Lang::En => format!(
                        "Connected misthub-registry · {} verified · .zip & .dmg",
                        self.ivars().verified_manifests.get()
                    ),
                }
            } else {
                lang.pick("支持 .zip / .dmg 验签安装", ".zip & .dmg verified")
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
            let sync_w = (card_w - 228.0).max(280.0);
            sync_note.setFrame(CGRect::new(
                CGPoint::new(pad_x + card_w - sync_w - 2.0, cur_y + 2.0),
                CGSize::new(sync_w, 16.0),
            ));
            self.register_feedback_subtitle("refresh_all", &sync_note, sync_idle, sync_loading);
            doc.addSubview(&sync_note);
            cur_y += 30.0;
        }

        if filtered.is_empty() {
            let empty_card = MistCardView::new(
                CGRect::new(CGPoint::new(pad_x, cur_y + 6.0), CGSize::new(card_w, 176.0)),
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
            empty_card.addSubview(&title_lbl);

            let sub_lbl = make_wrapped_label(
                e_sub,
                12.5,
                true,
                CGRect::new(CGPoint::new(54.0, 86.0), CGSize::new(card_w - 108.0, 36.0)),
                mtm,
            );
            sub_lbl.setAlignment(NSTextAlignment::Center);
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
                empty_card.addSubview(&go_btn);
            }
            doc.addSubview(&empty_card);
            cur_y += 180.0;
        } else {
            for (idx, spec) in filtered {
                let h = catalog_view::card_height(active_tasks.contains_key(&spec.id));
                entries.push((
                    idx,
                    CGRect::new(CGPoint::new(pad_x, cur_y), CGSize::new(card_w, h)),
                ));
                cur_y += h + 16.0;
            }
        }

        self.finalize_scroll_pane(&scroll, &doc, pane_w, scroll_h, cur_y + 4.0);
        host.addSubview(&scroll);
        self.attach_catalog_view(&scroll, doc, entries, mtm);
    }

    pub(super) fn build_featured_hero(
        &self,
        card_w: f64,
        mtm: MainThreadMarker,
    ) -> Retained<MistHeroView> {
        let lang = self.ivars().lang.get();
        let target: &AnyObject = self;
        let hero = MistHeroView::new(CGRect::new(CGPoint::ZERO, CGSize::new(card_w, 174.0)), mtm);

        // Frosted Apple editorial eyebrow badge
        let badge = MistCardView::new(
            CGRect::new(CGPoint::new(24.0, 20.0), CGSize::new(192.0, 20.0)),
            SurfaceStyle::HeroEyebrowPill,
            false,
            mtm,
        );
        let eyebrow = make_colored_label(
            "RUST · MACOS APP STORE",
            10.0,
            true,
            &NSColor::controlAccentColor(),
            mtm,
        );
        eyebrow.setAlignment(NSTextAlignment::Center);
        eyebrow.setFrame(CGRect::new(
            CGPoint::new(6.0, 3.0),
            CGSize::new(180.0, 14.0),
        ));
        badge.addSubview(&eyebrow);
        hero.addSubview(&badge);

        let headline = make_bold_title(
            lang.pick(
                "Rust 驱动，精选高效 macOS 工具",
                "Rust-Powered macOS Essentials",
            ),
            23.0,
            mtm,
        );
        headline.setFrame(CGRect::new(
            CGPoint::new(24.0, 46.0),
            CGSize::new(430.0, 30.0),
        ));
        hero.addSubview(&headline);

        let desc = make_wrapped_label(
            lang.pick(
                "汇聚 Rust 核心驱动的优质 macOS 桌面应用（官方自研坚持纯 Rust 原生）— 自动匹配芯片，全程验签保护。",
                "Curating Rust-powered macOS apps (100% pure-Rust native for official tools) with automatic chip matching and signature verification.",
            ),
            12.5,
            true,
            CGRect::new(CGPoint::new(24.0, 82.0), CGSize::new(card_w - 285.0, 38.0)),
            mtm,
        );
        hero.addSubview(&desc);

        let cta1 = MistCapsuleButton::new(
            lang.pick("提交我的 Rust 工具", "Submit Your Rust App"),
            CGRect::new(CGPoint::new(24.0, 128.0), CGSize::new(148.0, 30.0)),
            CapsuleTone::PrimaryAccent,
            12.0,
            6,
            target,
            objc2::sel!(hubSelectNav:),
            mtm,
        );
        hero.addSubview(&cta1);

        let cta2 = MistCapsuleButton::new(
            lang.pick("访问官网 ↗", "Visit Website ↗"),
            CGRect::new(CGPoint::new(182.0, 128.0), CGSize::new(106.0, 30.0)),
            CapsuleTone::HeroGlass,
            12.0,
            0,
            target,
            objc2::sel!(hubOpenWebsite:),
            mtm,
        );
        hero.addSubview(&cta2);

        // Right-side floating Apple editorial icon triad (2 official + top-starred community when present)
        let slots: [(f64, f64, f64); 3] = [
            (card_w - 224.0, 26.0, 66.0),
            (card_w - 144.0, 82.0, 68.0),
            (card_w - 92.0, 18.0, 58.0),
        ];
        let featured_ids: Vec<String> = {
            let catalog = self.ivars().catalog.borrow();
            let mut ids: Vec<String> = catalog
                .iter()
                .filter(|s| matches!(s.trust_tier, AppTrustTier::Official))
                .take(2)
                .map(|s| s.id.clone())
                .collect();
            if let Some(top_comm) = catalog
                .iter()
                .filter(|s| matches!(s.trust_tier, AppTrustTier::Community))
                .max_by_key(|s| s.github_stars.unwrap_or(0))
            {
                ids.push(top_comm.id.clone());
            }
            for s in catalog.iter() {
                if ids.len() >= 3 {
                    break;
                }
                if !ids.contains(&s.id) {
                    ids.push(s.id.clone());
                }
            }
            ids
        };
        let local_map = self.ivars().local_apps.borrow();
        for (idx, app_id) in featured_ids.iter().enumerate() {
            let (x, y, sz) = slots[idx];
            let pedestal = MistCardView::new(
                CGRect::new(CGPoint::new(x, y), CGSize::new(sz, sz)),
                SurfaceStyle::HeroIconPedestal,
                false,
                mtm,
            );
            let pad = 6.0;
            let iv = NSImageView::initWithFrame(
                NSImageView::alloc(mtm),
                CGRect::new(
                    CGPoint::new(pad, pad),
                    CGSize::new(sz - pad * 2.0, sz - pad * 2.0),
                ),
            );
            iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            let local_path = local_map.get(app_id).map(|l| l.path.as_path());
            if let Some(img) = resolve_app_icon(app_id, local_path) {
                iv.setImage(Some(&img));
            } else if let Some(sym) = sf_symbol("app.fill", 28.0, false) {
                iv.setImage(Some(&sym));
            }
            pedestal.addSubview(&iv);
            hero.addSubview(&pedestal);
        }

        hero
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
        let card_h = catalog_view::card_height(active_task.is_some());

        let card = MistCardView::new(
            CGRect::new(CGPoint::ZERO, CGSize::new(card_w, card_h)),
            SurfaceStyle::ElevatedCard,
            false,
            mtm,
        );

        // Clean 60×60 App Store icon
        let icon_view = NSImageView::initWithFrame(
            NSImageView::alloc(mtm),
            CGRect::new(CGPoint::new(18.0, 20.0), CGSize::new(60.0, 60.0)),
        );
        icon_view.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        if let Some(img) = resolve_app_icon(&spec.id, local.map(|l| l.path.as_path())) {
            icon_view.setImage(Some(&img));
        } else if let Some(sym) = sf_symbol("app.fill", 32.0, false) {
            icon_view.setImage(Some(&sym));
        }
        card.addSubview(&icon_view);

        // Clean 3-line editorial typography (no pill soup!)
        let text_x = 94.0;
        let name_lbl = make_bold_title(&spec.name, 16.5, mtm);
        name_lbl.sizeToFit();
        let name_w = name_lbl.frame().size.width;
        name_lbl.setFrame(CGRect::new(
            CGPoint::new(text_x, 19.0),
            CGSize::new(name_w + 4.0, 21.0),
        ));
        card.addSubview(&name_lbl);

        let latest_ver = remote
            .map(|r| r.version.as_str())
            .unwrap_or(&spec.fallback_version);
        let badge_x = text_x + name_w + 10.0;
        match &status {
            AppStatus::UpdateAvailable { latest_version } => {
                let installed_ver = local.map(|l| l.version.as_str()).unwrap_or("?");
                let (pill, _) = make_pill(
                    &format!("v{installed_ver} → v{latest_version}"),
                    SurfaceStyle::Pill {
                        r: 0.94,
                        g: 0.48,
                        b: 0.08,
                        alpha: 0.16,
                    },
                    &NSColor::systemOrangeColor(),
                    CGPoint::new(badge_x, 20.5),
                    mtm,
                );
                card.addSubview(&pill);
            }
            AppStatus::Unknown | AppStatus::UpToDate => {
                let installed_ver = local.map(|l| l.version.as_str()).unwrap_or(latest_ver);
                if local.is_some_and(|l| l.has_quarantine) {
                    let (pill, _) = make_pill(
                        &match lang {
                            Lang::Zh => format!("v{installed_ver} · 需解除隔离"),
                            Lang::En => format!("v{installed_ver} · Quarantined"),
                        },
                        SurfaceStyle::Pill {
                            r: 0.94,
                            g: 0.48,
                            b: 0.08,
                            alpha: 0.16,
                        },
                        &NSColor::systemOrangeColor(),
                        CGPoint::new(badge_x, 20.5),
                        mtm,
                    );
                    card.addSubview(&pill);
                } else {
                    let ver_text = if matches!(status, AppStatus::Unknown) {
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
                        11.5,
                        false,
                        &NSColor::tertiaryLabelColor(),
                        mtm,
                    );
                    ver_lbl.setFrame(CGRect::new(
                        CGPoint::new(badge_x, 22.0),
                        CGSize::new(180.0, 16.0),
                    ));
                    card.addSubview(&ver_lbl);
                }
            }
            AppStatus::NotInstalled => {
                let ver_text = match spec.release_date_ymd() {
                    Some(d) => match lang {
                        Lang::Zh => format!("v{latest_ver} · {d} 更新"),
                        Lang::En => format!("v{latest_ver} · {d}"),
                    },
                    None => format!("v{latest_ver}"),
                };
                let ver_lbl =
                    make_colored_label(&ver_text, 11.5, false, &NSColor::tertiaryLabelColor(), mtm);
                ver_lbl.setFrame(CGRect::new(
                    CGPoint::new(badge_x, 22.0),
                    CGSize::new(220.0, 16.0),
                ));
                card.addSubview(&ver_lbl);
            }
        }

        // Right-side App Store Capsule CTA + single clean `•••` menu
        let is_busy = self.ivars().busy_quick_actions.borrow().contains(&spec.id);
        let mut rx = card_w - 18.0;
        if let Some(task) = active_task {
            let can_cancel = matches!(
                task.stage,
                InstallStage::FetchingManifest | InstallStage::Downloading { .. }
            );
            let w = 80.0;
            rx -= w;
            let btn = MistCapsuleButton::new(
                if can_cancel {
                    lang.pick("取消", "Cancel")
                } else {
                    lang.pick("处理中…", "Working…")
                },
                CGRect::new(CGPoint::new(rx, 34.0), CGSize::new(w, 28.0)),
                CapsuleTone::SoftNeutral,
                12.0,
                tag,
                target,
                objc2::sel!(hubCancelTask:),
                mtm,
            );
            btn.set_enabled(can_cancel);
            card.addSubview(&btn);
        } else {
            rx -= 28.0;
            let more_btn = make_symbol_button(
                "ellipsis.circle",
                lang.pick("更多操作（日志、访达定位、重装、卸载）", "More actions"),
                CGRect::new(CGPoint::new(rx, 35.0), CGSize::new(26.0, 26.0)),
                tag,
                None,
                target,
                objc2::sel!(hubOpenAppMenu:),
                mtm,
            );
            more_btn.setEnabled(!is_busy);
            card.addSubview(&more_btn);

            rx -= 8.0;
            let host_supported = spec.is_supported_on_host();
            let unsupported_label = local
                .is_none()
                .then(|| spec.unsupported_button_label(lang))
                .flatten();
            if let Some(ref disabled_title) = unsupported_label {
                let primary_w: f64 = if lang == Lang::Zh { 112.0 } else { 116.0 };
                rx -= primary_w;
                let primary_frame =
                    CGRect::new(CGPoint::new(rx, 34.0), CGSize::new(primary_w, 28.0));
                let btn = MistCapsuleButton::new(
                    disabled_title,
                    primary_frame,
                    CapsuleTone::SoftNeutral,
                    12.0,
                    tag,
                    target,
                    objc2::sel!(hubPrimaryAppAction:),
                    mtm,
                );
                btn.set_enabled(false);
                if let Some(reason) = spec.unsupported_reason(lang) {
                    btn.setToolTip(Some(&NSString::from_str(&reason)));
                }
                card.addSubview(&btn);
            } else {
                let (primary_title, tone, primary_w) = match status {
                    AppStatus::NotInstalled if !spec.supports_verified_direct_install() => (
                        lang.pick("官网下载", "Website"),
                        CapsuleTone::PrimaryAccent,
                        88.0,
                    ),
                    AppStatus::NotInstalled => {
                        (lang.pick("获取", "Get"), CapsuleTone::PrimaryAccent, 74.0)
                    }
                    AppStatus::UpdateAvailable { .. } if host_supported => (
                        lang.pick("更新", "Update"),
                        CapsuleTone::PrimaryAccent,
                        74.0,
                    ),
                    AppStatus::Unknown
                    | AppStatus::UpToDate
                    | AppStatus::UpdateAvailable { .. }
                        if local.is_some_and(|l| l.has_quarantine) =>
                    {
                        (
                            lang.pick("授权并打开", "Authorize"),
                            CapsuleTone::PrimaryAccent,
                            96.0,
                        )
                    }
                    AppStatus::Unknown
                    | AppStatus::UpToDate
                    | AppStatus::UpdateAvailable { .. } => {
                        (lang.pick("打开", "Open"), CapsuleTone::SoftAccent, 74.0)
                    }
                };
                rx -= primary_w;
                let primary_frame =
                    CGRect::new(CGPoint::new(rx, 34.0), CGSize::new(primary_w, 28.0));
                let install_key = format!("install_done:{}", spec.id);
                self.mount_three_state_capsule(
                    &card,
                    &install_key,
                    primary_title,
                    primary_frame,
                    tone,
                    13.0,
                    tag,
                    !is_busy,
                    target,
                    objc2::sel!(hubPrimaryAppAction:),
                    mtm,
                );
            }
        }

        // Line 2: Clean tagline
        let tagline = make_label(
            lang.pick(&spec.tagline_zh, &spec.tagline_en),
            13.0,
            false,
            false,
            mtm,
        );
        tagline.setFrame(CGRect::new(
            CGPoint::new(text_x, 44.0),
            CGSize::new(rx - text_x - 16.0, 18.0),
        ));
        card.addSubview(&tagline);

        // Line 3: Calm compact metadata
        let size_str = remote
            .and_then(|r| r.size_bytes)
            .map(format_file_size)
            .unwrap_or_else(|| spec.fallback_size_label.clone());
        let dl_part = remote
            .and_then(|r| r.downloads)
            .or(spec.github_downloads)
            .filter(|&d| d > 0)
            .map(|d| format!(" · {}", format_downloads(d, lang)))
            .unwrap_or_default();
        let meta = if let Some(reason) = spec.unsupported_reason(lang) {
            format!(
                "{} · {} · {reason}",
                spec.category.title(lang),
                spec.trust_tier.badge_label(lang),
            )
        } else {
            format!(
                "{} · {} · {} · {size_str}{dl_part}",
                spec.category.title(lang),
                spec.trust_tier.badge_label(lang),
                spec.rust_stack,
            )
        };
        let meta_lbl = make_colored_label(&meta, 11.5, false, &NSColor::tertiaryLabelColor(), mtm);
        meta_lbl.setFrame(CGRect::new(
            CGPoint::new(text_x, 65.0),
            CGSize::new(rx - text_x - 16.0, 16.0),
        ));
        card.addSubview(&meta_lbl);

        // Transparent hit zone on the left info area to open the native App Store Detail View
        let hit_w = (rx - 10.0).max(200.0);
        let detail_hit = make_transparent_hit_button(
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(hit_w, 96.0)),
            tag,
            mtm,
        );
        unsafe {
            detail_hit.setTarget(Some(target));
            detail_hit.setAction(Some(objc2::sel!(hubOpenAppDetail:)));
        }
        card.addSubview(&detail_hit);

        // Bottom Inset Strip (Download Progress OR Installed Quick Controls)
        if let Some(task) = active_task {
            let inset = MistCardView::new(
                CGRect::new(CGPoint::new(16.0, 94.0), CGSize::new(card_w - 32.0, 46.0)),
                SurfaceStyle::CardFooterInset,
                false,
                mtm,
            );
            let bar = NSProgressIndicator::initWithFrame(
                NSProgressIndicator::alloc(mtm),
                CGRect::new(CGPoint::new(12.0, 10.0), CGSize::new(card_w - 56.0, 12.0)),
            );
            bar.setStyle(NSProgressIndicatorStyle::Bar);
            bar.setMinValue(0.0);
            bar.setMaxValue(100.0);
            match &task.stage {
                InstallStage::Downloading {
                    received, total, ..
                } if *total > 0 => {
                    bar.setIndeterminate(false);
                    bar.setDoubleValue((*received as f64 / *total as f64) * 100.0);
                }
                _ => {
                    bar.setIndeterminate(true);
                    unsafe { bar.startAnimation(None) };
                }
            }
            inset.addSubview(&bar);

            let prog_lbl = make_label(&stage_label(&task.stage, lang), 11.0, false, true, mtm);
            prog_lbl.setFrame(CGRect::new(
                CGPoint::new(12.0, 25.0),
                CGSize::new(card_w - 56.0, 15.0),
            ));
            inset.addSubview(&prog_lbl);
            card.addSubview(&inset);

            self.ivars().live_progress_views.borrow_mut().insert(
                spec.id.clone(),
                LiveProgressRefs {
                    bar,
                    label: prog_lbl,
                },
            );
        }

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
                CapsuleTone::PrimaryAccent,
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
            for (idx, spec) in updatable_apps {
                let h = catalog_view::card_height(active_tasks.contains_key(&spec.id));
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

            for (idx, spec) in recent_installed {
                let h = catalog_view::card_height(active_tasks.contains_key(&spec.id));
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
