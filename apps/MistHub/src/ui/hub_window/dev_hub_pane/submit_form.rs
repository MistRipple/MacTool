use super::*;

impl HubWindowController {
    pub(in super::super) fn build_dev_submit_new_view(
        &self,
        doc: &MistFlippedView,
        pad_x: f64,
        card_w: f64,
        mtm: MainThreadMarker,
    ) -> f64 {
        let lang = self.ivars().lang.get();
        let target: &AnyObject = self;
        let mut y = 20.0;

        let Some(session) = self.ivars().github_session.borrow().clone() else {
            let (card, h) = self.build_dev_auth_card(pad_x, y, card_w, true, mtm);
            doc.addSubview(&card);
            return y + h + 16.0;
        };

        // If user is upgrading an older read-only session to public_repo, keep their filled form
        // intact below while showing the Device Flow code card at the top.
        if !matches!(
            *self.ivars().github_auth_flow.borrow(),
            GitHubAuthFlow::Idle
        ) {
            let (card, h) = self.build_dev_auth_card(pad_x, y, card_w, true, mtm);
            doc.addSubview(&card);
            y += h + 18.0;
        }

        let draft = self.ivars().submit_draft.borrow().clone();
        let repos = self.ivars().github_repos.borrow().clone();
        let is_loading_repos = self.ivars().github_loading_repos.get();

        // Authentic macOS Sequoia System Settings Inset Grouped Form constants
        let row_h = 42.0;
        let inset_x = 16.0;
        let label_w = 152.0;
        let field_x = inset_x + label_w + 12.0;
        let field_w = card_w - field_x - inset_x;

        let add_row_divider = |card: &MistCardView, ry: f64| {
            let sep = MistCardView::new(
                CGRect::new(
                    CGPoint::new(inset_x, ry),
                    CGSize::new(card_w - inset_x * 2.0, 0.5),
                ),
                SurfaceStyle::Hairline,
                false,
                mtm,
            );
            card.addSubview(&sep);
        };

        let add_row_label = |card: &MistCardView, ry: f64, title: &str| {
            let lbl = make_label(title, 13.0, false, false, mtm);
            lbl.setFrame(CGRect::new(
                CGPoint::new(inset_x, ry + 12.0),
                CGSize::new(label_w, 18.0),
            ));
            card.addSubview(&lbl);
        };

        // -------------------------------------------------------------------
        // Group 1: Auto-Import Sources (GitHub Repo + Local .app Info.plist)
        // -------------------------------------------------------------------
        let sec1 = make_colored_label(
            lang.pick("自动导入", "AUTO-FILL"),
            12.0,
            true,
            &NSColor::secondaryLabelColor(),
            mtm,
        );
        sec1.setFrame(CGRect::new(
            CGPoint::new(pad_x + 12.0, y),
            CGSize::new(300.0, 16.0),
        ));
        doc.addSubview(&sec1);
        y += 22.0;

        let src_card = MistCardView::new(
            CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, row_h * 2.0)),
            SurfaceStyle::ElevatedCard,
            false,
            mtm,
        );
        // Row 0: GitHub repository picker
        add_row_label(
            &src_card,
            0.0,
            lang.pick("从 GitHub 仓库导入", "From GitHub Repo"),
        );

        let (repo_label, repo_is_placeholder) = if let Some(sel_idx) =
            self.ivars().selected_repo_idx.get()
            && let Some(r) = repos.get(sel_idx)
        {
            (r.full_name.clone(), false)
        } else if is_loading_repos {
            (
                lang.pick("正在同步公开仓库…", "Loading repositories…")
                    .to_string(),
                true,
            )
        } else if repos.is_empty() {
            (
                lang.pick(
                    "暂无公开仓库（可手动填写）",
                    "No public repos (fill manually)",
                )
                .to_string(),
                true,
            )
        } else {
            (
                lang.pick("选择公开仓库自动填充…", "Select a repository…")
                    .to_string(),
                true,
            )
        };
        let repo_picker = make_inline_picker_button(
            &repo_label,
            repo_is_placeholder,
            CGRect::new(CGPoint::new(field_x, 8.0), CGSize::new(field_w, 26.0)),
            target,
            objc2::sel!(hubOpenRepoPicker:),
            mtm,
        );
        src_card.addSubview(&repo_picker);

        // Row 1: Local .app bundle inspection (reads exact CFBundleIdentifier from Info.plist)
        add_row_divider(&src_card, row_h);
        add_row_label(
            &src_card,
            row_h,
            lang.pick("从本机 .app 读取", "From Local .app"),
        );
        let inspected_opt = self.ivars().last_inspected_app.borrow().clone();
        let (app_btn_title, app_btn_sym, app_btn_accent) = match inspected_opt {
            Some(ref label) => (label.as_str(), "checkmark.circle.fill", false),
            None => (
                lang.pick(
                    "选择 .app 自动识别 Bundle ID…",
                    "Choose .app to Read Bundle ID…",
                ),
                "folder",
                true,
            ),
        };
        let app_picker = make_inline_row_button(
            app_btn_title,
            app_btn_sym,
            app_btn_accent,
            CGRect::new(
                CGPoint::new(field_x, row_h + 8.0),
                CGSize::new(field_w, 26.0),
            ),
            target,
            objc2::sel!(hubPickLocalAppBundle:),
            mtm,
        );
        src_card.addSubview(&app_picker);
        doc.addSubview(&src_card);
        y += row_h * 2.0 + 7.0;

        let probe_opt = self.ivars().last_release_probe.borrow().clone();
        let is_probe_ok = probe_opt.as_ref().is_some_and(|s| s.starts_with('✓'));
        let probe_hint = probe_opt.unwrap_or_else(|| {
            lang.pick(
                "可直接选择本机已打包的 .app 自动读取精准 Bundle ID，也可从 GitHub 仓库导入链接并探测最新 Release。",
                "Pick a local .app bundle to auto-read its exact Bundle ID, or import a GitHub repo to fill metadata & probe releases.",
            )
            .to_string()
        });
        let probe_lbl = if is_probe_ok {
            make_colored_label(&probe_hint, 11.5, false, &NSColor::systemGreenColor(), mtm)
        } else {
            make_label(&probe_hint, 11.5, false, true, mtm)
        };
        probe_lbl.setFrame(CGRect::new(
            CGPoint::new(pad_x + 12.0, y),
            CGSize::new(card_w - 24.0, 16.0),
        ));
        doc.addSubview(&probe_lbl);
        y += 28.0;

        // -------------------------------------------------------------------
        // Group 2: App Information (7-row authentic macOS Inset Grouped Form)
        // -------------------------------------------------------------------
        let sec2 = make_colored_label(
            lang.pick("应用信息", "APP INFORMATION"),
            12.0,
            true,
            &NSColor::secondaryLabelColor(),
            mtm,
        );
        sec2.setFrame(CGRect::new(
            CGPoint::new(pad_x + 12.0, y),
            CGSize::new(300.0, 16.0),
        ));
        doc.addSubview(&sec2);
        y += 22.0;

        let info_h = row_h * 8.0;
        let info_card = MistCardView::new(
            CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, info_h)),
            SurfaceStyle::ElevatedCard,
            false,
            mtm,
        );

        // Row 0: App Name
        add_row_label(&info_card, 0.0, lang.pick("应用名称", "App Name"));
        let f_name = make_inline_form_field(
            &draft.name,
            lang.pick("例如 FerroTerm", "e.g. FerroTerm"),
            CGRect::new(CGPoint::new(field_x, 11.0), CGSize::new(field_w, 20.0)),
            mtm,
        );
        info_card.addSubview(&f_name);

        // Row 1: Author
        let r1 = row_h;
        add_row_divider(&info_card, r1);
        add_row_label(&info_card, r1, lang.pick("开发者 / 组织", "Author / Org"));
        let f_author = make_inline_form_field(
            &draft.author,
            session.display_name(),
            CGRect::new(CGPoint::new(field_x, r1 + 11.0), CGSize::new(field_w, 20.0)),
            mtm,
        );
        info_card.addSubview(&f_author);

        // Row 2: Category (window-clamped native inline picker)
        let r2 = row_h * 2.0;
        add_row_divider(&info_card, r2);
        add_row_label(&info_card, r2, lang.pick("商店分类", "Category"));
        let cat_title = match draft.category {
            AppCategory::System => lang.pick("系统工具", "System"),
            AppCategory::Media => lang.pick("媒体影像", "Media"),
            AppCategory::Developer => lang.pick("编程开发", "Developer"),
        };
        let f_cat = make_inline_picker_button(
            cat_title,
            false,
            CGRect::new(CGPoint::new(field_x, r2 + 8.0), CGSize::new(field_w, 26.0)),
            target,
            objc2::sel!(hubOpenCategoryPicker:),
            mtm,
        );
        info_card.addSubview(&f_cat);

        // Row 3: Bundle ID
        let r3 = row_h * 3.0;
        add_row_divider(&info_card, r3);
        add_row_label(&info_card, r3, "Bundle ID");
        let f_bid = make_inline_form_field(
            &draft.bundle_id,
            "dev.example.yourapp",
            CGRect::new(CGPoint::new(field_x, r3 + 11.0), CGSize::new(field_w, 20.0)),
            mtm,
        );
        info_card.addSubview(&f_bid);

        // Row 4: Repository URL
        let r4 = row_h * 4.0;
        add_row_divider(&info_card, r4);
        add_row_label(
            &info_card,
            r4,
            match draft.mode {
                SubmissionMode::GithubReleases => lang.pick("GitHub 仓库", "GitHub Repo"),
                _ => lang.pick("仓库或主页", "Repository URL"),
            },
        );
        let f_repo = make_inline_form_field(
            &draft.repo_url,
            "https://github.com/owner/repo",
            CGRect::new(CGPoint::new(field_x, r4 + 11.0), CGSize::new(field_w, 20.0)),
            mtm,
        );
        info_card.addSubview(&f_repo);

        // Row 5: Rust Stack
        let r5 = row_h * 5.0;
        add_row_divider(&info_card, r5);
        add_row_label(&info_card, r5, lang.pick("Rust 技术栈", "Rust Stack"));
        let f_stack = make_inline_form_field(
            &draft.rust_stack,
            "Rust · objc2 · AppKit",
            CGRect::new(CGPoint::new(field_x, r5 + 11.0), CGSize::new(field_w, 20.0)),
            mtm,
        );
        info_card.addSubview(&f_stack);

        // Row 6: Tagline
        let r6 = row_h * 6.0;
        add_row_divider(&info_card, r6);
        add_row_label(&info_card, r6, lang.pick("一句话简介", "Tagline"));
        let f_tag = make_inline_form_field(
            &draft.tagline,
            lang.pick(
                "简明说明它解决什么 macOS 痛点",
                "What macOS problem does it solve?",
            ),
            CGRect::new(CGPoint::new(field_x, r6 + 11.0), CGSize::new(field_w, 20.0)),
            mtm,
        );
        info_card.addSubview(&f_tag);

        // Row 7: Optional Icon URL
        let r7 = row_h * 7.0;
        add_row_divider(&info_card, r7);
        add_row_label(
            &info_card,
            r7,
            lang.pick("图标链接（可选）", "Icon URL (Optional)"),
        );
        let f_icon = make_inline_form_field(
            &draft.icon_url,
            lang.pick(
                "留空则自动从仓库或安装包提取 .app 原生图标",
                "Leave blank to auto-extract from repo or .app archive",
            ),
            CGRect::new(CGPoint::new(field_x, r7 + 11.0), CGSize::new(field_w, 20.0)),
            mtm,
        );
        info_card.addSubview(&f_icon);

        doc.addSubview(&info_card);
        y += info_h + 24.0;

        // -------------------------------------------------------------------
        // Group 3: Release Tracking (Progressive Disclosure Inset Group)
        // -------------------------------------------------------------------
        let sec3 = make_colored_label(
            lang.pick("版本追踪", "RELEASE TRACKING"),
            12.0,
            true,
            &NSColor::secondaryLabelColor(),
            mtm,
        );
        sec3.setFrame(CGRect::new(
            CGPoint::new(pad_x + 12.0, y),
            CGSize::new(300.0, 16.0),
        ));
        doc.addSubview(&sec3);
        y += 22.0;

        let is_auto_gh = draft.mode == SubmissionMode::GithubReleases;
        let rel_rows = if is_auto_gh { 2.0 } else { 3.0 };
        let rel_h = row_h * rel_rows;
        let rel_card = MistCardView::new(
            CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, rel_h)),
            SurfaceStyle::ElevatedCard,
            false,
            mtm,
        );

        add_row_label(&rel_card, 0.0, lang.pick("更新获取方式", "Tracking Mode"));
        let mode_title = match draft.mode {
            SubmissionMode::GithubReleases => {
                lang.pick("GitHub 自动追踪（推荐）", "GitHub Auto-Sync (Recommended)")
            }
            SubmissionMode::Ed25519Manifest => {
                lang.pick("Ed25519 签名清单 (latest.json)", "Ed25519 Signed Manifest")
            }
            SubmissionMode::VerifiedArchive => lang.pick(
                "单版本固定安装包 (.dmg / .zip)",
                "Fixed Archive (.dmg / .zip)",
            ),
        };
        let f_mode = make_inline_picker_button(
            mode_title,
            false,
            CGRect::new(CGPoint::new(field_x, 8.0), CGSize::new(field_w, 26.0)),
            target,
            objc2::sel!(hubOpenModePicker:),
            mtm,
        );
        rel_card.addSubview(&f_mode);

        let (f_dl, f_sha_opt) = if is_auto_gh {
            add_row_divider(&rel_card, row_h);
            add_row_label(&rel_card, row_h, lang.pick("资产匹配正则", "Asset Regex"));
            let f_dl = make_inline_form_field(
                &draft.asset_regex,
                DEFAULT_GITHUB_ASSET_REGEX,
                CGRect::new(
                    CGPoint::new(field_x, row_h + 11.0),
                    CGSize::new(field_w, 20.0),
                ),
                mtm,
            );
            rel_card.addSubview(&f_dl);
            (f_dl, None)
        } else {
            let (dl_lbl, dl_ph, sha_lbl, sha_ph) = match draft.mode {
                SubmissionMode::Ed25519Manifest => (
                    lang.pick("清单链接", "Manifest URL"),
                    "https://github.com/owner/repo/releases/latest/download/latest.json",
                    lang.pick("Ed25519 公钥", "Ed25519 Pubkey"),
                    "64-char lowercase hex",
                ),
                _ => (
                    lang.pick("安装包链接", "Archive URL"),
                    "https://github.com/owner/repo/releases/download/v0.1.0/App.dmg",
                    lang.pick("SHA-256 摘要", "SHA-256 Digest"),
                    "64-char lowercase hex",
                ),
            };
            add_row_divider(&rel_card, row_h);
            add_row_label(&rel_card, row_h, dl_lbl);
            let f_dl = make_inline_form_field(
                &draft.download_url,
                dl_ph,
                CGRect::new(
                    CGPoint::new(field_x, row_h + 11.0),
                    CGSize::new(field_w, 20.0),
                ),
                mtm,
            );
            rel_card.addSubview(&f_dl);

            add_row_divider(&rel_card, row_h * 2.0);
            add_row_label(&rel_card, row_h * 2.0, sha_lbl);
            let f_sha = make_inline_form_field(
                &draft.sha256,
                sha_ph,
                CGRect::new(
                    CGPoint::new(field_x, row_h * 2.0 + 11.0),
                    CGSize::new(field_w, 20.0),
                ),
                mtm,
            );
            rel_card.addSubview(&f_sha);
            (f_dl, Some(f_sha))
        };

        doc.addSubview(&rel_card);
        y += rel_h + 7.0;

        let mode_footer = if is_auto_gh {
            lang.pick(
                "无需手动填写版本号或 SHA-256：审核合并后注册表 CI 每 6 小时自动追踪最新 GitHub Release 并校验摘要。",
                "No manual version or SHA-256 needed: registry CI auto-tracks new Releases & computes SHA-256 every 6h.",
            )
        } else {
            lang.pick(
                "提交前客户端与注册表 CI 均执行 5 维防重校验，防止重复上架或 Bundle ID 冲突。",
                "Both MistHub and registry CI enforce 5-way duplicate prevention before listing.",
            )
        };
        let footer_lbl = make_label(mode_footer, 11.5, false, true, mtm);
        footer_lbl.setFrame(CGRect::new(
            CGPoint::new(pad_x + 12.0, y),
            CGSize::new(card_w - 24.0, 16.0),
        ));
        self.register_feedback_subtitle(
            "submit_issue",
            &footer_lbl,
            mode_footer.to_string(),
            lang.pick(
                "正在直接向 MistRipple/misthub-registry 提交上架申请…",
                "Submitting listing Issue directly to MistRipple/misthub-registry…",
            )
            .to_string(),
        );
        self.register_feedback_subtitle(
            "submit_pr",
            &footer_lbl,
            mode_footer.to_string(),
            lang.pick(
                "正在自动建分支、写入 apps/<id>.json 并发起 PR…",
                "Creating branch, writing apps/<id>.json, and opening PR…",
            )
            .to_string(),
        );
        doc.addSubview(&footer_lbl);
        y += 28.0;

        // Inline success strip when an in-app direct submission has completed (zero modal alert)
        if let Some(res) = self.ivars().last_submission_result.borrow().clone() {
            let banner = MistCardView::new(
                CGRect::new(CGPoint::new(pad_x, y), CGSize::new(card_w, 44.0)),
                SurfaceStyle::Pill {
                    r: 0.16,
                    g: 0.72,
                    b: 0.36,
                    alpha: 0.11,
                },
                false,
                mtm,
            );
            let done_msg = match (lang, res.is_pr) {
                (Lang::Zh, true) => {
                    format!(
                        "✓ 已在客户端直接创建 PR #{}（无需网页操作，等待 CI 自动校验）",
                        res.number
                    )
                }
                (Lang::Zh, false) => {
                    format!(
                        "✓ 已在客户端直接提交上架申请 #{}（无需网页操作）",
                        res.number
                    )
                }
                (Lang::En, true) => {
                    format!(
                        "✓ Pull Request #{} created directly from MistHub (CI validating)",
                        res.number
                    )
                }
                (Lang::En, false) => {
                    format!(
                        "✓ Submission Issue #{} created directly from MistHub",
                        res.number
                    )
                }
            };
            let done_lbl =
                make_colored_label(&done_msg, 12.5, true, &NSColor::systemGreenColor(), mtm);
            done_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            done_lbl.setFrame(CGRect::new(
                CGPoint::new(14.0, 13.0),
                CGSize::new(card_w - 134.0, 18.0),
            ));
            banner.addSubview(&done_lbl);

            let open_btn = MistCapsuleButton::new(
                lang.pick("查看进度 ↗", "View ↗"),
                CGRect::new(CGPoint::new(card_w - 110.0, 8.0), CGSize::new(96.0, 28.0)),
                CapsuleTone::SoftNeutral,
                12.0,
                0,
                target,
                objc2::sel!(hubOpenLastSubmission:),
                mtm,
            );
            banner.addSubview(&open_btn);
            doc.addSubview(&banner);
            y += 56.0;
        }

        // -------------------------------------------------------------------
        // Native macOS Bottom Action Row (secondary left, direct in-app CTAs right)
        // -------------------------------------------------------------------
        let is_submitting = self.ivars().is_submitting_app.get();
        self.mount_three_state_capsule(
            doc,
            "copy_submission",
            lang.pick("复制清单 JSON", "Copy JSON"),
            CGRect::new(CGPoint::new(pad_x, y), CGSize::new(114.0, 30.0)),
            CapsuleTone::SoftNeutral,
            12.0,
            0,
            true,
            target,
            objc2::sel!(hubCopySubmissionTemplate:),
            mtm,
        );

        let submit_w = 136.0;
        let pr_w = 118.0;
        let submit_x = pad_x + card_w - submit_w;
        let pr_x = submit_x - 10.0 - pr_w;

        self.mount_three_state_capsule(
            doc,
            "submit_pr",
            lang.pick("一键提 PR", "Create PR"),
            CGRect::new(CGPoint::new(pr_x, y), CGSize::new(pr_w, 30.0)),
            CapsuleTone::SoftNeutral,
            12.0,
            0,
            !is_submitting,
            target,
            objc2::sel!(hubSubmitViaPr:),
            mtm,
        );

        self.mount_three_state_capsule(
            doc,
            "submit_issue",
            lang.pick("提交上架申请", "Submit App"),
            CGRect::new(CGPoint::new(submit_x, y), CGSize::new(submit_w, 30.0)),
            CapsuleTone::PrimaryAccent,
            12.0,
            0,
            !is_submitting,
            target,
            objc2::sel!(hubSubmitViaIssue:),
            mtm,
        );

        *self.ivars().submit_form_refs.borrow_mut() = Some(SubmitFormRefs {
            name: f_name,
            author: f_author,
            bundle_id: f_bid,
            icon_url: f_icon,
            repo_url: f_repo,
            download_url: f_dl,
            sha256: f_sha_opt,
            rust_stack: f_stack,
            tagline: f_tag,
        });

        y + 42.0
    }
}
