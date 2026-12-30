use super::*;

impl HubWindowController {
    pub(super) fn animate_carousel_by(&self, dir: f64) {
        let Some(scroll) = self.ivars().detail_carousel_scroll.borrow().clone() else {
            return;
        };
        let clip = scroll.contentView();
        let cur = clip.bounds().origin;
        let vis_w = clip.bounds().size.width;
        let doc_w = scroll
            .documentView()
            .map(|d| d.frame().size.width)
            .unwrap_or(vis_w);
        let max_x = (doc_w - vis_w).max(0.0);
        let step = self.ivars().detail_carousel_step.get().max(260.0);
        let target_x = (cur.x + dir * step).clamp(0.0, max_x);
        if (target_x - cur.x).abs() < 1.0 {
            return;
        }
        NSAnimationContext::beginGrouping();
        let ctx = NSAnimationContext::currentContext();
        ctx.setDuration(0.28);
        ctx.setAllowsImplicitAnimation(true);
        let anim_clip = clip.animator();
        anim_clip.setBoundsOrigin(CGPoint::new(target_x, cur.y));
        NSAnimationContext::endGrouping();
    }

    pub(super) fn animate_gallery_by(&self, delta: isize) {
        let Some((app_id, cur_idx)) = self.ivars().lightbox_screenshot.borrow().clone() else {
            return;
        };
        let total = self
            .ivars()
            .catalog
            .borrow()
            .iter()
            .find(|s| s.id == app_id)
            .map(|s| s.screenshots.len().min(screenshots::MAX_SHOTS))
            .unwrap_or(0);
        if total <= 1 {
            return;
        }
        let step = self.ivars().detail_carousel_step.get().max(300.0);
        let synced_idx = self
            .ivars()
            .detail_carousel_scroll
            .borrow()
            .as_ref()
            .map(|scroll| {
                let x = scroll.contentView().bounds().origin.x;
                ((x / step).round() as isize).clamp(0, (total as isize) - 1) as usize
            })
            .unwrap_or(cur_idx);
        let next_idx = if delta < 0 {
            synced_idx.saturating_sub(1)
        } else {
            (synced_idx + 1).min(total - 1)
        };
        *self.ivars().lightbox_screenshot.borrow_mut() = Some((app_id, next_idx));

        if let Some(scroll) = self.ivars().detail_carousel_scroll.borrow().clone() {
            let clip = scroll.contentView();
            let cur = clip.bounds().origin;
            let vis_w = clip.bounds().size.width;
            let doc_w = scroll
                .documentView()
                .map(|d| d.frame().size.width)
                .unwrap_or(vis_w);
            let max_x = (doc_w - vis_w).max(0.0);
            let target_x = ((next_idx as f64) * step).clamp(0.0, max_x);
            if (target_x - cur.x).abs() < 0.5 {
                return;
            }

            NSAnimationContext::beginGrouping();
            let ctx = NSAnimationContext::currentContext();
            ctx.setDuration(0.30);
            ctx.setAllowsImplicitAnimation(true);
            clip.animator()
                .setBoundsOrigin(CGPoint::new(target_x, cur.y));
            NSAnimationContext::endGrouping();
        }
    }

