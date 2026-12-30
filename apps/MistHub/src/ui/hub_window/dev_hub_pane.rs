mod submit_form;

use super::*;

impl HubWindowController {
    pub(super) fn build_submit_pane(&self, host: &MistFlippedView, mtm: MainThreadMarker) {
        let lang = self.ivars().lang.get();
        let target: &AnyObject = self;
        let (pane_w, win_h, pad_x, card_w) = self.content_metrics();
        let subtab = self.ivars().dev_subtab.get();

        // Clean macOS Sequoia toolbar header: crisp title left, soft-gray/white-thumb tabs right
        let title = make_bold_title(lang.pick("开发者中心", "Developer Hub"), 22.0, mtm);
        title.setFrame(CGRect::new(
            CGPoint::new(pad_x, 20.0),
            CGSize::new(220.0, 28.0),
        ));
        host.addSubview(&title);

        let owned_count = self
            .ivars()
            .github_session
            .borrow()
            .as_ref()
            .map(|s| {
                let handles = s.all_handles();
                self.ivars()
                    .catalog
                    .borrow()
                    .iter()
                    .filter(|spec| spec.is_owned_work_of(&handles))
                    .count()
            })
            .unwrap_or(0);

        let my_apps_tab_lbl = if owned_count > 0 {
            match lang {
                Lang::Zh => format!("我的作品 ({owned_count})"),
                Lang::En => format!("My Apps ({owned_count})"),
            }
        } else {
            lang.pick("我的作品", "My Apps").to_string()
        };

        let seg_w = 276.0;
        let selected_idx = match subtab {
            DevSubTab::MyApps => 0,
            DevSubTab::SubmitNew => 1,
            DevSubTab::Guidelines => 2,
        };
        let subtab_seg = make_apple_segmented_tabs(
            &[
                my_apps_tab_lbl.as_str(),
                lang.pick("提交新应用", "Submit"),
                lang.pick("上架规范", "Rules"),
            ],
            selected_idx,
            CGRect::new(
                CGPoint::new(pane_w - pad_x - seg_w, 19.0),
                CGSize::new(seg_w, 28.0),
            ),
            target,
            objc2::sel!(hubSelectDevSubTab:),
            mtm,
        );
        host.addSubview(&subtab_seg);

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

        let end_y = match subtab {
            DevSubTab::MyApps => self.build_dev_my_apps_view(&doc, pad_x, card_w, mtm),
            DevSubTab::SubmitNew => self.build_dev_submit_new_view(&doc, pad_x, card_w, mtm),
            DevSubTab::Guidelines => self.build_dev_guidelines_view(&doc, pad_x, card_w, mtm),
        };

        self.finalize_scroll_pane(&scroll, &doc, pane_w, scroll_h, end_y + 16.0);
        host.addSubview(&scroll);
    }

