use super::*;

impl HubWindowController {
    pub(super) fn build_settings_pane(&self, host: &MistFlippedView, mtm: MainThreadMarker) {
        let lang = self.ivars().lang.get();
        let target: &AnyObject = self;
        let (pane_w, win_h, pad_x, card_w) = self.content_metrics();
        let (ver, build, _) = current_bundle_info(env!("CARGO_PKG_VERSION"));

        let title = make_bold_title(lang.pick("设置与关于", "Settings"), 24.0, mtm);
        title.setFrame(CGRect::new(
            CGPoint::new(pad_x, 22.0),
            CGSize::new(300.0, 30.0),
        ));
        host.addSubview(&title);

        let hdr_sep = MistCardView::new(
            CGRect::new(CGPoint::new(0.0, 65.5), CGSize::new(pane_w, 0.5)),
            SurfaceStyle::Hairline,
            false,
            mtm,
        );
        host.addSubview(&hdr_sep);

        let scroll_y = 66.0;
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
        let mut y = 20.0;

        // -------------------------------------------------------------------
        // Section 1: General & Registry Source
        // -------------------------------------------------------------------
        let sec1 = make_colored_label(
            lang.pick("常规偏好", "GENERAL"),
            11.5,
            true,
            &NSColor::secondaryLabelColor(),
            mtm,
        );
        sec1.setFrame(CGRect::new(
            CGPoint::new(pad_x + 4.0, y),
            CGSize::new(260.0, 16.0),
        ));
        doc.addSubview(&sec1);
        y += 22.0;

        let card1 = MistCardView::new(
            CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, 124.0)),
            SurfaceStyle::ElevatedCard,
            false,
            mtm,
        );
        // Row 1: Language
        let lang_lbl = make_label(lang.pick("界面语言", "Language"), 13.5, true, false, mtm);
        lang_lbl.setFrame(CGRect::new(
            CGPoint::new(20.0, 14.0),
            CGSize::new(220.0, 18.0),
        ));
        card1.addSubview(&lang_lbl);

        let lang_desc = make_label(
            lang.pick(
                "即时切换中英文界面，无需重启",
                "Switches immediately without restart",
            ),
            11.5,
            false,
            true,
            mtm,
        );
        lang_desc.setFrame(CGRect::new(
            CGPoint::new(20.0, 34.0),
            CGSize::new(340.0, 15.0),
        ));
        card1.addSubview(&lang_desc);

        let seg = make_apple_segmented_tabs(
            &["中文", "English"],
            if lang == Lang::En { 1 } else { 0 },
            CGRect::new(CGPoint::new(card_w - 168.0, 18.0), CGSize::new(148.0, 26.0)),
            target,
            objc2::sel!(hubChangeLang:),
            mtm,
        );
        card1.addSubview(&seg);

        let sep1 = MistCardView::new(
            CGRect::new(CGPoint::new(20.0, 62.0), CGSize::new(card_w - 40.0, 0.5)),
            SurfaceStyle::Hairline,
            false,
            mtm,
        );
        card1.addSubview(&sep1);

        // Row 2: Live Registry Source
        let reg_lbl = make_label(
            lang.pick("公开软件注册表", "Public App Registry"),
            13.5,
            true,
            false,
            mtm,
        );
        reg_lbl.setFrame(CGRect::new(
            CGPoint::new(20.0, 74.0),
            CGSize::new(260.0, 18.0),
        ));
        card1.addSubview(&reg_lbl);

        let reg_cnt = self.ivars().catalog.borrow().len();
        let reg_idle = if self.ivars().synced_registry.get() {
            match lang {
                Lang::Zh => {
                    format!("MistRipple/misthub-registry · 已同步 {reg_cnt} 款纯 Rust 应用")
                }
                Lang::En => {
                    format!("MistRipple/misthub-registry · {reg_cnt} pure-Rust apps synced")
                }
            }
        } else {
            lang.pick(
                "MistRipple/misthub-registry · 等待同步最新目录",
                "MistRipple/misthub-registry · Pending sync",
            )
            .to_string()
        };
        let reg_loading = lang
            .pick(
                "MistRipple/misthub-registry · 正在同步最新目录…",
                "MistRipple/misthub-registry · Syncing catalog…",
            )
            .to_string();
        let reg_sub = make_label(
            if self.ivars().is_refreshing.get() {
                &reg_loading
            } else {
                &reg_idle
            },
            11.5,
            false,
            true,
            mtm,
        );
        reg_sub.setFrame(CGRect::new(
            CGPoint::new(20.0, 94.0),
            CGSize::new(card_w - 140.0, 15.0),
        ));
        card1.addSubview(&reg_sub);
        self.register_feedback_subtitle("refresh_all", &reg_sub, reg_idle, reg_loading);

        let is_ref = self.ivars().is_refreshing.get();
        self.mount_three_state_capsule(
            &card1,
            "refresh_all",
            lang.pick("立即同步", "Sync Now"),
            CGRect::new(CGPoint::new(card_w - 112.0, 79.0), CGSize::new(92.0, 26.0)),
            CapsuleTone::SoftAccent,
            11.5,
            0,
            !is_ref,
            target,
            objc2::sel!(hubRefreshAll:),
            mtm,
        );

        doc.addSubview(&card1);
        y += 146.0;

        // -------------------------------------------------------------------
        // Section 2: Launch Health & Quarantine Diagnostics (macOS Gatekeeper helper)
        // -------------------------------------------------------------------
        let sec2 = make_colored_label(
            lang.pick("应用启动诊断与无法打开修复", "LAUNCH DIAGNOSTICS & REPAIR"),
            11.5,
            true,
            &NSColor::secondaryLabelColor(),
            mtm,
        );
        sec2.setFrame(CGRect::new(
            CGPoint::new(pad_x + 4.0, y),
            CGSize::new(340.0, 16.0),
        ));
        doc.addSubview(&sec2);
        y += 22.0;

        let reports = self.ivars().health_reports.borrow().clone();
        let is_scanning = self.ivars().is_scanning_health.get();
        let issues: Vec<(usize, AppHealthReport)> = reports
            .iter()
            .enumerate()
            .filter(|(_, r)| !r.is_healthy())
            .map(|(i, r)| (i, r.clone()))
            .collect();
        let quarantined_cnt = issues.iter().filter(|(_, r)| r.has_quarantine).count();

        let issues_h = (issues.len() as f64) * 52.0;
        let footer_h = 76.0;
        let card2_h = 66.0 + issues_h + footer_h;
        let card2 = MistCardView::new(
            CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, card2_h)),
            SurfaceStyle::ElevatedCard,
            false,
            mtm,
        );

        // Zero-rebuild status-dot slot: Mini 12×12 native spinning NSProgressIndicator while
        // scanning, green checkmark.circle.fill on clean completion, calm 8×8 dot when idle.
        let health_fb = if is_scanning {
            InlineFeedbackState::Loading
        } else {
            self.feedback_state("health_scan")
        };
        let dot_initial =
            if matches!(health_fb, InlineFeedbackState::Confirmed { .. }) && !issues.is_empty() {
                InlineFeedbackState::Idle
            } else {
                health_fb.clone()
            };
        let dot_slot = InlineFeedbackSlot::new_status_dot(
            CGRect::new(CGPoint::new(17.0, 26.0), CGSize::new(14.0, 14.0)),
            if reports.is_empty() || !issues.is_empty() {
                DotTone::Amber
            } else {
                DotTone::Green
            },
            &dot_initial,
            mtm,
        );
        card2.addSubview(&dot_slot);
        self.register_feedback_slot("health_scan", &dot_slot);

        let diag_idle = if reports.is_empty() {
            lang.pick("尚未执行启动健康检测", "Ready to inspect installed apps")
                .to_string()
        } else if issues.is_empty() {
            match lang {
                Lang::Zh => format!(
                    "已检测 {} 款应用（含 MistHub），全部可正常打开",
                    reports.len()
                ),
                Lang::En => format!(
                    "{} app(s) checked (including MistHub) — all healthy",
                    reports.len()
                ),
            }
        } else {
            match lang {
                Lang::Zh => format!(
                    "检测到 {} 款应用存在隔离标记或签名异常，可能导致无法打开",
                    issues.len()
                ),
                Lang::En => format!(
                    "Found {} app(s) with quarantine or signature issues",
                    issues.len()
                ),
            }
        };
        let diag_loading = lang
            .pick(
                "正在检测已安装应用的签名与隔离状态…",
                "Scanning installed apps…",
            )
            .to_string();
        let d_title_lbl = make_label(
            if is_scanning {
                &diag_loading
            } else {
                &diag_idle
            },
            13.5,
            true,
            false,
            mtm,
        );
        d_title_lbl.setFrame(CGRect::new(
            CGPoint::new(36.0, 15.0),
            CGSize::new(card_w - 230.0, 18.0),
        ));
        card2.addSubview(&d_title_lbl);
        self.register_feedback_subtitle("health_scan", &d_title_lbl, diag_idle, diag_loading);

        let d_sub_lbl = make_label(
            lang.pick(
                "自动检查 com.apple.quarantine 下载隔离标记与 codesign 严格签名完整性",
                "Inspects com.apple.quarantine flags and strict codesign integrity",
            ),
            11.5,
            false,
            true,
            mtm,
        );
        d_sub_lbl.setFrame(CGRect::new(
            CGPoint::new(36.0, 35.0),
            CGSize::new(card_w - 230.0, 15.0),
        ));
        card2.addSubview(&d_sub_lbl);

        let scan_w = 88.0;
        let scan_x = card_w - 20.0 - scan_w;
        self.mount_three_state_capsule(
            &card2,
            "health_scan",
            lang.pick("重新检测", "Re-scan"),
            CGRect::new(CGPoint::new(scan_x, 20.0), CGSize::new(scan_w, 26.0)),
            CapsuleTone::SoftNeutral,
            11.5,
            0,
            !is_scanning,
            target,
            objc2::sel!(hubScanAppHealth:),
            mtm,
        );

        if quarantined_cnt > 0 {
            let fix_all_w = 104.0;
            let fix_all_btn = MistCapsuleButton::new(
                lang.pick("一键解除隔离", "Fix All"),
                CGRect::new(
                    CGPoint::new(scan_x - 8.0 - fix_all_w, 20.0),
                    CGSize::new(fix_all_w, 26.0),
                ),
                CapsuleTone::PrimaryAccent,
                11.5,
                0,
                target,
                objc2::sel!(hubRepairAllQuarantine:),
                mtm,
            );
            card2.addSubview(&fix_all_btn);
        }

        // Per-app issue rows when any app has quarantine or bad signature
        let mut cy = 66.0;
        for (rep_idx, rep) in &issues {
            let r_sep = MistCardView::new(
                CGRect::new(CGPoint::new(20.0, cy), CGSize::new(card_w - 40.0, 0.5)),
                SurfaceStyle::Hairline,
                false,
                mtm,
            );
            card2.addSubview(&r_sep);

            let reason = match (rep.has_quarantine, rep.signature_ok, lang) {
                (true, true, Lang::Zh) => "带有 com.apple.quarantine 隔离标记",
                (true, true, Lang::En) => "Carries com.apple.quarantine flag",
                (true, false, Lang::Zh) => "含隔离标记且签名校验未通过",
                (true, false, Lang::En) => "Quarantined & signature invalid",
                (false, false, Lang::Zh) => "codesign 签名完整性异常（建议重新覆盖安装）",
                (false, false, Lang::En) => "codesign integrity failed (reinstall recommended)",
                _ => "",
            };
            let item_lbl = make_label(
                &format!("{}  ·  {reason}", rep.name),
                12.5,
                true,
                false,
                mtm,
            );
            item_lbl.setFrame(CGRect::new(
                CGPoint::new(20.0, cy + 16.0),
                CGSize::new(card_w - 230.0, 18.0),
            ));
            card2.addSubview(&item_lbl);

            let copy_w = 88.0;
            let fix_w = 88.0;
            let copy_x = card_w - 20.0 - copy_w;
            let fix_x = copy_x - 8.0 - fix_w;

            let fix_btn = MistCapsuleButton::new(
                if rep.has_quarantine {
                    lang.pick("一键修复", "Fix Now")
                } else {
                    lang.pick("重装修复", "Reinstall")
                },
                CGRect::new(CGPoint::new(fix_x, cy + 13.0), CGSize::new(fix_w, 26.0)),
                CapsuleTone::SoftAccent,
                11.5,
                *rep_idx as isize,
                target,
                objc2::sel!(hubRepairSingleHealth:),
                mtm,
            );
            card2.addSubview(&fix_btn);

            let copy_key = format!("copy_fix:{rep_idx}");
            self.mount_three_state_capsule(
                &card2,
                &copy_key,
                lang.pick("复制命令", "Copy Cmd"),
                CGRect::new(CGPoint::new(copy_x, cy + 13.0), CGSize::new(copy_w, 26.0)),
                CapsuleTone::SoftNeutral,
                11.5,
                *rep_idx as isize,
                true,
                target,
                objc2::sel!(hubCopySingleFixCmd:),
                mtm,
            );
            cy += 52.0;
        }

        // Gatekeeper / arbitrary local .app one-click authorization footer
        let sep_foot = MistCardView::new(
            CGRect::new(CGPoint::new(20.0, cy), CGSize::new(card_w - 40.0, 0.5)),
            SurfaceStyle::Hairline,
            false,
            mtm,
        );
        card2.addSubview(&sep_foot);

        let help_lbl = make_label(
            lang.pick(
                "若电脑里有从浏览器下载后提示无法打开的其他应用，可直接点选 .app 一键授权放行：",
                "Blocked from opening another downloaded macOS app? Pick any .app below to authorize it in one click:",
            ),
            11.5,
            false,
            true,
            mtm,
        );
        help_lbl.setFrame(CGRect::new(
            CGPoint::new(20.0, cy + 12.0),
            CGSize::new(card_w - 40.0, 16.0),
        ));
        card2.addSubview(&help_lbl);

        let pick_btn_w = if lang == Lang::Zh { 178.0 } else { 156.0 };
        let pick_app_btn = MistCapsuleButton::new(
            lang.pick("选择本机 .app 一键授权…", "Authorize Any .app…"),
            CGRect::new(CGPoint::new(20.0, cy + 36.0), CGSize::new(pick_btn_w, 26.0)),
            CapsuleTone::SoftAccent,
            11.5,
            0,
            target,
            objc2::sel!(hubRepairPickedApp:),
            mtm,
        );
        card2.addSubview(&pick_app_btn);

        let priv_btn = MistCapsuleButton::new(
            lang.pick("打开系统「隐私与安全性」↗", "Open Privacy & Security ↗"),
            CGRect::new(
                CGPoint::new(20.0 + pick_btn_w + 10.0, cy + 36.0),
                CGSize::new(186.0, 26.0),
            ),
            CapsuleTone::SoftNeutral,
            11.5,
            0,
            target,
            objc2::sel!(hubOpenPrivacySecurity:),
            mtm,
        );
        card2.addSubview(&priv_btn);

        doc.addSubview(&card2);
        y += card2_h + 22.0;

        // -------------------------------------------------------------------
        // Section 3: Storage & Cache
        // -------------------------------------------------------------------
        let sec3 = make_colored_label(
            lang.pick("存储与缓存", "STORAGE & CACHE"),
            11.5,
            true,
            &NSColor::secondaryLabelColor(),
            mtm,
        );
        sec3.setFrame(CGRect::new(
            CGPoint::new(pad_x + 4.0, y),
            CGSize::new(260.0, 16.0),
        ));
        doc.addSubview(&sec3);
        y += 22.0;

        let cache_bytes = store_cache_size_bytes();
        let card3_cache = MistCardView::new(
            CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, 64.0)),
            SurfaceStyle::ElevatedCard,
            false,
            mtm,
        );

        let c_title = make_label(
            lang.pick("商店图标与头像缓存", "Store Icons & Avatar Cache"),
            13.5,
            true,
            false,
            mtm,
        );
        c_title.setFrame(CGRect::new(
            CGPoint::new(20.0, 14.0),
            CGSize::new(260.0, 18.0),
        ));
        card3_cache.addSubview(&c_title);

        let cache_idle = match lang {
            Lang::Zh => format!(
                "当前占用 {} · 清理后不影响已安装软件与 GitHub 登录状态",
                format_file_size(cache_bytes)
            ),
            Lang::En => format!(
                "Using {} · Clearing does not affect installed apps or GitHub sign-in",
                format_file_size(cache_bytes)
            ),
        };
        let cache_loading = lang
            .pick("正在清理商店缓存…", "Clearing store cache…")
            .to_string();
        let cache_is_loading = matches!(
            self.feedback_state("clear_cache"),
            InlineFeedbackState::Loading
        );
        let c_sub = make_label(
            if cache_is_loading {
                &cache_loading
            } else {
                &cache_idle
            },
            11.5,
            false,
            true,
            mtm,
        );
        c_sub.setFrame(CGRect::new(
            CGPoint::new(20.0, 34.0),
            CGSize::new(card_w - 140.0, 15.0),
        ));
        card3_cache.addSubview(&c_sub);
        self.register_feedback_subtitle("clear_cache", &c_sub, cache_idle, cache_loading);

        self.mount_three_state_capsule(
            &card3_cache,
            "clear_cache",
            lang.pick("清理缓存", "Clear Cache"),
            CGRect::new(CGPoint::new(card_w - 110.0, 19.0), CGSize::new(90.0, 26.0)),
            CapsuleTone::SoftNeutral,
            11.5,
            0,
            cache_bytes > 0,
            target,
            objc2::sel!(hubClearStoreCache:),
            mtm,
        );

        doc.addSubview(&card3_cache);
        y += 86.0;

        // -------------------------------------------------------------------
        // Section 4: About MistHub (Clean, Scalable Platform Links)
        // -------------------------------------------------------------------
        let sec4 = make_colored_label(
            lang.pick("关于 MISTHUB", "ABOUT MISTHUB"),
            11.5,
            true,
            &NSColor::secondaryLabelColor(),
            mtm,
        );
        sec4.setFrame(CGRect::new(
            CGPoint::new(pad_x + 4.0, y),
            CGSize::new(260.0, 16.0),
        ));
        doc.addSubview(&sec4);
        y += 22.0;

        let links: [(&str, &str, &str, objc2::runtime::Sel); 3] = [
            (
                "globe",
                lang.pick("商店官网", "Official Website"),
                "qulangya.com",
                objc2::sel!(hubOpenWebsite:),
            ),
            (
                "shippingbox",
                lang.pick("开放软件注册表", "Public App Registry"),
                "MistRipple/misthub-registry",
                objc2::sel!(hubOpenRegistryRepo:),
            ),
            (
                "chevron.left.forwardslash.chevron.right",
                lang.pick("GitHub 组织主页", "GitHub Organization"),
                "github.com/MistRipple",
                objc2::sel!(hubOpenGithubOrg:),
            ),
        ];

        let about_h = 76.0 + (links.len() as f64) * 45.0;
        let card4 = MistCardView::new(
            CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, about_h)),
            SurfaceStyle::ElevatedCard,
            false,
            mtm,
        );

        let icon = NSImageView::initWithFrame(
            NSImageView::alloc(mtm),
            CGRect::new(CGPoint::new(20.0, 16.0), CGSize::new(44.0, 44.0)),
        );
        icon.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        let app = NSApplication::sharedApplication(mtm);
        if let Some(icon_img) = app.applicationIconImage() {
            icon.setImage(Some(&icon_img));
        }
        card4.addSubview(&icon);

        let ab_title = make_bold_title(&format!("MistHub v{ver}"), 15.0, mtm);
        ab_title.setFrame(CGRect::new(
            CGPoint::new(76.0, 16.0),
            CGSize::new(260.0, 20.0),
        ));
        card4.addSubview(&ab_title);

        let checking_self = self.ivars().is_checking_self_update.get();
        let phase = self.ivars().install_queue.borrow().phase();
        let ab_idle = match phase {
            SelfUpdatePhase::Waiting => lang
                .pick(
                    "应用任务结束后将更新并重启 MistHub",
                    "MistHub will update and relaunch after app tasks finish",
                )
                .to_string(),
            SelfUpdatePhase::Applying => lang
                .pick(
                    "正在下载并安装 MistHub 更新…",
                    "Downloading & applying MistHub update…",
                )
                .to_string(),
            SelfUpdatePhase::Idle => format!(
                "Build {build} · {}",
                lang.pick(
                    "零后台常驻 · 纯 Rust 原生 macOS 应用商店",
                    "Zero-residency · Pure-Rust macOS Native App Store"
                )
            ),
        };
        let ab_loading = lang
            .pick("正在检查 MistHub 新版本…", "Checking for MistHub updates…")
            .to_string();
        let ab_sub = make_label(
            if checking_self { &ab_loading } else { &ab_idle },
            11.5,
            false,
            true,
            mtm,
        );
        ab_sub.setFrame(CGRect::new(
            CGPoint::new(76.0, 39.0),
            CGSize::new(440.0, 16.0),
        ));
        card4.addSubview(&ab_sub);
        self.register_feedback_subtitle("self_update", &ab_sub, ab_idle, ab_loading);

        self.mount_three_state_capsule(
            &card4,
            "self_update",
            lang.pick("检查更新", "Check Update"),
            CGRect::new(CGPoint::new(card_w - 112.0, 24.0), CGSize::new(92.0, 28.0)),
            CapsuleTone::PrimaryAccent,
            12.0,
            0,
            !checking_self && phase == SelfUpdatePhase::Idle,
            target,
            objc2::sel!(hubCheckSelfUpdate:),
            mtm,
        );

        for (i, (sym, l_title, l_val, sel)) in links.iter().enumerate() {
            let ry = 76.0 + i as f64 * 45.0;
            let sep = MistCardView::new(
                CGRect::new(CGPoint::new(20.0, ry), CGSize::new(card_w - 40.0, 0.5)),
                SurfaceStyle::Hairline,
                false,
                mtm,
            );
            card4.addSubview(&sep);

            let iv = NSImageView::initWithFrame(
                NSImageView::alloc(mtm),
                CGRect::new(CGPoint::new(20.0, ry + 14.0), CGSize::new(17.0, 17.0)),
            );
            iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            if let Some(img) = sf_symbol(sym, 14.0, false) {
                iv.setImage(Some(&img));
                iv.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
            }
            card4.addSubview(&iv);

            let lt = make_label(l_title, 13.0, false, false, mtm);
            lt.setFrame(CGRect::new(
                CGPoint::new(46.0, ry + 14.0),
                CGSize::new(220.0, 17.0),
            ));
            card4.addSubview(&lt);

            let lv = make_colored_label(l_val, 12.0, false, &NSColor::tertiaryLabelColor(), mtm);
            lv.setAlignment(NSTextAlignment::Right);
            lv.setFrame(CGRect::new(
                CGPoint::new(card_w - 250.0, ry + 14.0),
                CGSize::new(212.0, 17.0),
            ));
            card4.addSubview(&lv);

            let chev = NSImageView::initWithFrame(
                NSImageView::alloc(mtm),
                CGRect::new(
                    CGPoint::new(card_w - 30.0, ry + 16.0),
                    CGSize::new(12.0, 12.0),
                ),
            );
            if let Some(img) = sf_symbol("chevron.right", 11.0, true) {
                chev.setImage(Some(&img));
                chev.setContentTintColor(Some(&NSColor::tertiaryLabelColor()));
            }
            card4.addSubview(&chev);

            let hit = make_transparent_hit_button(
                CGRect::new(CGPoint::new(0.0, ry), CGSize::new(card_w, 45.0)),
                0,
                mtm,
            );
            unsafe {
                hit.setTarget(Some(target));
                hit.setAction(Some(*sel));
            }
            card4.addSubview(&hit);
        }

        doc.addSubview(&card4);
        y += about_h + 24.0;

        self.finalize_scroll_pane(&scroll, &doc, pane_w, scroll_h, y + 12.0);
        host.addSubview(&scroll);
    }

    fn self_update_action_spec(&self, lang: Lang) -> (&'static str, f64) {
        let queue = self.ivars().install_queue.borrow();
        match queue.phase() {
            SelfUpdatePhase::Idle
                if queue.has_queued_apps()
                    || !self.ivars().active_tasks.borrow().is_empty()
                    || !self.ivars().busy_quick_actions.borrow().is_empty() =>
            {
                match lang {
                    Lang::Zh => ("完成当前任务后更新并重启", 184.0),
                    Lang::En => ("Update After Tasks", 148.0),
                }
            }
            SelfUpdatePhase::Idle => match lang {
                Lang::Zh => ("立即更新并重启", 130.0),
                Lang::En => ("Update & Relaunch", 148.0),
            },
            SelfUpdatePhase::Waiting => match lang {
                Lang::Zh => ("已排队，等待应用任务…", 168.0),
                Lang::En => ("Queued for Relaunch…", 166.0),
            },
            SelfUpdatePhase::Applying => match lang {
                Lang::Zh => ("更新中…", 96.0),
                Lang::En => ("Updating…", 104.0),
            },
        }
    }

    pub(super) fn self_update_action_title(&self, lang: Lang) -> &'static str {
        self.self_update_action_spec(lang).0
    }

    pub(super) fn build_self_update_banner(
        &self,
        m: &UpdateManifest,
        card_w: f64,
        mtm: MainThreadMarker,
    ) -> Retained<MistCardView> {
        let lang = self.ivars().lang.get();
        let target: &AnyObject = self;
        let phase = self.ivars().install_queue.borrow().phase();
        let (btn_title, btn_w) = self.self_update_action_spec(lang);
        let banner = MistCardView::new(
            CGRect::new(CGPoint::ZERO, CGSize::new(card_w, 48.0)),
            SurfaceStyle::UpdateBanner,
            false,
            mtm,
        );
        let banner_text = match (lang, phase) {
            (Lang::Zh, SelfUpdatePhase::Waiting) => {
                format!(
                    "MistHub v{} 已就绪，当前任务完成后自动更新并重启",
                    m.version
                )
            }
            (Lang::En, SelfUpdatePhase::Waiting) => {
                format!(
                    "MistHub v{} ready — will update and relaunch after tasks",
                    m.version
                )
            }
            (Lang::Zh, _) => format!("MistHub v{} 新版本已发布，支持一键校验热更新", m.version),
            (Lang::En, _) => {
                format!(
                    "MistHub v{} is available for one-click verified update",
                    m.version
                )
            }
        };
        let txt = make_label(&banner_text, 12.5, true, false, mtm);
        txt.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        txt.setFrame(CGRect::new(
            CGPoint::new(16.0, 15.0),
            CGSize::new((card_w - btn_w - 42.0).max(120.0), 18.0),
        ));
        banner.addSubview(&txt);

        let btn = MistCapsuleButton::new(
            btn_title,
            CGRect::new(
                CGPoint::new(card_w - btn_w - 14.0, 10.0),
                CGSize::new(btn_w, 28.0),
            ),
            CapsuleTone::PrimaryAccent,
            12.0,
            0,
            target,
            objc2::sel!(hubApplySelfUpdate:),
            mtm,
        );
        btn.set_enabled(phase == SelfUpdatePhase::Idle);
        banner.addSubview(&btn);
        banner
    }
}