    pub(super) fn build_screenshot_gallery_pane(
        &self,
        host: &MistFlippedView,
        spec: &ManagedAppSpec,
        cat_idx: usize,
        active_idx: usize,
        mtm: MainThreadMarker,
    ) {
        let tag = cat_idx as isize;
        let lang = self.ivars().lang.get();
        let target: &AnyObject = self;
        let (pane_w, win_h, _, _) = self.content_metrics();
        let local = self.ivars().local_apps.borrow().get(&spec.id).cloned();
        let remote = self.ivars().remote_apps.borrow().get(&spec.id).cloned();
        let active_task = self.ivars().active_tasks.borrow().get(&spec.id).cloned();
        let is_busy = self.ivars().busy_quick_actions.borrow().contains(&spec.id);
        let status = evaluate_app_status(local.as_ref(), remote.as_ref());

        let shots = &spec.screenshots[..spec.screenshots.len().min(screenshots::MAX_SHOTS)];
        if shots.is_empty() {
            *self.ivars().lightbox_screenshot.borrow_mut() = None;
            return;
        }
        let active_idx = active_idx.min(shots.len() - 1);

        // -------------------------------------------------------------------
        // Top Mac App Store Gallery Toolbar: (<) Back | [icon] App Name | [Get/Open]
        // -------------------------------------------------------------------
        let top_h = 58.0;

        let back_bg = MistCardView::new(
            CGRect::new(CGPoint::new(18.0, 14.0), CGSize::new(30.0, 30.0)),
            SurfaceStyle::Pill {
                r: 0.5,
                g: 0.5,
                b: 0.55,
                alpha: 0.22,
            },
            false,
            mtm,
        );
        let back_btn = make_symbol_button(
            "chevron.left",
            lang.pick("返回应用详情", "Back to App"),
            CGRect::new(CGPoint::ZERO, CGSize::new(30.0, 30.0)),
            0,
            Some(&NSColor::labelColor()),
            target,
            objc2::sel!(hubLightboxClose:),
            mtm,
        );
        back_bg.addSubview(&back_btn);
        host.addSubview(&back_bg);

        // Center: tiny 20×20 app icon + bold app name (exact Mac App Store header)
        let title_lbl = make_bold_title(&spec.name, 14.0, mtm);
        title_lbl.sizeToFit();
        let tw = title_lbl.frame().size.width.min(pane_w - 260.0);
        let center_w = 20.0 + 8.0 + tw;
        let center_x = ((pane_w - center_w) * 0.5).max(64.0);

        let mini_icon = NSImageView::initWithFrame(
            NSImageView::alloc(mtm),
            CGRect::new(CGPoint::new(center_x, 19.0), CGSize::new(20.0, 20.0)),
        );
        mini_icon.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        if let Some(img) = resolve_app_icon(&spec.id, local.as_ref().map(|l| l.path.as_path())) {
            mini_icon.setImage(Some(&img));
        }
        host.addSubview(&mini_icon);

        title_lbl.setFrame(CGRect::new(
            CGPoint::new(center_x + 28.0, 20.0),
            CGSize::new(tw + 4.0, 19.0),
        ));
        host.addSubview(&title_lbl);

        // Right: primary action capsule (or live in-button progress)
        if let Some(ref task) = active_task {
            let (frac, short_txt, can_cancel, tip) = progress_capsule_state(&task.stage, lang);
            let tone = if task.is_fresh_install {
                CapsuleTone::ProgressAccent
            } else {
                CapsuleTone::ProgressAmber
            };
            let primary_w = 78.0;
            let btn = MistCapsuleButton::new_progress(
                &short_txt,
                can_cancel.then(|| lang.pick("取消", "Cancel")),
                frac,
                CGRect::new(
                    CGPoint::new(pane_w - 18.0 - primary_w, 15.0),
                    CGSize::new(primary_w, 28.0),
                ),
                tone,
                12.0,
                tag,
                target,
                objc2::sel!(hubCancelTask:),
                mtm,
            );
            btn.set_enabled(can_cancel);
            btn.setToolTip(Some(&NSString::from_str(&tip)));
            host.addSubview(&btn);
            self.ivars().live_progress_views.borrow_mut().insert(
                spec.id.clone(),
                LiveProgressRefs {
                    button: btn,
                    detail_label: None,
                },
            );
        } else if self.ivars().install_queue.borrow().contains_app(&spec.id) {
            let primary_w = 78.0;
            let btn = make_queued_capsule(
                CGRect::new(
                    CGPoint::new(pane_w - 18.0 - primary_w, 15.0),
                    CGSize::new(primary_w, 28.0),
                ),
                local.is_none(),
                12.0,
                tag,
                target,
                lang,
                mtm,
            );
            host.addSubview(&btn);
        } else {
            let host_supported = spec.is_supported_on_host();
            let unsupported_label = local
                .is_none()
                .then(|| spec.unsupported_button_label(lang))
                .flatten();
            let (primary_title, primary_tone, primary_w, primary_enabled) =
                if let Some(ref disabled_title) = unsupported_label {
                    (
                        disabled_title.as_str(),
                        CapsuleTone::SoftNeutral,
                        if lang == Lang::Zh { 112.0 } else { 116.0 },
                        false,
                    )
                } else {
                    match status {
                        AppStatus::NotInstalled if !spec.supports_verified_direct_install() => (
                            lang.pick("官网下载", "Website"),
                            CapsuleTone::PrimaryAccent,
                            88.0,
                            !is_busy,
                        ),
                        AppStatus::NotInstalled => (
                            lang.pick("获取", "Get"),
                            CapsuleTone::PrimaryAccent,
                            72.0,
                            !is_busy,
                        ),
                        AppStatus::UpdateAvailable { .. } if host_supported => (
                            lang.pick("更新", "Update"),
                            CapsuleTone::UpdateAmber,
                            72.0,
                            !is_busy,
                        ),
                        AppStatus::Unknown
                        | AppStatus::UpToDate
                        | AppStatus::UpdateAvailable { .. } => (
                            lang.pick("打开", "Open"),
                            CapsuleTone::PrimaryAccent,
                            72.0,
                            !is_busy,
                        ),
                    }
                };
            let primary_btn = MistCapsuleButton::new(
                primary_title,
                CGRect::new(
                    CGPoint::new(pane_w - 18.0 - primary_w, 15.0),
                    CGSize::new(primary_w, 28.0),
                ),
                primary_tone,
                if unsupported_label.is_some() {
                    12.0
                } else {
                    13.0
                },
                tag,
                target,
                objc2::sel!(hubPrimaryAppAction:),
                mtm,
            );
            primary_btn.set_enabled(primary_enabled);
            if unsupported_label.is_some()
                && let Some(reason) = spec.unsupported_reason(lang)
            {
                primary_btn.setToolTip(Some(&NSString::from_str(&reason)));
            }
            host.addSubview(&primary_btn);
        }

        // -------------------------------------------------------------------
        // Full-Pane Horizontal Gallery with Prev/Next Peeking on Left & Right Edges
        // -------------------------------------------------------------------
        let stage_y = top_h + 6.0;
        let stage_h = (win_h - stage_y - 24.0).max(260.0);
        let edge_pad = 34.0;
        let slide_gap = 18.0;
        let slide_w = (pane_w - edge_pad * 2.0).max(360.0);
        let step = slide_w + slide_gap;
        self.ivars().detail_carousel_step.set(step);

        let doc_w = edge_pad * 2.0
            + (shots.len() as f64) * slide_w
            + (shots.len().saturating_sub(1) as f64) * slide_gap;

        let g_scroll = NSScrollView::initWithFrame(
            NSScrollView::alloc(mtm),
            CGRect::new(CGPoint::new(0.0, stage_y), CGSize::new(pane_w, stage_h)),
        );
        g_scroll.setDrawsBackground(false);
        g_scroll.setHasVerticalScroller(false);
        g_scroll.setHasHorizontalScroller(shots.len() > 1);
        g_scroll.setAutohidesScrollers(true);
        g_scroll.setScrollerStyle(NSScrollerStyle::Overlay);

        let g_doc = MistFlippedView::new(
            CGRect::new(CGPoint::ZERO, CGSize::new(doc_w.max(pane_w), stage_h)),
            mtm,
        );

        self.request_screenshots(spec, slide_w.max(stage_h), Some(active_idx), mtm);
        for idx in 0..shots.len() {
            let sx = edge_pad + (idx as f64) * step;
            let slide = self.screenshot_card(
                idx,
                CGRect::new(CGPoint::new(sx, 0.), CGSize::new(slide_w, stage_h)),
                true,
                mtm,
            );
            g_doc.addSubview(&slide);
        }

        g_scroll.setDocumentView(Some(&g_doc));
        // Immediately center the clicked screenshot (leaving prev/next peeking naturally on both sides!)
        let max_x = (doc_w - pane_w).max(0.0);
        let init_x = ((active_idx as f64) * step).clamp(0.0, max_x);
        g_scroll
            .contentView()
            .scrollToPoint(CGPoint::new(init_x, 0.0));
        g_scroll.reflectScrolledClipView(&g_scroll.contentView());

        *self.ivars().detail_carousel_scroll.borrow_mut() = Some(g_scroll.clone());
        self.observe_gallery(&g_scroll);
        host.addSubview(&g_scroll);

        // Clean frosted vertical ‹ / › buttons overlaid on left & right edges (exact Mac App Store!)
        if shots.len() > 1 {
            let chev_w = 28.0;
            let chev_h = 54.0;
            let chev_y = stage_y + (stage_h - chev_h) * 0.5;

            let l_bg = MistCardView::new(
                CGRect::new(CGPoint::new(12.0, chev_y), CGSize::new(chev_w, chev_h)),
                SurfaceStyle::CarouselChevron,
                false,
                mtm,
            );
            let l_btn = make_symbol_button(
                "chevron.left",
                lang.pick("上一张", "Previous"),
                CGRect::new(CGPoint::ZERO, CGSize::new(chev_w, chev_h)),
                0,
                Some(&NSColor::whiteColor()),
                target,
                objc2::sel!(hubLightboxPrev:),
                mtm,
            );
            l_bg.addSubview(&l_btn);
            host.addSubview(&l_bg);

            let r_bg = MistCardView::new(
                CGRect::new(
                    CGPoint::new(pane_w - 12.0 - chev_w, chev_y),
                    CGSize::new(chev_w, chev_h),
                ),
                SurfaceStyle::CarouselChevron,
                false,
                mtm,
            );
            let r_btn = make_symbol_button(
                "chevron.right",
                lang.pick("下一张", "Next"),
                CGRect::new(CGPoint::ZERO, CGSize::new(chev_w, chev_h)),
                0,
                Some(&NSColor::whiteColor()),
                target,
                objc2::sel!(hubLightboxNext:),
                mtm,
            );
            r_bg.addSubview(&r_btn);
            host.addSubview(&r_bg);
        }
    }

