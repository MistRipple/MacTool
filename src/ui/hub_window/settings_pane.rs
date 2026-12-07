use super::*;

impl HubWindowController {
    pub(super) fn build_settings_pane(&self, host: &HubFlippedView, mtm: MainThreadMarker) {
        let lang = self.ivars().lang.get();
        let target: &AnyObject = self;
        let (pane_w, win_h, pad_x, card_w) = self.content_metrics();
        let (ver, build, _) = current_bundle_info();

        let title = make_bold_title(lang.pick("设置与关于", "Settings"), 24.0, mtm);
        title.setFrame(CGRect::new(
            CGPoint::new(pad_x, 22.0),
            CGSize::new(300.0, 30.0),
        ));
        host.addSubview(&title);

        let hdr_sep = HubCardView::new(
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

        let doc = HubFlippedView::new(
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

        let card1 = HubCardView::new(
            CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, 124.0)),
            SurfaceStyle::ElevatedCard,
            false,
            mtm,
        );
        // Row 1: Language
        let lang_lbl = make_label(lang.pick("界面语言", "Language"), 13.5, true, false, mtm);
        lang_lbl.setFrame(CGRect::new(CGPoint::new(20.0, 14.0), CGSize::new(220.0, 18.0)));
        card1.addSubview(&lang_lbl);

        let lang_desc = make_label(
            lang.pick("即时切换中英文界面，无需重启", "Switches immediately without restart"),
            11.5,
            false,
            true,
            mtm,
        );
        lang_desc.setFrame(CGRect::new(CGPoint::new(20.0, 34.0), CGSize::new(340.0, 15.0)));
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

        let sep1 = HubCardView::new(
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
        reg_lbl.setFrame(CGRect::new(CGPoint::new(20.0, 74.0), CGSize::new(260.0, 18.0)));
        card1.addSubview(&reg_lbl);

        let reg_cnt = self.ivars().catalog.borrow().len();
        let reg_sub = make_label(
            &if self.ivars().synced_registry.get() {
                match lang {
                    Lang::Zh => format!("MistRipple/misthub-registry · 已同步 {reg_cnt} 款纯 Rust 应用"),
                    Lang::En => format!("MistRipple/misthub-registry · {reg_cnt} pure-Rust apps synced"),
                }
            } else {
                lang.pick(
                    "MistRipple/misthub-registry · 等待同步最新目录",
                    "MistRipple/misthub-registry · Pending sync",
                )
                .to_string()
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

        let is_ref = self.ivars().is_refreshing.get();
        let sync_btn = HubCapsuleButton::new(
            if is_ref {
                lang.pick("同步中…", "Syncing…")
            } else {
                lang.pick("立即同步", "Sync Now")
            },
            CGRect::new(CGPoint::new(card_w - 110.0, 79.0), CGSize::new(90.0, 26.0)),
            CapsuleTone::SoftAccent,
            11.5,
            0,
            target,
            objc2::sel!(hubRefreshAll:),
            mtm,
        );
        sync_btn.set_enabled(!is_ref);
        card1.addSubview(&sync_btn);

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
        let footer_h = 114.0;
        let card2_h = 66.0 + issues_h + footer_h;
        let card2 = HubCardView::new(
            CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, card2_h)),
            SurfaceStyle::ElevatedCard,
            false,
            mtm,
        );

        let status_dot = HubCardView::new(
            CGRect::new(CGPoint::new(20.0, 29.0), CGSize::new(8.0, 8.0)),
            SurfaceStyle::StatusDot(if is_scanning || reports.is_empty() {
                DotTone::Amber
            } else if issues.is_empty() {
                DotTone::Green
            } else {
                DotTone::Amber
            }),
            false,
            mtm,
        );
        card2.addSubview(&status_dot);

        let diag_title = if is_scanning {
            lang.pick("正在检测已安装应用的签名与隔离状态…", "Scanning installed apps…")
                .to_string()
        } else if reports.is_empty() {
            lang.pick("尚未执行启动健康检测", "Ready to inspect installed apps")
                .to_string()
        } else if issues.is_empty() {
            match lang {
                Lang::Zh => format!("已检测 {} 款应用（含 MistHub），全部可正常打开", reports.len()),
                Lang::En => format!("{} app(s) checked (including MistHub) — all healthy", reports.len()),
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
        let d_title_lbl = make_label(&diag_title, 13.5, true, false, mtm);
        d_title_lbl.setFrame(CGRect::new(
            CGPoint::new(36.0, 15.0),
            CGSize::new(card_w - 230.0, 18.0),
        ));
        card2.addSubview(&d_title_lbl);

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
        let scan_btn = HubCapsuleButton::new(
            if is_scanning {
                lang.pick("检测中…", "Scanning…")
            } else {
                lang.pick("重新检测", "Re-scan")
            },
            CGRect::new(CGPoint::new(scan_x, 20.0), CGSize::new(scan_w, 26.0)),
            CapsuleTone::SoftNeutral,
            11.5,
            0,
            target,
            objc2::sel!(hubScanAppHealth:),
            mtm,
        );
        scan_btn.set_enabled(!is_scanning);
        card2.addSubview(&scan_btn);

        if quarantined_cnt > 0 {
            let fix_all_w = 104.0;
            let fix_all_btn = HubCapsuleButton::new(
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
            let r_sep = HubCardView::new(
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

            let fix_btn = HubCapsuleButton::new(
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

            let cp_btn = HubCapsuleButton::new(
                lang.pick("复制命令", "Copy Cmd"),
                CGRect::new(CGPoint::new(copy_x, cy + 13.0), CGSize::new(copy_w, 26.0)),
                CapsuleTone::SoftNeutral,
                11.5,
                *rep_idx as isize,
                target,
                objc2::sel!(hubCopySingleFixCmd:),
                mtm,
            );
            card2.addSubview(&cp_btn);
            cy += 52.0;
        }

        // Gatekeeper / "Apple 无法验证恶意软件" transparent recovery strip
        let sep_foot = HubCardView::new(
            CGRect::new(CGPoint::new(20.0, cy), CGSize::new(card_w - 40.0, 0.5)),
            SurfaceStyle::Hairline,
            false,
            mtm,
        );
        card2.addSubview(&sep_foot);

        let help_lbl = make_label(
            lang.pick(
                "遇到 macOS 提示「Apple 无法验证恶意软件」无法打开时，可在终端运行修复命令或在系统设置放行：",
                "If macOS blocks an unsigned/ad-hoc app, run the command below in Terminal or click 'Open Anyway':",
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

        let code_box = HubCardView::new(
            CGRect::new(CGPoint::new(20.0, cy + 34.0), CGSize::new(card_w - 40.0, 32.0)),
            SurfaceStyle::CodeWell,
            false,
            mtm,
        );
        let cmd_lbl = make_mono_wrapped_label(
            "xattr -dr com.apple.quarantine /Applications/MistHub.app",
            11.5,
            CGRect::new(CGPoint::new(12.0, 8.0), CGSize::new(card_w - 64.0, 18.0)),
            mtm,
        );
        code_box.addSubview(&cmd_lbl);
        card2.addSubview(&code_box);

        let cp_self_btn = HubCapsuleButton::new(
            lang.pick("复制 MistHub 修复命令", "Copy Fix Command"),
            CGRect::new(CGPoint::new(20.0, cy + 75.0), CGSize::new(164.0, 26.0)),
            CapsuleTone::SoftAccent,
            11.5,
            0,
            target,
            objc2::sel!(hubCopySelfFixCmd:),
            mtm,
        );
        card2.addSubview(&cp_self_btn);

        let priv_btn = HubCapsuleButton::new(
            lang.pick("打开系统「隐私与安全性」↗", "Open Privacy & Security ↗"),
            CGRect::new(CGPoint::new(194.0, cy + 75.0), CGSize::new(186.0, 26.0)),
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
        let card3_cache = HubCardView::new(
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
        c_title.setFrame(CGRect::new(CGPoint::new(20.0, 14.0), CGSize::new(260.0, 18.0)));
        card3_cache.addSubview(&c_title);

        let c_sub = make_label(
            &match lang {
                Lang::Zh => format!(
                    "当前占用 {} · 清理后不影响已安装软件与 GitHub 登录状态",
                    format_file_size(cache_bytes)
                ),
                Lang::En => format!(
                    "Using {} · Clearing does not affect installed apps or GitHub sign-in",
                    format_file_size(cache_bytes)
                ),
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

        let clear_btn = HubCapsuleButton::new(
            lang.pick("清理缓存", "Clear Cache"),
            CGRect::new(CGPoint::new(card_w - 110.0, 19.0), CGSize::new(90.0, 26.0)),
            CapsuleTone::SoftNeutral,
            11.5,
            0,
            target,
            objc2::sel!(hubClearStoreCache:),
            mtm,
        );
        clear_btn.set_enabled(cache_bytes > 0);
        card3_cache.addSubview(&clear_btn);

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
        let card4 = HubCardView::new(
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
        ab_title.setFrame(CGRect::new(CGPoint::new(76.0, 16.0), CGSize::new(260.0, 20.0)));
        card4.addSubview(&ab_title);

        let ab_sub = make_label(
            &format!(
                "Build {build} · {}",
                lang.pick(
                    "零后台常驻 · 纯 Rust 原生 macOS 应用商店",
                    "Zero-residency · Pure-Rust macOS Native App Store"
                )
            ),
            11.5,
            false,
            true,
            mtm,
        );
        ab_sub.setFrame(CGRect::new(CGPoint::new(76.0, 39.0), CGSize::new(440.0, 16.0)));
        card4.addSubview(&ab_sub);

        let checking_self = self.ivars().is_checking_self_update.get();
        let applying_self = self.ivars().is_applying_self_update.get();
        let upd_btn = HubCapsuleButton::new(
            if applying_self {
                lang.pick("更新中…", "Updating…")
            } else if checking_self {
                lang.pick("检查中…", "Checking…")
            } else {
                lang.pick("检查更新", "Check Update")
            },
            CGRect::new(CGPoint::new(card_w - 112.0, 24.0), CGSize::new(92.0, 28.0)),
            CapsuleTone::PrimaryAccent,
            12.0,
            0,
            target,
            objc2::sel!(hubCheckSelfUpdate:),
            mtm,
        );
        upd_btn.set_enabled(!checking_self && !applying_self);
        card4.addSubview(&upd_btn);

        for (i, (sym, l_title, l_val, sel)) in links.iter().enumerate() {
            let ry = 76.0 + i as f64 * 45.0;
            let sep = HubCardView::new(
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
            lt.setFrame(CGRect::new(CGPoint::new(46.0, ry + 14.0), CGSize::new(220.0, 17.0)));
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
                CGRect::new(CGPoint::new(card_w - 30.0, ry + 16.0), CGSize::new(12.0, 12.0)),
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

    pub(super) fn build_self_update_banner(
        &self,
        m: &UpdateManifest,
        card_w: f64,
        mtm: MainThreadMarker,
    ) -> Retained<HubCardView> {
        let lang = self.ivars().lang.get();
        let target: &AnyObject = self;
        let banner = HubCardView::new(
            CGRect::new(CGPoint::ZERO, CGSize::new(card_w, 48.0)),
            SurfaceStyle::UpdateBanner,
            false,
            mtm,
        );
        let txt = make_label(
            &match lang {
                Lang::Zh => format!("MistHub v{} 新版本已发布，支持一键校验热更新", m.version),
                Lang::En => {
                    format!("MistHub v{} is available for one-click verified update", m.version)
                }
            },
            12.5,
            true,
            false,
            mtm,
        );
        txt.setFrame(CGRect::new(
            CGPoint::new(16.0, 15.0),
            CGSize::new(card_w - 170.0, 18.0),
        ));
        banner.addSubview(&txt);

        let btn = HubCapsuleButton::new(
            if self.ivars().is_applying_self_update.get() {
                lang.pick("更新中…", "Updating…")
            } else {
                lang.pick("立即更新并重启", "Update & Relaunch")
            },
            CGRect::new(CGPoint::new(card_w - 144.0, 10.0), CGSize::new(130.0, 28.0)),
            CapsuleTone::PrimaryAccent,
            12.0,
            0,
            target,
            objc2::sel!(hubApplySelfUpdate:),
            mtm,
        );
        btn.set_enabled(!self.ivars().is_applying_self_update.get());
        banner.addSubview(&btn);
        banner
    }
}
