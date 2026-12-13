use super::*;

impl HubWindowController {
    pub(in super::super) fn capture_submit_draft(&self) -> SubmissionDraft {
        let prev = self.ivars().submit_draft.borrow().clone();
        if let Some(ref refs) = *self.ivars().submit_form_refs.borrow() {
            let mode = prev.mode;
            let cat = prev.category;
            let dl_input = refs.download_url.stringValue().to_string();
            let (asset_regex, download_url) = if prev.mode == SubmissionMode::GithubReleases {
                (dl_input, prev.download_url.clone())
            } else {
                (prev.asset_regex.clone(), dl_input)
            };
            let sha256 = if prev.mode == SubmissionMode::GithubReleases {
                prev.sha256.clone()
            } else if let Some(ref f_sha) = refs.sha256 {
                f_sha.stringValue().to_string()
            } else {
                prev.sha256.clone()
            };
            let github_handle = self
                .ivars()
                .github_session
                .borrow()
                .as_ref()
                .map(|s| s.login.clone())
                .unwrap_or_default();
            let draft = SubmissionDraft {
                mode,
                id: String::new(),
                name: refs.name.stringValue().to_string(),
                author: refs.author.stringValue().to_string(),
                github_handle,
                category: cat,
                bundle_id: refs.bundle_id.stringValue().to_string(),
                app_bundle_name: prev.app_bundle_name.clone(),
                icon_url: refs.icon_url.stringValue().to_string(),
                rust_stack: refs.rust_stack.stringValue().to_string(),
                repo_url: refs.repo_url.stringValue().to_string(),
                asset_regex,
                download_url,
                sha256,
                tagline: refs.tagline.stringValue().to_string(),
            };
            *self.ivars().submit_draft.borrow_mut() = draft.clone();
            return draft;
        }
        prev
    }

    pub(in super::super) fn ensure_github_signed_in_for_submit(&self, lang: Lang) -> bool {
        if self.ivars().github_session.borrow().is_some() {
            return true;
        }
        if let Some(mtm) = MainThreadMarker::new() {
            let start = confirm_alert(
                lang.pick("提交应用前需先登录 GitHub", "Sign in with GitHub to Submit"),
                lang.pick(
                    "普通下载和更新无需登录；提交新应用需通过 GitHub 授权（read:user + public_repo），用于在 MistHub 客户端内直接创建上架申请或 PR，无需跳转网页。",
                    "Downloading and updating apps never requires sign-in. Submitting an app uses GitHub sign-in (read:user + public_repo) to create submissions or PRs directly inside MistHub.",
                ),
                lang.pick("使用 GitHub 登录", "Sign in with GitHub"),
                lang.pick("取消", "Cancel"),
                NSAlertStyle::Informational,
                mtm,
            );
            if start {
                self.start_github_device_login();
            }
        }
        false
    }

    pub(super) fn prompt_upgrade_github_submit_scope(&self, lang: Lang) {
        if let Some(mtm) = MainThreadMarker::new() {
            let reauth = confirm_alert(
                lang.pick(
                    "升级 GitHub 授权以支持应用内一键提交",
                    "Upgrade GitHub Authorization for Direct Submit",
                ),
                lang.pick(
                    "当前登录令牌仅包含旧版只读权限（read:user）。完成一次授权升级（添加 public_repo）后，即可直接在 MistHub 内一键创建上架申请或自动提 PR，无需跳转网页操作。\n\n你已填写的表单内容会自动保留。",
                    "Your current GitHub token only has legacy read-only scope (read:user). Re-authorizing with public_repo enables 1-click direct Issue & PR submission inside MistHub.\n\nYour filled form fields will be preserved.",
                ),
                lang.pick("升级授权", "Upgrade Authorization"),
                lang.pick("取消", "Cancel"),
                NSAlertStyle::Informational,
                mtm,
            );
            if reauth {
                self.start_github_device_login();
            }
        }
    }