    pub(super) fn build_app_detail_pane(
        &self,
        host: &MistFlippedView,
        app_id: &str,
        mtm: MainThreadMarker,
    ) {
        let Some((cat_idx, spec)) = self
            .ivars()
            .catalog
            .borrow()
            .iter()
            .enumerate()
            .find(|(_, s)| s.id == app_id)
            .map(|(i, s)| (i, s.clone()))
        else {
            return;
        };

        // If a screenshot is zoomed, transition cleanly to the Mac App Store Full-Pane Gallery Page!
        if let Some((ref lb_id, lb_idx)) = self.ivars().lightbox_screenshot.borrow().clone()
            && lb_id == &spec.id
            && !spec.screenshots.is_empty()
        {
            self.build_screenshot_gallery_pane(host, &spec, cat_idx, lb_idx, mtm);
            return;
        }

        let tag = cat_idx as isize;
        let lang = self.ivars().lang.get();
        let target: &AnyObject = self;
        let (pane_w, win_h, pad_x, card_w) = self.content_metrics();
        let local = self.ivars().local_apps.borrow().get(&spec.id).cloned();
        let remote = self.ivars().remote_apps.borrow().get(&spec.id).cloned();
        let active_task = self.ivars().active_tasks.borrow().get(&spec.id).cloned();
        let is_busy = self.ivars().busy_quick_actions.borrow().contains(&spec.id);
        let status = evaluate_app_status(local.as_ref(), remote.as_ref());

        // Clean borderless Mac App Store back button at top-left
        let back_btn = NSButton::initWithFrame(
            NSButton::alloc(mtm),
            CGRect::new(CGPoint::new(pad_x - 4.0, 20.0), CGSize::new(96.0, 26.0)),
        );
        back_btn.setBordered(false);
        back_btn.setTitle(&NSString::from_str(lang.pick("‹ 返回", "‹ Back")));
        back_btn.setFont(Some(&NSFont::systemFontOfSize_weight(13.5, unsafe {
            objc2_app_kit::NSFontWeightMedium
        })));
        back_btn.setAlignment(NSTextAlignment::Left);
        back_btn.setContentTintColor(Some(&NSColor::controlAccentColor()));
        unsafe {
            back_btn.setTarget(Some(target));
            back_btn.setAction(Some(objc2::sel!(hubCloseAppDetail:)));
        }
        host.addSubview(&back_btn);

        let scroll_y = 52.0;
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
        let mut y = 6.0;

        // -------------------------------------------------------------------
        // 1. Clean Apple App Store Header directly on canvas (no boxy card!)
        // -------------------------------------------------------------------
        let icon_sz = 96.0;
        let icon_v = NSImageView::initWithFrame(
            NSImageView::alloc(mtm),
            CGRect::new(CGPoint::new(pad_x, y), CGSize::new(icon_sz, icon_sz)),
        );
        icon_v.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        if let Some(img) = resolve_app_icon(&spec.id, local.as_ref().map(|l| l.path.as_path())) {
            icon_v.setImage(Some(&img));
        } else if let Some(sym) = sf_symbol("app.fill", 48.0, false) {
            icon_v.setImage(Some(&sym));
        }
        doc.addSubview(&icon_v);

        let text_x = pad_x + icon_sz + 20.0;
        let text_w = (card_w - icon_sz - 20.0).max(240.0);

        let name_lbl = make_bold_title(&spec.name, 22.0, mtm);
        name_lbl.sizeToFit();
        let name_w = name_lbl.frame().size.width.ceil().min(text_w - 86.0);
        name_lbl.setFrame(CGRect::new(
            CGPoint::new(text_x, y),
            CGSize::new(name_w + 4.0, 26.0),
        ));
        doc.addSubview(&name_lbl);

        // Clean Official / Community origin pill right beside the app title
        let is_official = matches!(spec.trust_tier, AppTrustTier::Official);
        let origin_color = if is_official {
            NSColor::controlAccentColor()
        } else {
            NSColor::secondaryLabelColor()
        };
        let (origin_pill, _) = make_pill(
            spec.trust_tier.badge_label(lang),
            if is_official {
                SurfaceStyle::Pill {
                    r: 0.0,
                    g: 0.478,
                    b: 1.0,
                    alpha: 0.14,
                }
            } else {
                SurfaceStyle::Pill {
                    r: 0.5,
                    g: 0.5,
                    b: 0.55,
                    alpha: 0.14,
                }
            },
            &origin_color,
            CGPoint::new(text_x + name_w + 10.0, y + 4.0),
            mtm,
        );
        doc.addSubview(&origin_pill);

        // Mac App Store clickable developer attribution directly under title
        let author_name = if spec.author.trim().is_empty() {
            spec.trust_tier.badge_label(lang)
        } else {
            spec.author.trim()
        };
        let author_text = format!("{author_name} ↗");
        let author_lbl = make_colored_label(
            &author_text,
            12.0,
            true,
            &NSColor::controlAccentColor(),
            mtm,
        );
        author_lbl.sizeToFit();
        let aw = author_lbl.frame().size.width.ceil().min(text_w);
        author_lbl.setFrame(CGRect::new(
            CGPoint::new(text_x, y + 27.0),
            CGSize::new(aw + 2.0, 16.0),
        ));
        doc.addSubview(&author_lbl);

        let author_hit = make_transparent_hit_button(
            CGRect::new(CGPoint::new(text_x, y + 26.0), CGSize::new(aw + 4.0, 18.0)),
            tag,
            mtm,
        );
        author_hit.setToolTip(Some(&NSString::from_str(&spec.author_url())));
        unsafe {
            author_hit.setTarget(Some(target));
            author_hit.setAction(Some(objc2::sel!(hubOpenAppAuthor:)));
        }
        doc.addSubview(&author_hit);

        let tagline = make_colored_label(
            lang.pick(&spec.tagline_zh, &spec.tagline_en),
            13.0,
            false,
            &NSColor::secondaryLabelColor(),
            mtm,
        );
        tagline.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        tagline.setFrame(CGRect::new(
            CGPoint::new(text_x, y + 45.0),
            CGSize::new(text_w, 18.0),
        ));
        doc.addSubview(&tagline);

        // Action row flush with the 96×96 icon bottom (y + 68 + 28 = y + 96)
        let act_y = y + 68.0;
        if let Some(ref task) = active_task {
            let (frac, short_txt, can_cancel, tip) = progress_capsule_state(&task.stage, lang);
            let tone = if task.is_fresh_install {
                CapsuleTone::ProgressAccent
            } else {
                CapsuleTone::ProgressAmber
            };
            let btn_w = 88.0;
            let btn = MistCapsuleButton::new_progress(
                &short_txt,
                can_cancel.then(|| lang.pick("取消", "Cancel")),
                frac,
                CGRect::new(CGPoint::new(text_x, act_y), CGSize::new(btn_w, 28.0)),
                tone,
                12.0,
                tag,
                target,
                objc2::sel!(hubCancelTask:),
                mtm,
            );
            btn.set_enabled(can_cancel);
            btn.setToolTip(Some(&NSString::from_str(&tip)));
            doc.addSubview(&btn);

            let lbl_x = text_x + btn_w + 12.0;
            let lbl_w = (pad_x + card_w - lbl_x).max(160.0);
            let p_lbl = make_colored_label(
                &stage_label(&task.stage, lang),
                12.0,
                false,
                &NSColor::secondaryLabelColor(),
                mtm,
            );
            p_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            p_lbl.setFrame(CGRect::new(
                CGPoint::new(lbl_x, act_y + 6.0),
                CGSize::new(lbl_w, 16.0),
            ));
            p_lbl.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
            doc.addSubview(&p_lbl);
            self.ivars().live_progress_views.borrow_mut().insert(
                spec.id.clone(),
                LiveProgressRefs {
                    button: btn,
                    detail_label: Some(p_lbl),
                },
            );
        } else if self.ivars().install_queue.borrow().contains_app(&spec.id) {
            let btn_w = 88.0;
            let btn = make_queued_capsule(
                CGRect::new(CGPoint::new(text_x, act_y), CGSize::new(btn_w, 28.0)),
                local.is_none(),
                12.0,
                tag,
                target,
                lang,
                mtm,
            );
            doc.addSubview(&btn);

            let lbl_x = text_x + btn_w + 12.0;
            let lbl_w = (pad_x + card_w - lbl_x).max(160.0);
            let q_lbl = make_colored_label(
                lang.pick(
                    "已加入更新队列，等待前序任务完成…",
                    "Queued for update, waiting for previous task…",
                ),
                12.0,
                false,
                &NSColor::secondaryLabelColor(),
                mtm,
            );
            q_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            q_lbl.setFrame(CGRect::new(
                CGPoint::new(lbl_x, act_y + 6.0),
                CGSize::new(lbl_w, 16.0),
            ));
            q_lbl.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
            doc.addSubview(&q_lbl);
        } else {
            let is_quarantined = local.as_ref().is_some_and(|l| l.has_quarantine);
            let host_supported = spec.is_supported_on_host();
            let unsupported_reason = spec.unsupported_reason(lang);
            let unsupported_label = local
                .is_none()
                .then(|| spec.unsupported_button_label(lang))
                .flatten();
            let primary_w = if let Some(ref disabled_title) = unsupported_label {
                let w: f64 = if lang == Lang::Zh { 114.0 } else { 118.0 };
                let primary_frame = CGRect::new(CGPoint::new(text_x, act_y), CGSize::new(w, 28.0));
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
                if let Some(ref reason) = unsupported_reason {
                    btn.setToolTip(Some(&NSString::from_str(reason)));
                }
                doc.addSubview(&btn);
                w
            } else {
                let (primary_title, tone, w) = match status {
                    AppStatus::NotInstalled if !spec.supports_verified_direct_install() => (
                        lang.pick("官网下载", "Website"),
                        CapsuleTone::PrimaryAccent,
                        92.0,
                    ),
                    AppStatus::NotInstalled => {
                        (lang.pick("获取", "Get"), CapsuleTone::PrimaryAccent, 76.0)
                    }
                    AppStatus::UpdateAvailable { .. } if host_supported => {
                        (lang.pick("更新", "Update"), CapsuleTone::UpdateAmber, 76.0)
                    }
                    AppStatus::Unknown
                    | AppStatus::UpToDate
                    | AppStatus::UpdateAvailable { .. }
                        if is_quarantined =>
                    {
                        (
                            lang.pick("授权并打开", "Authorize & Open"),
                            CapsuleTone::PrimaryAccent,
                            if lang == Lang::Zh { 102.0 } else { 134.0 },
                        )
                    }
                    AppStatus::Unknown
                    | AppStatus::UpToDate
                    | AppStatus::UpdateAvailable { .. } => {
                        (lang.pick("打开", "Open"), CapsuleTone::PrimaryAccent, 76.0)
                    }
                };
                let primary_frame = CGRect::new(CGPoint::new(text_x, act_y), CGSize::new(w, 28.0));
                let install_key = format!("install_done:{}", spec.id);
                self.mount_three_state_capsule(
                    &doc,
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
                w
            };

            let more_x = text_x + primary_w + 10.0;
            let more_btn = make_symbol_button(
                "ellipsis.circle",
                lang.pick("更多操作", "More actions"),
                CGRect::new(CGPoint::new(more_x, act_y + 1.0), CGSize::new(26.0, 26.0)),
                tag,
                None,
                target,
                objc2::sel!(hubOpenAppMenu:),
                mtm,
            );
            more_btn.setEnabled(!is_busy);
            doc.addSubview(&more_btn);

            let mut meta_x = more_x + 34.0;
            if let Some(ref reason) = unsupported_reason {
                let (u_pill, u_w) = make_pill(
                    reason,
                    SurfaceStyle::Pill {
                        r: 0.94,
                        g: 0.48,
                        b: 0.08,
                        alpha: 0.16,
                    },
                    &NSColor::systemOrangeColor(),
                    CGPoint::new(meta_x, act_y + 4.0),
                    mtm,
                );
                doc.addSubview(&u_pill);
                meta_x += u_w + 10.0;
            } else if is_quarantined {
                let (q_pill, q_w) = make_pill(
                    lang.pick("需首次一键授权", "Needs Authorization"),
                    SurfaceStyle::Pill {
                        r: 0.94,
                        g: 0.48,
                        b: 0.08,
                        alpha: 0.16,
                    },
                    &NSColor::systemOrangeColor(),
                    CGPoint::new(meta_x, act_y + 4.0),
                    mtm,
                );
                doc.addSubview(&q_pill);
                meta_x += q_w + 10.0;
            }

            let trust_w = pad_x + card_w - meta_x;
            if trust_w >= 88.0 {
                let stack_hint = if spec.rust_stack.trim().is_empty() {
                    spec.license.clone()
                } else {
                    format!("{} · {}", spec.license, spec.rust_stack)
                };
                let trust_lbl = make_colored_label(
                    &stack_hint,
                    11.5,
                    false,
                    &NSColor::tertiaryLabelColor(),
                    mtm,
                );
                trust_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
                trust_lbl.setFrame(CGRect::new(
                    CGPoint::new(meta_x, act_y + 6.0),
                    CGSize::new(trust_w, 16.0),
                ));
                doc.addSubview(&trust_lbl);
            }
        }

        y += icon_sz + 18.0;

        // -------------------------------------------------------------------
        // 2. Hairline-Framed 5-Column Apple App Store Spec Bar (directly on canvas)
        // -------------------------------------------------------------------
        let top_line = MistCardView::new(
            CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, 1.0)),
            SurfaceStyle::Hairline,
            false,
            mtm,
        );
        doc.addSubview(&top_line);
        y += 12.0;