    pub(super) fn build_dev_auth_card(
        &self,
        pad_x: f64,
        y: f64,
        card_w: f64,
        for_submit: bool,
        mtm: MainThreadMarker,
    ) -> (Retained<MistCardView>, f64) {
        let lang = self.ivars().lang.get();
        let target: &AnyObject = self;
        let auth_flow = self.ivars().github_auth_flow.borrow().clone();

        match auth_flow {
            GitHubAuthFlow::AwaitingApproval { code, .. } => {
                let card_h = 228.0;
                let auth_card = MistCardView::new(
                    CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, card_h)),
                    SurfaceStyle::ElevatedCard,
                    false,
                    mtm,
                );

                let head = make_bold_title(
                    lang.pick("在浏览器中完成 GitHub 授权", "Authorize MistHub on GitHub"),
                    18.0,
                    mtm,
                );
                head.setFrame(CGRect::new(
                    CGPoint::new(26.0, 22.0),
                    CGSize::new(card_w - 52.0, 24.0),
                ));
                auth_card.addSubview(&head);

                let desc = make_wrapped_label(
                    lang.pick(
                        "8 位一次性授权码已自动复制到剪贴板，并在浏览器打开了 github.com/login/device。粘贴下方授权码并点击授权后，MistHub 将自动完成登录并加载你的公开 Rust 仓库。",
                        "Your 8-character code is copied to clipboard and github.com/login/device has opened in your browser. Paste the code and authorize — MistHub will sign in automatically.",
                    ),
                    12.5,
                    true,
                    CGRect::new(CGPoint::new(26.0, 50.0), CGSize::new(card_w - 52.0, 38.0)),
                    mtm,
                );
                auth_card.addSubview(&desc);

                let code_box = MistCardView::new(
                    CGRect::new(CGPoint::new(26.0, 100.0), CGSize::new(240.0, 54.0)),
                    SurfaceStyle::CodeWell,
                    false,
                    mtm,
                );
                let code_lbl =
                    NSTextField::labelWithString(&NSString::from_str(&code.user_code), mtm);
                code_lbl.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(
                    25.0,
                    unsafe { NSFontWeightBold },
                )));
                code_lbl.setAlignment(NSTextAlignment::Center);
                code_lbl.setTextColor(Some(&NSColor::controlAccentColor()));
                code_lbl.setFrame(CGRect::new(
                    CGPoint::new(8.0, 11.0),
                    CGSize::new(224.0, 32.0),
                ));
                code_box.addSubview(&code_lbl);
                auth_card.addSubview(&code_box);

                let spin = NSProgressIndicator::initWithFrame(
                    NSProgressIndicator::alloc(mtm),
                    CGRect::new(CGPoint::new(284.0, 119.0), CGSize::new(16.0, 16.0)),
                );
                spin.setStyle(NSProgressIndicatorStyle::Spinning);
                spin.setIndeterminate(true);
                unsafe { spin.startAnimation(None) };
                auth_card.addSubview(&spin);

                let wait_lbl = make_label(
                    lang.pick(
                        "正在等待浏览器授权确认…",
                        "Waiting for browser authorization…",
                    ),
                    12.5,
                    true,
                    true,
                    mtm,
                );
                wait_lbl.setFrame(CGRect::new(
                    CGPoint::new(308.0, 118.0),
                    CGSize::new(card_w - 332.0, 18.0),
                ));
                auth_card.addSubview(&wait_lbl);

                self.mount_three_state_capsule(
                    &auth_card,
                    "copy_device_code",
                    lang.pick("复制授权码", "Copy Code"),
                    CGRect::new(CGPoint::new(26.0, 174.0), CGSize::new(112.0, 32.0)),
                    CapsuleTone::PrimaryAccent,
                    12.0,
                    0,
                    true,
                    target,
                    objc2::sel!(hubCopyDeviceCode:),
                    mtm,
                );

                let reopen_btn = MistCapsuleButton::new(
                    lang.pick("重新打开授权页 ↗", "Open Verify Page ↗"),
                    CGRect::new(CGPoint::new(148.0, 174.0), CGSize::new(148.0, 32.0)),
                    CapsuleTone::SoftAccent,
                    12.0,
                    0,
                    target,
                    objc2::sel!(hubOpenDeviceVerifyUrl:),
                    mtm,
                );
                auth_card.addSubview(&reopen_btn);

                let cancel_btn = MistCapsuleButton::new(
                    lang.pick("取消", "Cancel"),
                    CGRect::new(CGPoint::new(306.0, 174.0), CGSize::new(82.0, 32.0)),
                    CapsuleTone::SoftNeutral,
                    12.0,
                    0,
                    target,
                    objc2::sel!(hubCancelGitHubLogin:),
                    mtm,
                );
                auth_card.addSubview(&cancel_btn);

                (auth_card, card_h)
            }
            GitHubAuthFlow::Idle | GitHubAuthFlow::RequestingCode => {
                let is_req = matches!(auth_flow, GitHubAuthFlow::RequestingCode);
                let card_h = 210.0;
                let auth_card = MistCardView::new(
                    CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, card_h)),
                    SurfaceStyle::ElevatedCard,
                    false,
                    mtm,
                );

                let icon_bg = MistCardView::new(
                    CGRect::new(CGPoint::new(28.0, 28.0), CGSize::new(54.0, 54.0)),
                    SurfaceStyle::Pill {
                        r: 0.0,
                        g: 0.478,
                        b: 1.0,
                        alpha: 0.12,
                    },
                    false,
                    mtm,
                );
                if let Some(sym) = sf_symbol("person.badge.key.fill", 26.0, true) {
                    let iv = NSImageView::initWithFrame(
                        NSImageView::alloc(mtm),
                        CGRect::new(CGPoint::new(12.0, 12.0), CGSize::new(30.0, 30.0)),
                    );
                    iv.setImage(Some(&sym));
                    iv.setContentTintColor(Some(&NSColor::controlAccentColor()));
                    icon_bg.addSubview(&iv);
                }
                auth_card.addSubview(&icon_bg);

                let headline = if for_submit {
                    lang.pick(
                        "提交 Rust 应用前请先登录 GitHub",
                        "Sign in with GitHub to Submit a Rust App",
                    )
                } else {
                    lang.pick("使用 GitHub 登录开发者中心", "Sign in to the Developer Hub")
                };
                let auth_title = make_bold_title(headline, 18.0, mtm);
                auth_title.setFrame(CGRect::new(
                    CGPoint::new(98.0, 28.0),
                    CGSize::new(card_w - 126.0, 24.0),
                ));
                auth_card.addSubview(&auth_title);

                let auth_desc = make_wrapped_label(
                    lang.pick(
                        "普通用户下载、更新和卸载软件完全免登录。\n开发者授权登录后，MistHub 会自动加载你名下已上架的作品与公开 Rust 仓库，支持选定仓库自动填表并在客户端内一键直接提交上架申请或 PR（需 read:user + public_repo 权限）。",
                        "Downloading, updating, and uninstalling apps never requires sign-in.\nSigning in with GitHub loads your listed apps & public Rust repos and enables one-click direct Issue/PR submission inside MistHub (read:user + public_repo).",
                    ),
                    12.5,
                    true,
                    CGRect::new(CGPoint::new(98.0, 58.0), CGSize::new(card_w - 126.0, 68.0)),
                    mtm,
                );
                auth_card.addSubview(&auth_desc);

                let login_btn = MistCapsuleButton::new(
                    if is_req {
                        lang.pick("正在连接 GitHub 授权…", "Connecting to GitHub…")
                    } else {
                        lang.pick("使用 GitHub 授权登录", "Sign in with GitHub")
                    },
                    CGRect::new(CGPoint::new(98.0, 138.0), CGSize::new(192.0, 36.0)),
                    CapsuleTone::PrimaryAccent,
                    13.0,
                    0,
                    target,
                    objc2::sel!(hubStartGitHubLogin:),
                    mtm,
                );
                login_btn.set_enabled(!is_req);
                auth_card.addSubview(&login_btn);

                let priv_lbl = make_label(
                    lang.pick(
                        "官方 OAuth Device Flow · 零密码 · 随时可退出",
                        "Official OAuth Device Flow · No passwords · Sign out anytime",
                    ),
                    11.5,
                    false,
                    true,
                    mtm,
                );
                priv_lbl.setFrame(CGRect::new(
                    CGPoint::new(304.0, 148.0),
                    CGSize::new(card_w - 324.0, 16.0),
                ));
                auth_card.addSubview(&priv_lbl);

                (auth_card, card_h)
            }
        }
    }

    pub(super) fn build_dev_my_apps_view(
        &self,
        doc: &MistFlippedView,
        pad_x: f64,
        card_w: f64,
        mtm: MainThreadMarker,
    ) -> f64 {
        let lang = self.ivars().lang.get();
        let target: &AnyObject = self;
        let mut y = 22.0;

        let Some(session) = self.ivars().github_session.borrow().clone() else {
            let (card, h) = self.build_dev_auth_card(pad_x, y, card_w, false, mtm);
            doc.addSubview(&card);
            return y + h + 16.0;
        };

        let handles = session.all_handles();
        let (owned_apps, maintained_apps) = {
            let catalog = self.ivars().catalog.borrow();
            let owned: Vec<(usize, ManagedAppSpec)> = catalog
                .iter()
                .enumerate()
                .filter(|(_, spec)| spec.is_owned_work_of(&handles))
                .map(|(idx, spec)| (idx, spec.clone()))
                .collect();
            let maintained: Vec<(usize, ManagedAppSpec)> = catalog
                .iter()
                .enumerate()
                .filter(|(_, spec)| spec.is_curated_by_only(&handles))
                .map(|(idx, spec)| (idx, spec.clone()))
                .collect();
            (owned, maintained)
        };

        let repos = self.ivars().github_repos.borrow().clone();
        let rust_repo_count = repos.iter().filter(|r| r.is_rust()).count();
        let is_loading_repos = self.ivars().github_loading_repos.get();

        // 1. Clean Developer Account Card
        let profile_h = 80.0;
        let profile_card = MistCardView::new(
            CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, profile_h)),
            SurfaceStyle::ElevatedCard,
            false,
            mtm,
        );

        let avatar_v = NSImageView::initWithFrame(
            NSImageView::alloc(mtm),
            CGRect::new(CGPoint::new(20.0, 17.0), CGSize::new(46.0, 46.0)),
        );
        avatar_v.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        avatar_v.setWantsLayer(true);
        if let Some(layer) = avatar_v.layer() {
            layer.setCornerRadius(23.0);
            layer.setMasksToBounds(true);
        }
        if let Some(img) = cached_github_avatar_image(&session.login) {
            avatar_v.setImage(Some(&img));
        } else if let Some(sym) = sf_symbol("person.crop.circle.fill", 34.0, false) {
            avatar_v.setImage(Some(&sym));
        }
        profile_card.addSubview(&avatar_v);

        let display_title = if session.name.trim().is_empty()
            || session.name.eq_ignore_ascii_case(&session.login)
        {
            format!("@{}", session.login)
        } else {
            format!("{}  (@{})", session.display_name(), session.login)
        };
        let p_title = make_bold_title(&display_title, 15.5, mtm);
        p_title.setFrame(CGRect::new(
            CGPoint::new(78.0, 18.0),
            CGSize::new(card_w - 280.0, 20.0),
        ));
        profile_card.addSubview(&p_title);

        let p_sub_idle = if maintained_apps.is_empty() {
            match lang {
                Lang::Zh => format!(
                    "已上架 {} 款作品 · 已同步 {} 个公开仓库（{} 个 Rust 仓库）",
                    owned_apps.len(),
                    repos.len(),
                    rust_repo_count
                ),
                Lang::En => format!(
                    "{} listed app(s) · {} public repo(s) synced ({} Rust)",
                    owned_apps.len(),
                    repos.len(),
                    rust_repo_count
                ),
            }
        } else {
            match lang {
                Lang::Zh => format!(
                    "已上架 {} 款作品 · 维护 {} 款社区收录 · 已同步 {} 个公开仓库（{} 个 Rust）",
                    owned_apps.len(),
                    maintained_apps.len(),
                    repos.len(),
                    rust_repo_count
                ),
                Lang::En => format!(
                    "{} owned app(s) · {} curated listing(s) · {} public repo(s) ({} Rust)",
                    owned_apps.len(),
                    maintained_apps.len(),
                    repos.len(),
                    rust_repo_count
                ),
            }
        };
        let p_sub_loading = lang
            .pick(
                "正在同步 GitHub 仓库与组织归属…",
                "Syncing GitHub repositories & organizations…",
            )
            .to_string();
        let p_sub = make_label(
            if is_loading_repos {
                &p_sub_loading
            } else {
                &p_sub_idle
            },
            12.0,
            false,
            true,
            mtm,
        );
        p_sub.setFrame(CGRect::new(
            CGPoint::new(78.0, 42.0),
            CGSize::new(card_w - 280.0, 17.0),
        ));
        profile_card.addSubview(&p_sub);
        self.register_feedback_subtitle("github_sync", &p_sub, p_sub_idle, p_sub_loading);

        let signout_w = 84.0;
        let refresh_w = 90.0;
        let signout_x = card_w - 20.0 - signout_w;
        let refresh_x = signout_x - 8.0 - refresh_w;

        self.mount_three_state_capsule(
            &profile_card,
            "github_sync",
            lang.pick("同步仓库", "Sync Repos"),
            CGRect::new(CGPoint::new(refresh_x, 26.0), CGSize::new(refresh_w, 28.0)),
            CapsuleTone::SoftAccent,
            11.5,
            0,
            !is_loading_repos,
            target,
            objc2::sel!(hubRefreshGitHubData:),
            mtm,
        );

        let signout_btn = MistCapsuleButton::new(
            lang.pick("退出登录", "Sign Out"),
            CGRect::new(CGPoint::new(signout_x, 26.0), CGSize::new(signout_w, 28.0)),
            CapsuleTone::SoftNeutral,
            11.5,
            0,
            target,
            objc2::sel!(hubSignOutGitHub:),
            mtm,
        );
        profile_card.addSubview(&signout_btn);

        doc.addSubview(&profile_card);
        y += profile_h + 24.0;

        // 2. Section Header + quick jump to Submit New App
        let sec_lbl = make_colored_label(
            lang.pick("我的作品", "MY LISTED APPS"),
            11.5,
            true,
            &NSColor::secondaryLabelColor(),
            mtm,
        );
        sec_lbl.setFrame(CGRect::new(
            CGPoint::new(pad_x + 4.0, y + 4.0),
            CGSize::new(300.0, 16.0),
        ));
        doc.addSubview(&sec_lbl);

        let new_btn = MistCapsuleButton::new(
            lang.pick("+ 提交新应用", "+ Submit App"),
            CGRect::new(
                CGPoint::new(pad_x + card_w - 112.0, y - 2.0),
                CGSize::new(112.0, 26.0),
            ),
            CapsuleTone::PrimaryAccent,
            11.5,
            0,
            target,
            objc2::sel!(hubGoDevSubmitNew:),
            mtm,
        );
        doc.addSubview(&new_btn);
        y += 32.0;

        // 3. Spacious Individual App Cards (Owned Works)
        if owned_apps.is_empty() {
            let empty_h = 136.0;
            let empty_card = MistCardView::new(
                CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, empty_h)),
                SurfaceStyle::ElevatedCard,
                false,
                mtm,
            );
            let e_title = make_bold_title(
                lang.pick("还没有已上架的作品", "No Listed Apps Yet"),
                15.5,
                mtm,
            );
            e_title.setFrame(CGRect::new(
                CGPoint::new(24.0, 24.0),
                CGSize::new(card_w - 48.0, 20.0),
            ));
            empty_card.addSubview(&e_title);

            let e_sub = make_label(
                &match lang {
                    Lang::Zh => format!(
                        "当前账号 @{} 名下暂未收录应用，可切换到「提交新应用」从你的 GitHub 仓库一键导入。",
                        session.login
                    ),
                    Lang::En => format!(
                        "No apps listed under @{} yet. Switch to Submit App to auto-import from your GitHub repos.",
                        session.login
                    ),
                },
                12.5,
                false,
                true,
                mtm,
            );
            e_sub.setFrame(CGRect::new(
                CGPoint::new(24.0, 50.0),
                CGSize::new(card_w - 48.0, 18.0),
            ));
            empty_card.addSubview(&e_sub);

            let go_btn = MistCapsuleButton::new(
                lang.pick("前往提交首个 Rust 应用 →", "Submit Your First Rust App →"),
                CGRect::new(CGPoint::new(24.0, 84.0), CGSize::new(196.0, 32.0)),
                CapsuleTone::PrimaryAccent,
                12.0,
                0,
                target,
                objc2::sel!(hubGoDevSubmitNew:),
                mtm,
            );
            empty_card.addSubview(&go_btn);

            doc.addSubview(&empty_card);
            y += empty_h + 16.0;
        } else {
            let remote_map = self.ivars().remote_apps.borrow();
            for (cat_idx, spec) in owned_apps {
                let card = self.build_dev_listed_app_card(
                    cat_idx,
                    &spec,
                    remote_map.get(&spec.id),
                    false,
                    pad_x,
                    y,
                    card_w,
                    mtm,
                );
                doc.addSubview(&card);
                y += 92.0;
            }
        }

        // 4. Separate Section for Community Listings Maintained by This Account (only shown when non-empty)
        if !maintained_apps.is_empty() {
            y += 12.0;
            let maint_hdr = make_colored_label(
                &match lang {
                    Lang::Zh => format!("我维护的社区收录 ({})", maintained_apps.len()),
                    Lang::En => {
                        format!("COMMUNITY LISTINGS I MAINTAIN ({})", maintained_apps.len())
                    }
                },
                11.5,
                true,
                &NSColor::secondaryLabelColor(),
                mtm,
            );
            maint_hdr.setFrame(CGRect::new(
                CGPoint::new(pad_x + 4.0, y),
                CGSize::new(card_w - 8.0, 16.0),
            ));
            doc.addSubview(&maint_hdr);
            y += 24.0;

            let remote_map = self.ivars().remote_apps.borrow();
            for (cat_idx, spec) in maintained_apps {
                let card = self.build_dev_listed_app_card(
                    cat_idx,
                    &spec,
                    remote_map.get(&spec.id),
                    true,
                    pad_x,
                    y,
                    card_w,
                    mtm,
                );
                doc.addSubview(&card);
                y += 92.0;
            }
        }
        y
    }

    #[allow(clippy::too_many_arguments)]
    fn build_dev_listed_app_card(
        &self,
        cat_idx: usize,
        spec: &ManagedAppSpec,
        remote: Option<&RemoteReleaseInfo>,
        show_author: bool,
        pad_x: f64,
        y: f64,
        card_w: f64,
        mtm: MainThreadMarker,
    ) -> Retained<MistCardView> {
        let lang = self.ivars().lang.get();
        let target: &AnyObject = self;
        let row_h = 80.0;
        let card = MistCardView::new(
            CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, row_h)),
            SurfaceStyle::ElevatedCard,
            false,
            mtm,
        );

        let icon_v = NSImageView::initWithFrame(
            NSImageView::alloc(mtm),
            CGRect::new(CGPoint::new(20.0, 18.0), CGSize::new(44.0, 44.0)),
        );
        icon_v.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        let local_path = self
            .ivars()
            .local_apps
            .borrow()
            .get(&spec.id)
            .map(|l| l.path.clone());
        if let Some(img) = resolve_app_icon(&spec.id, local_path.as_deref()) {
            icon_v.setImage(Some(&img));
        } else if let Some(sym) = sf_symbol("app.fill", 24.0, false) {
            icon_v.setImage(Some(&sym));
        }
        card.addSubview(&icon_v);

        let ver = remote
            .map(|r| r.version.as_str())
            .unwrap_or(&spec.fallback_version);
        let dl_suffix = remote
            .and_then(|r| r.downloads)
            .or(spec.github_downloads)
            .filter(|&d| d > 0)
            .map(|d| format!(" · {}", format_downloads(d, lang)))
            .unwrap_or_default();

        let title_str = format!(
            "{}  v{ver} · {}{dl_suffix}",
            spec.name,
            spec.trust_tier.badge_label(lang)
        );
        let t_lbl = make_bold_title(&title_str, 14.5, mtm);
        t_lbl.setFrame(CGRect::new(
            CGPoint::new(78.0, 18.0),
            CGSize::new(card_w - 290.0, 19.0),
        ));
        card.addSubview(&t_lbl);

        let mode_txt = match spec.install_source {
            InstallSource::Ed25519Manifest { .. } => lang.pick(
                "Ed25519 签名清单（发布即刻生效）",
                "Ed25519 Signed Manifest",
            ),
            InstallSource::VerifiedArchive { .. } | InstallSource::MultiArchArchive { .. } => lang
                .pick(
                    "SHA-256 校验包 / 自动同步",
                    "SHA-256 Verified / Auto-Synced",
                ),
            InstallSource::ExternalOnly => lang.pick("等待首次同步", "Pending Initial Sync"),
        };
        let sub_text = if show_author && !spec.author.trim().is_empty() {
            match lang {
                Lang::Zh => format!(
                    "作者：{} · {} · {mode_txt}",
                    spec.author.trim(),
                    spec.bundle_id
                ),
                Lang::En => format!(
                    "By {} · {} · {mode_txt}",
                    spec.author.trim(),
                    spec.bundle_id
                ),
            }
        } else {
            format!("{} · {mode_txt}", spec.bundle_id)
        };
        let sub_lbl = make_label(&sub_text, 12.0, false, true, mtm);
        sub_lbl.setFrame(CGRect::new(
            CGPoint::new(78.0, 42.0),
            CGSize::new(card_w - 290.0, 17.0),
        ));
        card.addSubview(&sub_lbl);

        let delist_w = 88.0;
        let edit_w = 96.0;
        let delist_x = card_w - 20.0 - delist_w;
        let edit_x = delist_x - 8.0 - edit_w;

        let edit_btn = MistCapsuleButton::new(
            lang.pick("编辑清单 ↗", "Edit JSON ↗"),
            CGRect::new(CGPoint::new(edit_x, 26.0), CGSize::new(edit_w, 28.0)),
            CapsuleTone::SoftAccent,
            11.5,
            cat_idx as isize,
            target,
            objc2::sel!(hubEditListedManifest:),
            mtm,
        );
        card.addSubview(&edit_btn);

        let delist_btn = MistCapsuleButton::new(
            lang.pick("申请下架 ↗", "Delist ↗"),
            CGRect::new(CGPoint::new(delist_x, 26.0), CGSize::new(delist_w, 28.0)),
            CapsuleTone::SoftNeutral,
            11.5,
            cat_idx as isize,
            target,
            objc2::sel!(hubDelistListedApp:),
            mtm,
        );
        card.addSubview(&delist_btn);
        card
    }

    pub(super) fn build_dev_guidelines_view(
        &self,
        doc: &MistFlippedView,
        pad_x: f64,
        card_w: f64,
        mtm: MainThreadMarker,
    ) -> f64 {
        let lang = self.ivars().lang.get();
        let target: &AnyObject = self;
        let mut y = 22.0;

        let items = [
            (
                "cpu",
                (0.145, 0.388, 0.922),
                lang.pick("1. Rust 核心准入标准", "1. Rust-Core Listing Standard"),
                lang.pick(
                    "收录以 Rust 为核心（仓库 Rust 占比 ≥ 50%，精品项目可酌情收录）的 macOS 应用，不限前端 UI 框架；官方自研产品保持纯 Rust 原生。请提交 ZIP 或 DMG，自签名、ad hoc 或 Developer ID 签名均须通过完整性校验。",
                    "Curates Rust-core macOS apps (50%+ Rust codebase, any UI framework; MistRipple official apps remain 100% pure Rust). Submit a ZIP or DMG with valid self-signed, ad hoc, or Developer ID integrity.",
                ),
            ),
            (
                "shield.lefthalf.filled",
                (0.051, 0.580, 0.533),
                lang.pick(
                    "2. 双重 5 维防重与原作者鉴权",
                    "2. Dual 5-Way Dedupe & Maintainer Ownership",
                ),
                lang.pick(
                    "客户端提交前与注册表 CI 均严格检查 id、Bundle ID、规范化仓库地址、.app 包名与规范化名称，杜绝重复上架。后续修改或下架已收录清单时，CI 自动校验 GitHub 账号是否位于 maintainers 名单。",
                    "Both MistHub and registry CI enforce unique id, Bundle ID, normalized repo URL, .app name, and normalized app name. Edits and delistings verify GitHub maintainer ownership automatically.",
                ),
            ),
            (
                "arrow.triangle.2.circlepath",
                (0.918, 0.345, 0.047),
                lang.pick(
                    "3. 上架一次，后续版本全自动同步",
                    "3. List Once, Zero-Maintenance Future Updates",
                ),
                lang.pick(
                    "首次上架由维护者人工审核合并，确保安全与体验；选用「GitHub 自动追踪」后，你只需照常发 GitHub Release，注册表机器人每 6 小时自动发现新版本并计算 SHA-256，无需手动提 PR 改版本号。",
                    "Initial listing is manually reviewed for safety. With 'GitHub Auto-Sync', publish normal GitHub Releases and our bot discovers new versions and computes real SHA-256 every 6 hours.",
                ),
            ),
            (
                "terminal.fill",
                (0.557, 0.267, 0.678),
                lang.pick(
                    "4. 声明式能力优先 · 特殊脚本严格特别审核",
                    "4. Declarative Capabilities & Strictly Audited Scripts",
                ),
                lang.pick(
                    "MistHub 本体不内置任何应用专属的系统集成。若应用需要特殊辅助操作（如访达扩展注册、LaunchAgent 重启、默认打开方式设置等），统一提交至 app-scripts/<id>/*.sh 经特别安全审核并锁定 SHA-256，运行前强制展示风险提示与完整源码。",
                    "MistHub has zero built-in per-app integrations. Any custom macOS helper action (FinderSync registration, LaunchAgent restart, default file handlers, etc.) must live in app-scripts/<id>/*.sh, pass special security review with SHA-256 pinning, and require explicit user risk confirmation with source preview.",
                ),
            ),
        ];

        for (sym, (r, g, b), title_txt, body_txt) in items {
            let card_h = 112.0;
            let card = MistCardView::new(
                CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, card_h)),
                SurfaceStyle::ElevatedCard,
                false,
                mtm,
            );

            let badge = MistCardView::new(
                CGRect::new(CGPoint::new(22.0, 22.0), CGSize::new(40.0, 40.0)),
                SurfaceStyle::Pill {
                    r,
                    g,
                    b,
                    alpha: 0.14,
                },
                false,
                mtm,
            );
            if let Some(img) = sf_symbol(sym, 18.0, true) {
                let iv = NSImageView::initWithFrame(
                    NSImageView::alloc(mtm),
                    CGRect::new(CGPoint::new(9.0, 9.0), CGSize::new(22.0, 22.0)),
                );
                iv.setImage(Some(&img));
                let tint = NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, 1.0);
                iv.setContentTintColor(Some(&tint));
                badge.addSubview(&iv);
            }
            card.addSubview(&badge);

            let t = make_bold_title(title_txt, 14.5, mtm);
            t.setFrame(CGRect::new(
                CGPoint::new(76.0, 20.0),
                CGSize::new(card_w - 98.0, 20.0),
            ));
            card.addSubview(&t);

            let body = make_wrapped_label(
                body_txt,
                12.0,
                true,
                CGRect::new(CGPoint::new(76.0, 44.0), CGSize::new(card_w - 98.0, 56.0)),
                mtm,
            );
            card.addSubview(&body);

            doc.addSubview(&card);
            y += card_h + 14.0;
        }

        // Audited Script Authoring Spec & Copyable Template Card
        let spec_card_h = 266.0;
        let spec_card = MistCardView::new(
            CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, spec_card_h)),
            SurfaceStyle::ElevatedCard,
            false,
            mtm,
        );

        let st = make_bold_title(
            lang.pick(
                "辅助脚本编写规范（可选 · 需特别安全审核）",
                "Audited Helper Script Specification",
            ),
            14.5,
            mtm,
        );
        st.setFrame(CGRect::new(
            CGPoint::new(22.0, 18.0),
            CGSize::new(card_w - 200.0, 20.0),
        ));
        spec_card.addSubview(&st);

        self.mount_three_state_capsule(
            &spec_card,
            "copy_script_tpl",
            lang.pick("复制脚本与 JSON 模板", "Copy Script Template"),
            CGRect::new(
                CGPoint::new(card_w - 22.0 - 152.0, 15.0),
                CGSize::new(152.0, 26.0),
            ),
            CapsuleTone::SoftAccent,
            11.5,
            0,
            true,
            target,
            objc2::sel!(hubCopyScriptExample:),
            mtm,
        );

        let rules_body = make_wrapped_label(
            lang.pick(
                "• 路径与格式：必须存于 app-scripts/<app-id>/<name>.sh，纯 UTF-8 POSIX /bin/sh 且 ≤ 32 KB，由 /bin/sh -e 执行。\n• 注入环境变量：$MISTHUB_APP_PATH（本地 .app 路径）、$MISTHUB_APP_ID（应用 ID）；退出码 0 时 stdout 直接展示给用户。\n• 审核红线：禁止 sudo 提权、联网拉取执行（curl | sh）、base64 混淆与破坏性删除；绝不静默运行，每次执行均强制 SHA-256 校验并弹窗展示完整源码。",
                "• Path & Format: Must live in app-scripts/<app-id>/<name>.sh as plain UTF-8 POSIX /bin/sh (<= 32 KB), executed via /bin/sh -e.\n• Injected Env Vars: $MISTHUB_APP_PATH (installed .app path) and $MISTHUB_APP_ID; stdout on exit 0 is shown to the user.\n• Security Red Lines: No sudo, remote curl|sh, obfuscation, or destructive deletes; never auto-run — SHA-256 verified + full source preview every time.",
            ),
            11.5,
            true,
            CGRect::new(CGPoint::new(22.0, 46.0), CGSize::new(card_w - 44.0, 68.0)),
            mtm,
        );
        spec_card.addSubview(&rules_body);

        let code_box = MistCardView::new(
            CGRect::new(CGPoint::new(22.0, 120.0), CGSize::new(card_w - 44.0, 128.0)),
            SurfaceStyle::CodeWell,
            false,
            mtm,
        );
        let snippet = "# app-scripts/<id>/setup-helper.sh\n#!/bin/sh\nset -e\nAPP_PATH=\"${MISTHUB_APP_PATH:-/Applications/YourApp.app}\"\n[ -d \"$APP_PATH\" ] || { echo \"App not found\"; exit 1; }\necho \"Ready: $MISTHUB_APP_ID ($APP_PATH)\"\n# apps/<id>.json -> \"auditedScripts\": [{\"id\":\"setup-helper\",\"scriptPath\":\"app-scripts/<id>/setup-helper.sh\",...}]";
        let code_lbl = make_mono_wrapped_label(
            snippet,
            10.5,
            CGRect::new(CGPoint::new(12.0, 10.0), CGSize::new(card_w - 68.0, 108.0)),
            mtm,
        );
        code_box.addSubview(&code_lbl);
        spec_card.addSubview(&code_box);

        doc.addSubview(&spec_card);
        y += spec_card_h + 14.0;

        // Public Registry Repository Link Card
        let repo_card_h = 74.0;
        let repo_card = MistCardView::new(
            CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, repo_card_h)),
            SurfaceStyle::ElevatedCard,
            false,
            mtm,
        );

        let rt = make_bold_title(
            lang.pick(
                "公开注册表：MistRipple/misthub-registry",
                "Public Registry: MistRipple/misthub-registry",
            ),
            13.5,
            mtm,
        );
        rt.setFrame(CGRect::new(
            CGPoint::new(22.0, 17.0),
            CGSize::new(card_w - 190.0, 18.0),
        ));
        repo_card.addSubview(&rt);

        let rs = make_label(
            lang.pick(
                "所有审核记录、清单 Schema、5 维查重脚本与 6 小时同步 CI 完全开源透明",
                "All manifests, schema validation, dedupe checks, and release sync workflows are open-source",
            ),
            11.5,
            false,
            true,
            mtm,
        );
        rs.setFrame(CGRect::new(
            CGPoint::new(22.0, 39.0),
            CGSize::new(card_w - 190.0, 16.0),
        ));
        repo_card.addSubview(&rs);

        let open_repo_btn = MistCapsuleButton::new(
            lang.pick("打开注册表仓库 ↗", "Open Registry ↗"),
            CGRect::new(
                CGPoint::new(card_w - 22.0 - 134.0, 23.0),
                CGSize::new(134.0, 28.0),
            ),
            CapsuleTone::SoftAccent,
            12.0,
            0,
            target,
            objc2::sel!(hubOpenRegistryRepo:),
            mtm,
        );
        repo_card.addSubview(&open_repo_btn);

        doc.addSubview(&repo_card);
        y + repo_card_h + 16.0
    }
}