    pub(in super::super) fn submit_app_direct_async(&self, via_pr: bool) {
        if self.ivars().is_submitting_app.get() {
            return;
        }
        let lang = self.ivars().lang.get();
        if !self.ensure_github_signed_in_for_submit(lang) {
            return;
        }
        let draft = self.capture_submit_draft();
        if let Err(err) = draft.validate(lang) {
            self.show_toast(&err, ToastTone::Warning);
            return;
        }
        if let Err(dup) = draft.check_duplicates(&self.ivars().catalog.borrow(), lang) {
            if let Some(mtm) = MainThreadMarker::new() {
                show_alert(
                    lang.pick("已阻止重复上架", "Duplicate Submission Blocked"),
                    &dup,
                    NSAlertStyle::Warning,
                    lang.pick("知道了", "OK"),
                    mtm,
                );
            }
            return;
        }
        let Some(session) = self.ivars().github_session.borrow().clone() else {
            return;
        };
        if !session.scopes.is_empty() && !session.has_submit_scope() {
            self.prompt_upgrade_github_submit_scope(lang);
            return;
        }

        let fb_key = if via_pr { "submit_pr" } else { "submit_issue" };
        self.ivars().is_submitting_app.set(true);
        self.set_feedback_loading(fb_key);
        let started = std::time::Instant::now();
        let token = session.access_token;
        let login = session.login;
        let draft_for_fallback = draft.clone();

        std::thread::spawn(move || {
            let outcome = if via_pr {
                submit_registry_pr_direct(&token, &login, &draft)
            } else {
                submit_registry_issue_direct(&token, &draft)
            };
            ensure_min_loading_ms(started, 420);
            DispatchQueue::main().exec_async(move || {
                ACTIVE_CONTROLLER.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow() {
                        ctrl.ivars().is_submitting_app.set(false);
                        let lang = ctrl.ivars().lang.get();
                        match outcome {
                            Ok(res) => {
                                let num = res.number;
                                *ctrl.ivars().last_submission_result.borrow_mut() =
                                    Some(res.clone());
                                let done_pill = match (lang, via_pr) {
                                    (Lang::Zh, true) => format!("✓ PR #{num}"),
                                    (Lang::Zh, false) => format!("✓ 已提交 #{num}"),
                                    (Lang::En, true) => format!("✓ PR #{num}"),
                                    (Lang::En, false) => format!("✓ #{num} Sent"),
                                };
                                ctrl.set_feedback_confirmed(fb_key, Some(done_pill), 1800);
                                ctrl.rebuild_ui();
                                let toast = match (lang, via_pr) {
                                    (Lang::Zh, true) => format!(
                                        "已直接创建 PR #{num}，无需网页操作（等待注册表 CI 自动校验）"
                                    ),
                                    (Lang::Zh, false) => {
                                        format!("上架申请 #{num} 已直接提交成功，无需网页操作")
                                    }
                                    (Lang::En, true) => {
                                        format!("Pull Request #{num} created directly from MistHub")
                                    }
                                    (Lang::En, false) => {
                                        format!("Submission #{num} created directly from MistHub")
                                    }
                                };
                                ctrl.show_toast(&toast, ToastTone::Success);
                            }
                            Err(DirectSubmitError::MissingScope) => {
                                ctrl.clear_feedback(fb_key);
                                ctrl.prompt_upgrade_github_submit_scope(lang);
                            }
                            Err(DirectSubmitError::Unauthorized) => {
                                ctrl.clear_feedback(fb_key);
                                if let Some(mtm) = MainThreadMarker::new() {
                                    let reauth = confirm_alert(
                                        lang.pick("GitHub 登录已失效", "GitHub Session Expired"),
                                        lang.pick(
                                            "你的 GitHub 授权已失效，重新登录后即可继续直接提交（表单内容已保留）。",
                                            "Your GitHub token has expired. Sign in again to submit directly (your form is preserved).",
                                        ),
                                        lang.pick("重新登录", "Sign in Again"),
                                        lang.pick("取消", "Cancel"),
                                        NSAlertStyle::Warning,
                                        mtm,
                                    );
                                    if reauth {
                                        ctrl.start_github_device_login();
                                    }
                                }
                            }
                            Err(DirectSubmitError::Api(err)) => {
                                ctrl.clear_feedback(fb_key);
                                if let Some(mtm) = MainThreadMarker::new() {
                                    let open_web = !confirm_alert(
                                        lang.pick("直接提交失败", "Direct Submission Failed"),
                                        &match lang {
                                            Lang::Zh => format!(
                                                "无法通过 GitHub API 直接提交：{err}\n\n你可以稍后重试，或点击「改用网页提交」作为备选。"
                                            ),
                                            Lang::En => format!(
                                                "Could not submit via GitHub API: {err}\n\nRetry later or fall back to opening GitHub in your browser."
                                            ),
                                        },
                                        lang.pick("好", "OK"),
                                        lang.pick("改用网页提交", "Open in Browser"),
                                        NSAlertStyle::Warning,
                                        mtm,
                                    );
                                    if open_web {
                                        let fallback_url = if via_pr {
                                            draft_for_fallback.build_github_new_pr_file_url()
                                        } else {
                                            draft_for_fallback.build_github_issue_url()
                                        };
                                        let _ = open_external_url(&fallback_url);
                                    }
                                }
                            }
                        }
                    }
                });
            });
        });
    }
}