        let latest_ver = remote
            .as_ref()
            .map(|r| r.version.as_str())
            .unwrap_or(&spec.fallback_version);
        let size_str = remote
            .as_ref()
            .and_then(|r| r.size_bytes)
            .map(format_file_size)
            .unwrap_or_else(|| spec.fallback_size_label.clone());
        let arch_display = spec.arch_display_label(lang);
        let arch_sub = if spec.is_supported_on_host() {
            lang.pick("适配本机", "Matches Mac")
        } else {
            lang.pick("不适配本机", "Incompatible")
        };
        let (heat_val, heat_sub) = if let Some(d) = remote
            .as_ref()
            .and_then(|r| r.downloads)
            .or(spec.github_downloads)
            .filter(|&d| d > 0)
        {
            (
                format_downloads_compact(d, lang),
                lang.pick("累计下载", "Installs"),
            )
        } else if let Some(s) = spec.github_stars.filter(|&s| s > 0) {
            (format!("★ {s}"), "GitHub Stars")
        } else {
            ("—".to_string(), lang.pick("累计下载", "Installs"))
        };
        let ver_sub = spec
            .release_date_ymd()
            .map(|d| match lang {
                Lang::Zh => format!("{d} 更新"),
                Lang::En => format!("Updated {d}"),
            })
            .unwrap_or_else(|| lang.pick("当前最新", "Latest").to_string());
        let cols = [
            (
                lang.pick("版本", "VERSION"),
                format!("v{latest_ver}"),
                ver_sub.as_str(),
            ),
            (
                lang.pick("系统要求", "MACOS"),
                format!("{}+", spec.min_macos),
                "macOS",
            ),
            (lang.pick("架构", "ARCH"), arch_display, arch_sub),
            (lang.pick("热度", "DOWNLOADS"), heat_val, heat_sub),
            (
                lang.pick("体积", "SIZE"),
                size_str,
                if matches!(spec.trust_tier, AppTrustTier::Official) {
                    lang.pick("纯 Rust 原生", "Pure Rust")
                } else {
                    lang.pick("Rust 驱动", "Rust Core")
                },
            ),
        ];
        let spec_bar_h = 54.0;
        let col_w = card_w / (cols.len() as f64);
        for (i, (k, v, sub)) in cols.iter().enumerate() {
            let cx = pad_x + col_w * (i as f64);
            if i > 0 {
                let div = MistCardView::new(
                    CGRect::new(
                        CGPoint::new(cx, y + 6.0),
                        CGSize::new(1.0, spec_bar_h - 12.0),
                    ),
                    SurfaceStyle::Hairline,
                    false,
                    mtm,
                );
                doc.addSubview(&div);
            }
            let kl = make_colored_label(k, 10.0, true, &NSColor::tertiaryLabelColor(), mtm);
            kl.setAlignment(NSTextAlignment::Center);
            kl.setFrame(CGRect::new(
                CGPoint::new(cx + 4.0, y),
                CGSize::new(col_w - 8.0, 14.0),
            ));
            doc.addSubview(&kl);

            let vl = make_bold_title(v, 16.5, mtm);
            vl.setAlignment(NSTextAlignment::Center);
            vl.setFrame(CGRect::new(
                CGPoint::new(cx + 4.0, y + 17.0),
                CGSize::new(col_w - 8.0, 21.0),
            ));
            doc.addSubview(&vl);

            let sl = make_colored_label(sub, 10.5, false, &NSColor::tertiaryLabelColor(), mtm);
            sl.setAlignment(NSTextAlignment::Center);
            sl.setFrame(CGRect::new(
                CGPoint::new(cx + 4.0, y + 39.0),
                CGSize::new(col_w - 8.0, 14.0),
            ));
            doc.addSubview(&sl);
        }
        y += spec_bar_h + 12.0;

        let bot_line = MistCardView::new(
            CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, 1.0)),
            SurfaceStyle::Hairline,
            false,
            mtm,
        );
        doc.addSubview(&bot_line);
        y += 20.0;

        // -------------------------------------------------------------------
        // 3. Edge-to-Edge Mac App Store Horizontal Screenshot Carousel (max 5)
        // -------------------------------------------------------------------
        let shots = &spec.screenshots[..spec.screenshots.len().min(screenshots::MAX_SHOTS)];
        if shots.is_empty() {
            self.ivars().screenshots.borrow_mut().clear();
        } else {
            let tile_w = ((card_w - 20.0) * 0.56).clamp(340.0, 440.0).round();
            let tile_h = (tile_w * 0.625).round();
            let gap = 14.0;
            self.ivars().detail_carousel_step.set(tile_w + gap);

            let content_w =
                (shots.len() as f64) * tile_w + (shots.len().saturating_sub(1) as f64) * gap;
            let needs_h_scroll = content_w > card_w + 1.0;

            let carousel_wrap = MistFlippedView::new(
                CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, tile_h)),
                mtm,
            );

            let h_scroll = NSScrollView::initWithFrame(
                NSScrollView::alloc(mtm),
                CGRect::new(CGPoint::ZERO, CGSize::new(card_w, tile_h)),
            );
            h_scroll.setDrawsBackground(false);
            h_scroll.setHasVerticalScroller(false);
            h_scroll.setHasHorizontalScroller(needs_h_scroll);
            h_scroll.setAutohidesScrollers(true);
            h_scroll.setScrollerStyle(NSScrollerStyle::Overlay);

            let h_doc = MistFlippedView::new(
                CGRect::new(CGPoint::ZERO, CGSize::new(content_w.max(card_w), tile_h)),
                mtm,
            );

            self.request_screenshots(&spec, tile_w, None, mtm);
            for idx in 0..shots.len() {
                let tx = (idx as f64) * (tile_w + gap);
                let tile = self.screenshot_card(
                    idx,
                    CGRect::new(CGPoint::new(tx, 0.), CGSize::new(tile_w, tile_h)),
                    false,
                    mtm,
                );
                let shot_tag = (tag << 16) | (idx as isize);
                let hit = make_transparent_hit_button(
                    CGRect::new(CGPoint::ZERO, CGSize::new(tile_w, tile_h)),
                    shot_tag,
                    mtm,
                );
                unsafe {
                    hit.setTarget(Some(target));
                    hit.setAction(Some(objc2::sel!(hubOpenScreenshot:)));
                }
                tile.addSubview(&hit);
                h_doc.addSubview(&tile);
            }

            h_scroll.setDocumentView(Some(&h_doc));
            *self.ivars().detail_carousel_scroll.borrow_mut() = Some(h_scroll.clone());
            carousel_wrap.addSubview(&h_scroll);

            // Frosted vertical chevron buttons on left/right edges (just like Mac App Store!)
            if needs_h_scroll {
                let chev_w = 28.0;
                let chev_h = 54.0;
                let chev_y = (tile_h - chev_h) * 0.5;

                let left_bg = MistCardView::new(
                    CGRect::new(CGPoint::new(8.0, chev_y), CGSize::new(chev_w, chev_h)),
                    SurfaceStyle::CarouselChevron,
                    false,
                    mtm,
                );
                let left_btn = make_symbol_button(
                    "chevron.left",
                    lang.pick("上一张", "Previous"),
                    CGRect::new(CGPoint::ZERO, CGSize::new(chev_w, chev_h)),
                    0,
                    Some(&NSColor::whiteColor()),
                    target,
                    objc2::sel!(hubCarouselPrev:),
                    mtm,
                );
                left_bg.addSubview(&left_btn);
                carousel_wrap.addSubview(&left_bg);

                let right_bg = MistCardView::new(
                    CGRect::new(
                        CGPoint::new(card_w - chev_w - 8.0, chev_y),
                        CGSize::new(chev_w, chev_h),
                    ),
                    SurfaceStyle::CarouselChevron,
                    false,
                    mtm,
                );
                let right_btn = make_symbol_button(
                    "chevron.right",
                    lang.pick("下一张", "Next"),
                    CGRect::new(CGPoint::ZERO, CGSize::new(chev_w, chev_h)),
                    0,
                    Some(&NSColor::whiteColor()),
                    target,
                    objc2::sel!(hubCarouselNext:),
                    mtm,
                );
                right_bg.addSubview(&right_btn);
                carousel_wrap.addSubview(&right_bg);
            }

            doc.addSubview(&carousel_wrap);
            y += tile_h + 12.0;

            // Quiet "Mac" platform caption row below carousel (matching Mac App Store)
            let mac_iv = NSImageView::initWithFrame(
                NSImageView::alloc(mtm),
                CGRect::new(CGPoint::new(pad_x, y + 1.0), CGSize::new(15.0, 14.0)),
            );
            if let Some(sym) = sf_symbol("laptopcomputer", 12.0, false) {
                mac_iv.setImage(Some(&sym));
                mac_iv.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
            }
            doc.addSubview(&mac_iv);

            let mac_lbl = make_colored_label(
                &format!(
                    "Mac · {} ({})",
                    lang.pick(&spec.residency_zh, &spec.residency_en),
                    spec.rust_stack
                ),
                11.5,
                false,
                &NSColor::secondaryLabelColor(),
                mtm,
            );
            mac_lbl.setFrame(CGRect::new(
                CGPoint::new(pad_x + 21.0, y),
                CGSize::new(card_w - 21.0, 16.0),
            ));
            doc.addSubview(&mac_lbl);
            y += 28.0;
        }

        // -------------------------------------------------------------------
        // 4. Clean Full-Width Description & Single-Row Horizontal Quick Links
        // -------------------------------------------------------------------
        let desc_div = MistCardView::new(
            CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, 1.0)),
            SurfaceStyle::Hairline,
            false,
            mtm,
        );
        doc.addSubview(&desc_div);
        y += 20.0;

        let summary_text = lang.pick(&spec.summary_zh, &spec.summary_en);
        let sum_lbl = make_wrapped_label(
            summary_text,
            13.5,
            false,
            CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, 200.0)),
            mtm,
        );
        let sum_h = sum_lbl
            .sizeThatFits(CGSize::new(card_w, 240.0))
            .height
            .ceil()
            .max(20.0);
        sum_lbl.setFrame(CGRect::new(
            CGPoint::new(pad_x, y),
            CGSize::new(card_w, sum_h),
        ));
        doc.addSubview(&sum_lbl);

        let highlight_text = format!(
            "{}  ·  {}  ·  {}",
            lang.pick(&spec.residency_zh, &spec.residency_en),
            spec.trust_tier.badge_label(lang),
            spec.license,
        );
        let hi_y = y + sum_h + 10.0;

        let quick_links = [
            (
                lang.pick("访问官网", "Website"),
                "safari",
                objc2::sel!(hubOpenAppWebsiteBtn:),
            ),
            (
                lang.pick("开源仓库", "GitHub"),
                "chevron.left.forwardslash.chevron.right",
                objc2::sel!(hubOpenAppRepo:),
            ),
            (
                lang.pick("问题反馈", "Support"),
                "questionmark.circle",
                objc2::sel!(hubOpenAppIssues:),
            ),
        ];
        let link_gap = 18.0;
        let mut link_btns = Vec::with_capacity(quick_links.len());
        let mut links_total_w = 0.0;
        for (i, (title, sym, sel)) in quick_links.iter().enumerate() {
            let btn = make_inline_row_button(
                title,
                sym,
                true,
                CGRect::new(CGPoint::ZERO, CGSize::new(120.0, 20.0)),
                target,
                *sel,
                mtm,
            );
            btn.setTag(tag);
            btn.sizeToFit();
            let bw = btn.frame().size.width.ceil() + 4.0;
            if i > 0 {
                links_total_w += link_gap;
            }
            links_total_w += bw;
            link_btns.push((btn, bw));
        }

        let hi_probe = make_colored_label(
            &highlight_text,
            12.0,
            false,
            &NSColor::secondaryLabelColor(),
            mtm,
        );
        hi_probe.sizeToFit();
        let hi_natural_w = hi_probe.frame().size.width.ceil();

        if hi_natural_w + 24.0 + links_total_w <= card_w {
            // Same horizontal row: highlight on left, links lined up cleanly on right
            hi_probe.setFrame(CGRect::new(
                CGPoint::new(pad_x, hi_y + 1.0),
                CGSize::new(hi_natural_w + 4.0, 18.0),
            ));
            doc.addSubview(&hi_probe);

            let mut lx = pad_x + card_w - links_total_w;
            for (btn, bw) in link_btns {
                btn.setFrame(CGRect::new(CGPoint::new(lx, hi_y), CGSize::new(bw, 20.0)));
                doc.addSubview(&btn);
                lx += bw + link_gap;
            }
            y = hi_y + 22.0 + 20.0;
        } else {
            // Narrow window fallback: highlight full-width, links on one clean row below
            let hi_lbl = make_wrapped_label(
                &highlight_text,
                12.0,
                true,
                CGRect::new(CGPoint::new(pad_x, hi_y), CGSize::new(card_w, 60.0)),
                mtm,
            );
            let hi_h = hi_lbl
                .sizeThatFits(CGSize::new(card_w, 80.0))
                .height
                .ceil()
                .max(18.0);
            hi_lbl.setFrame(CGRect::new(
                CGPoint::new(pad_x, hi_y),
                CGSize::new(card_w, hi_h),
            ));
            doc.addSubview(&hi_lbl);

            let links_y = hi_y + hi_h + 10.0;
            let mut lx = pad_x;
            for (btn, bw) in link_btns {
                btn.setFrame(CGRect::new(
                    CGPoint::new(lx, links_y),
                    CGSize::new(bw, 20.0),
                ));
                doc.addSubview(&btn);
                lx += bw + link_gap;
            }
            y = links_y + 22.0 + 20.0;
        }

        // -------------------------------------------------------------------
        // 5. Mac App Store "Information" 2-Column Structured Spec Table
        // -------------------------------------------------------------------
        let info_div = MistCardView::new(
            CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, 1.0)),
            SurfaceStyle::Hairline,
            false,
            mtm,
        );
        doc.addSubview(&info_div);
        y += 18.0;

        let info_title = make_bold_title(lang.pick("信息", "Information"), 17.0, mtm);
        info_title.setFrame(CGRect::new(
            CGPoint::new(pad_x, y),
            CGSize::new(card_w, 22.0),
        ));
        doc.addSubview(&info_title);
        y += 30.0;

        let info_gutter = 36.0;
        let info_col_w = ((card_w - info_gutter) * 0.5).max(200.0);
        let info_row_h = 34.0;
        let left_info_rows = [
            (lang.pick("开发者", "Developer"), spec.author.as_str()),
            (
                lang.pick("收录来源", "Source"),
                spec.trust_tier.badge_label(lang),
            ),
            ("Bundle ID", spec.bundle_id.as_str()),
            (lang.pick("技术栈", "Tech Stack"), spec.rust_stack.as_str()),
            (lang.pick("开源协议", "License"), spec.license.as_str()),
        ];
        let updated_str = spec
            .release_date_detail_label(lang)
            .unwrap_or_else(|| "—".to_string());
        let right_info_rows = [
            (lang.pick("分类", "Category"), spec.category.title(lang)),
            (
                lang.pick("应用包名", "Bundle"),
                spec.app_bundle_name.as_str(),
            ),
            (
                lang.pick("运行方式", "Residency"),
                lang.pick(&spec.residency_zh, &spec.residency_en),
            ),
            (lang.pick("更新时间", "Updated"), updated_str.as_str()),
        ];

        for (i, (k, v)) in left_info_rows.iter().enumerate() {
            let ry = y + (i as f64) * info_row_h;
            let kl = make_colored_label(k, 12.0, false, &NSColor::secondaryLabelColor(), mtm);
            kl.setFrame(CGRect::new(
                CGPoint::new(pad_x, ry + 8.0),
                CGSize::new(82.0, 17.0),
            ));
            doc.addSubview(&kl);

            let vl = make_colored_label(v, 12.0, false, &NSColor::labelColor(), mtm);
            vl.setAlignment(NSTextAlignment::Right);
            vl.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
            vl.setFrame(CGRect::new(
                CGPoint::new(pad_x + 86.0, ry + 8.0),
                CGSize::new((info_col_w - 86.0).max(80.0), 17.0),
            ));
            doc.addSubview(&vl);

            if i + 1 < left_info_rows.len() {
                let row_line = MistCardView::new(
                    CGRect::new(
                        CGPoint::new(pad_x, ry + info_row_h - 1.0),
                        CGSize::new(info_col_w, 1.0),
                    ),
                    SurfaceStyle::Hairline,
                    false,
                    mtm,
                );
                doc.addSubview(&row_line);
            }
        }

        let right_col_x = pad_x + info_col_w + info_gutter;
        for (i, (k, v)) in right_info_rows.iter().enumerate() {
            let ry = y + (i as f64) * info_row_h;
            let kl = make_colored_label(k, 12.0, false, &NSColor::secondaryLabelColor(), mtm);
            kl.setFrame(CGRect::new(
                CGPoint::new(right_col_x, ry + 8.0),
                CGSize::new(82.0, 17.0),
            ));
            doc.addSubview(&kl);

            let vl = make_colored_label(v, 12.0, false, &NSColor::labelColor(), mtm);
            vl.setAlignment(NSTextAlignment::Right);
            vl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            vl.setFrame(CGRect::new(
                CGPoint::new(right_col_x + 86.0, ry + 8.0),
                CGSize::new((info_col_w - 86.0).max(80.0), 17.0),
            ));
            doc.addSubview(&vl);

            let row_line = MistCardView::new(
                CGRect::new(
                    CGPoint::new(right_col_x, ry + info_row_h - 1.0),
                    CGSize::new(info_col_w, 1.0),
                ),
                SurfaceStyle::Hairline,
                false,
                mtm,
            );
            doc.addSubview(&row_line);
        }

        // Final row on right column: clickable Release Notes link
        let notes_ry = y + (right_info_rows.len() as f64) * info_row_h;
        let notes_k = make_colored_label(
            lang.pick("更新日志", "Release Notes"),
            12.0,
            false,
            &NSColor::secondaryLabelColor(),
            mtm,
        );
        notes_k.setFrame(CGRect::new(
            CGPoint::new(right_col_x, notes_ry + 8.0),
            CGSize::new(88.0, 17.0),
        ));
        doc.addSubview(&notes_k);

        let notes_btn = make_inline_row_button(
            &format!("v{latest_ver}"),
            "arrow.up.right",
            true,
            CGRect::new(
                CGPoint::new(right_col_x + 92.0, notes_ry + 6.0),
                CGSize::new((info_col_w - 92.0).max(80.0), 21.0),
            ),
            target,
            objc2::sel!(hubOpenAppNotesBtn:),
            mtm,
        );
        notes_btn.setTag(tag);
        doc.addSubview(&notes_btn);

        let total_info_rows = left_info_rows.len().max(right_info_rows.len() + 1);
        y += (total_info_rows as f64) * info_row_h + 22.0;

        // -------------------------------------------------------------------
        // 6. Audited Helper Scripts (100% Registry-Driven, SHA-256 Pinned)
        // -------------------------------------------------------------------
        if !spec.audited_scripts.is_empty() {
            let sc_div = MistCardView::new(
                CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, 1.0)),
                SurfaceStyle::Hairline,
                false,
                mtm,
            );
            doc.addSubview(&sc_div);
            y += 18.0;

            let sec_sc = make_bold_title(
                lang.pick("已审核辅助脚本", "Audited Helper Scripts"),
                17.0,
                mtm,
            );
            sec_sc.setFrame(CGRect::new(
                CGPoint::new(pad_x, y),
                CGSize::new(card_w, 22.0),
            ));
            doc.addSubview(&sec_sc);
            y += 28.0;

            let row_h = 60.0;
            let sc_h = row_h * (spec.audited_scripts.len() as f64);
            let sc_card = MistCardView::new(
                CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, sc_h)),
                SurfaceStyle::ElevatedCard,
                false,
                mtm,
            );
            for (s_idx, script) in spec.audited_scripts.iter().enumerate() {
                let ry = row_h * (s_idx as f64);
                if s_idx > 0 {
                    let div = MistCardView::new(
                        CGRect::new(CGPoint::new(18.0, ry), CGSize::new(card_w - 36.0, 1.0)),
                        SurfaceStyle::Hairline,
                        false,
                        mtm,
                    );
                    sc_card.addSubview(&div);
                }

                let sha_short = &script.sha256[..10.min(script.sha256.len())];
                let t_str = format!("{}  ·  sha256:{sha_short}…", script.title(lang));
                let tl = make_bold_title(&t_str, 13.0, mtm);
                tl.setFrame(CGRect::new(
                    CGPoint::new(18.0, ry + 10.0),
                    CGSize::new(card_w - 130.0, 18.0),
                ));
                sc_card.addSubview(&tl);

                let dl = make_colored_label(
                    script.description(lang),
                    11.5,
                    false,
                    &NSColor::secondaryLabelColor(),
                    mtm,
                );
                dl.setFrame(CGRect::new(
                    CGPoint::new(18.0, ry + 31.0),
                    CGSize::new(card_w - 130.0, 16.0),
                ));
                sc_card.addSubview(&dl);

                let run_w = 78.0;
                let encoded_tag = (tag << 16) | (s_idx as isize);
                let run_btn = MistCapsuleButton::new(
                    lang.pick("运行…", "Run…"),
                    CGRect::new(
                        CGPoint::new(card_w - 18.0 - run_w, ry + 16.0),
                        CGSize::new(run_w, 28.0),
                    ),
                    CapsuleTone::SoftNeutral,
                    12.0,
                    encoded_tag,
                    target,
                    objc2::sel!(hubRunDetailAuditedScript:),
                    mtm,
                );
                run_btn.set_enabled(local.is_some() && !is_busy);
                sc_card.addSubview(&run_btn);
            }
            doc.addSubview(&sc_card);
            y += sc_h + 10.0;

            let sc_foot_text = lang.pick(
                "所有脚本均托管于 MistRipple/misthub-registry 公开仓库并经审核锁定 SHA-256；点击「运行…」前会先完整展示源码与风险警告。",
                "All scripts live in MistRipple/misthub-registry with pinned SHA-256; full source and a security warning are always shown before running.",
            );
            let sc_foot = make_wrapped_label(
                sc_foot_text,
                11.5,
                true,
                CGRect::new(
                    CGPoint::new(pad_x + 2.0, y),
                    CGSize::new(card_w - 4.0, 44.0),
                ),
                mtm,
            );
            let sc_foot_h = sc_foot
                .sizeThatFits(CGSize::new(card_w - 4.0, 60.0))
                .height
                .ceil()
                .max(16.0);
            sc_foot.setFrame(CGRect::new(
                CGPoint::new(pad_x + 2.0, y),
                CGSize::new(card_w - 4.0, sc_foot_h),
            ));
            doc.addSubview(&sc_foot);
            y += sc_foot_h + 8.0;
        }

        self.finalize_scroll_pane(&scroll, &doc, pane_w, scroll_h, y + 24.0);
        host.addSubview(&scroll);
    }
}
