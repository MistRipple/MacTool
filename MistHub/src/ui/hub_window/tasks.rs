use super::*;

/// Ensures very fast background tasks (< 100ms) remain in the native spinning Loading state
/// for at least ~420ms so users clearly perceive the action ran without a jarring sub-frame flash.
fn ensure_min_loading_ms(started: std::time::Instant, min_ms: u64) {
    let min_dur = Duration::from_millis(min_ms);
    let elapsed = started.elapsed();
    if elapsed < min_dur {
        std::thread::sleep(min_dur - elapsed);
    }
}

impl HubWindowController {
    pub(super) fn feedback_state(&self, key: &str) -> InlineFeedbackState {
        self.ivars()
            .inline_feedback
            .borrow()
            .get(key)
            .cloned()
            .unwrap_or(InlineFeedbackState::Idle)
    }

    pub(super) fn register_feedback_slot(&self, key: &str, slot: &Retained<InlineFeedbackSlot>) {
        self.ivars()
            .feedback_slots
            .borrow_mut()
            .entry(key.to_string())
            .or_default()
            .push(slot.clone());
    }

    pub(super) fn register_feedback_subtitle(
        &self,
        key: &str,
        label: &Retained<NSTextField>,
        idle_text: String,
        loading_text: String,
    ) {
        self.ivars()
            .feedback_subtitles
            .borrow_mut()
            .entry(key.to_string())
            .or_default()
            .push((label.clone(), idle_text, loading_text));
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn mount_three_state_capsule(
        &self,
        parent: &NSView,
        key: &str,
        idle_title: &str,
        frame: CGRect,
        tone: CapsuleTone,
        font_size: f64,
        tag: isize,
        enabled: bool,
        target: &AnyObject,
        action: objc2::runtime::Sel,
        mtm: MainThreadMarker,
    ) {
        let state = self.feedback_state(key);
        let slot = InlineFeedbackSlot::new_capsule(
            idle_title, frame, tone, font_size, tag, enabled, &state, target, action, mtm,
        );
        parent.addSubview(&slot);
        self.register_feedback_slot(key, &slot);
    }

    fn apply_feedback_visuals(&self, key: &str, state: &InlineFeedbackState) {
        if let Some(slots) = self.ivars().feedback_slots.borrow().get(key) {
            for slot in slots {
                slot.apply_state(state);
            }
        }
        if let Some(subs) = self.ivars().feedback_subtitles.borrow().get(key) {
            let is_loading = matches!(state, InlineFeedbackState::Loading);
            for (lbl, idle_txt, loading_txt) in subs {
                let txt = if is_loading { loading_txt } else { idle_txt };
                lbl.setStringValue(&NSString::from_str(txt));
            }
        }
    }

    pub(super) fn set_feedback_loading(&self, key: &str) {
        let state = InlineFeedbackState::Loading;
        self.ivars()
            .inline_feedback
            .borrow_mut()
            .insert(key.to_string(), state.clone());
        self.apply_feedback_visuals(key, &state);
    }

    pub(super) fn clear_feedback(&self, key: &str) {
        self.ivars().inline_feedback.borrow_mut().remove(key);
        self.apply_feedback_visuals(key, &InlineFeedbackState::Idle);
    }

    /// Transitions a feedback slot to its green `Confirmed` state purely in-place (`setHidden`,
    /// zero page rebuild) and auto-restores to `Idle` after `restore_ms` using a monotonic
    /// sequence counter to prevent overlapping-click races.
    pub(super) fn set_feedback_confirmed(&self, key: &str, label: Option<String>, restore_ms: u64) {
        let seq = self.ivars().feedback_gen.get().wrapping_add(1);
        self.ivars().feedback_gen.set(seq);
        let state = InlineFeedbackState::Confirmed { seq, label };
        self.ivars()
            .inline_feedback
            .borrow_mut()
            .insert(key.to_string(), state.clone());
        self.apply_feedback_visuals(key, &state);

        let key_owned = key.to_string();
        let when = DispatchTime::NOW.time((restore_ms as i64) * 1_000_000);
        let _ = DispatchQueue::main().after(when, move || {
            ACTIVE_CONTROLLER.with(|cell| {
                if let Some(ref ctrl) = *cell.borrow() {
                    let should_clear = matches!(
                        ctrl.ivars().inline_feedback.borrow().get(&key_owned),
                        Some(InlineFeedbackState::Confirmed { seq: s, .. }) if *s == seq
                    );
                    if should_clear {
                        ctrl.ivars().inline_feedback.borrow_mut().remove(&key_owned);
                        ctrl.apply_feedback_visuals(&key_owned, &InlineFeedbackState::Idle);
                    }
                }
            });
        });
    }

    pub(super) fn clear_store_cache_async(&self) {
        if matches!(
            self.feedback_state("clear_cache"),
            InlineFeedbackState::Loading
        ) {
            return;
        }
        self.set_feedback_loading("clear_cache");

        let started = std::time::Instant::now();
        std::thread::spawn(move || {
            let res = clear_store_cache();
            ensure_min_loading_ms(started, 420);
            DispatchQueue::main().exec_async(move || {
                ACTIVE_CONTROLLER.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow() {
                        let lang = ctrl.ivars().lang.get();
                        match res {
                            Ok(freed) => {
                                clear_app_icon_cache();
                                ctrl.set_feedback_confirmed(
                                    "clear_cache",
                                    Some(lang.pick("✓ 已清理", "✓ Cleared").to_string()),
                                    1350,
                                );
                                ctrl.rebuild_ui();
                                ctrl.show_toast(
                                    &match lang {
                                        Lang::Zh => format!(
                                            "已清理商店缓存，共释放 {}",
                                            format_file_size(freed)
                                        ),
                                        Lang::En => format!(
                                            "Cleared store cache ({} freed)",
                                            format_file_size(freed)
                                        ),
                                    },
                                    ToastTone::Success,
                                );
                            }
                            Err(e) => {
                                ctrl.clear_feedback("clear_cache");
                                if let Some(mtm) = MainThreadMarker::new() {
                                    show_alert(
                                        lang.pick("清理缓存失败", "Failed to Clear Cache"),
                                        &e,
                                        NSAlertStyle::Warning,
                                        lang.pick("好", "OK"),
                                        mtm,
                                    );
                                }
                            }
                        }
                    }
                });
            });
        });
    }
    pub(super) fn apply_inspected_local_app_bundle(&self, path: &std::path::Path) {
        let lang = self.ivars().lang.get();
        let info = match inspect_app_bundle_for_submission(path) {
            Ok(i) => i,
            Err(err) => {
                self.show_toast(&err, ToastTone::Warning);
                return;
            }
        };

        let existing = self
            .ivars()
            .catalog
            .borrow()
            .iter()
            .find(|s| s.bundle_id.eq_ignore_ascii_case(&info.bundle_id))
            .map(|s| s.name.clone());

        let mut draft = self.capture_submit_draft();
        draft.bundle_id = info.bundle_id.clone();
        draft.app_bundle_name = info.bundle_name.clone();
        if draft.name.trim().is_empty() || self.ivars().selected_repo_idx.get().is_none() {
            draft.name = info.display_name.clone();
        }
        *self.ivars().submit_draft.borrow_mut() = draft;
        *self.ivars().last_inspected_app.borrow_mut() =
            Some(format!("{} · {}", info.bundle_name, info.bundle_id));

        let sign_note = if info.is_signed {
            lang.pick("签名有效", "Signed")
        } else {
            lang.pick("未签名或签名异常", "Unsigned")
        };
        let ext_note = match (&info.finder_sync_ext_id, lang) {
            (Some(eid), Lang::Zh) => format!(" · 访达扩展 {eid}"),
            (Some(eid), Lang::En) => format!(" · FinderSync {eid}"),
            (None, _) => String::new(),
        };
        let min_note = match (&info.min_macos, lang) {
            (Some(v), Lang::Zh) => format!(" · macOS {v}+"),
            (Some(v), Lang::En) => format!(" · macOS {v}+"),
            (None, _) => String::new(),
        };

        let summary = if let Some(ref listed_name) = existing {
            match lang {
                Lang::Zh => format!(
                    "已读取 {}（{}），但该 Bundle ID 已上架为「{listed_name}」，提交时将被防重拦截",
                    info.bundle_name, info.bundle_id
                ),
                Lang::En => format!(
                    "Read {} ({}), but this Bundle ID is already listed as {listed_name}",
                    info.bundle_name, info.bundle_id
                ),
            }
        } else {
            match lang {
                Lang::Zh => format!(
                    "✓ 已读取 {} · Bundle ID: {} · v{}（{sign_note}{min_note}{ext_note}）",
                    info.bundle_name, info.bundle_id, info.version
                ),
                Lang::En => format!(
                    "✓ Inspected {} · Bundle ID: {} · v{} ({sign_note}{min_note}{ext_note})",
                    info.bundle_name, info.bundle_id, info.version
                ),
            }
        };

        *self.ivars().last_release_probe.borrow_mut() = Some(summary.clone());
        self.rebuild_ui();
        self.show_toast(
            &summary,
            if existing.is_some() {
                ToastTone::Warning
            } else {
                ToastTone::Success
            },
        );
    }

    pub(super) fn run_health_scan_async(&self, interactive: bool) {
        if self.ivars().is_scanning_health.get() {
            return;
        }
        self.ivars().is_scanning_health.set(true);
        if interactive {
            self.set_feedback_loading("health_scan");
        }
        let specs = self.ivars().catalog.borrow().clone();
        let local_map = self.ivars().local_apps.borrow().clone();

        let started = std::time::Instant::now();
        std::thread::spawn(move || {
            let reports = diagnose_all_installed_apps(&specs, &local_map);
            if interactive {
                ensure_min_loading_ms(started, 420);
            }
            DispatchQueue::main().exec_async(move || {
                ACTIVE_CONTROLLER.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow() {
                        ctrl.ivars().is_scanning_health.set(false);
                        let unhealthy = reports.iter().filter(|r| !r.is_healthy()).count();
                        let total = reports.len();
                        *ctrl.ivars().health_reports.borrow_mut() = reports;
                        if interactive {
                            let lang = ctrl.ivars().lang.get();
                            ctrl.set_feedback_confirmed(
                                "health_scan",
                                Some(lang.pick("✓ 已完成", "✓ Done").to_string()),
                                1350,
                            );
                            if ctrl.ivars().active_tab.get() == NavTab::Settings {
                                ctrl.rebuild_ui();
                            }
                            if unhealthy == 0 {
                                ctrl.show_toast(
                                    &match lang {
                                        Lang::Zh => format!(
                                            "检测完成：共 {total} 款已安装应用，全部可正常打开"
                                        ),
                                        Lang::En => format!(
                                            "Scan complete: all {total} installed app(s) are healthy"
                                        ),
                                    },
                                    ToastTone::Success,
                                );
                            } else {
                                ctrl.show_toast(
                                    &match lang {
                                        Lang::Zh => format!(
                                            "检测到 {unhealthy} 款应用存在隔离标记或签名异常，可一键修复"
                                        ),
                                        Lang::En => format!(
                                            "Found {unhealthy} app(s) with quarantine or signature issues"
                                        ),
                                    },
                                    ToastTone::Warning,
                                );
                            }
                        } else if ctrl.ivars().active_tab.get() == NavTab::Settings {
                            ctrl.rebuild_ui();
                        }
                    }
                });
            });
        });
    }

    pub(super) fn capture_submit_draft(&self) -> SubmissionDraft {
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

    pub(super) fn ensure_github_signed_in_for_submit(&self, lang: Lang) -> bool {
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

    fn prompt_upgrade_github_submit_scope(&self, lang: Lang) {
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

    pub(super) fn submit_app_direct_async(&self, via_pr: bool) {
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

    pub(super) fn start_github_device_login(&self) {
        if !matches!(
            *self.ivars().github_auth_flow.borrow(),
            GitHubAuthFlow::Idle
        ) {
            return;
        }
        *self.ivars().github_auth_flow.borrow_mut() = GitHubAuthFlow::RequestingCode;
        self.rebuild_ui();

        std::thread::spawn(move || {
            let dc = match request_device_code() {
                Ok(c) => c,
                Err(err) => {
                    DispatchQueue::main().exec_async(move || {
                        ACTIVE_CONTROLLER.with(|cell| {
                            if let Some(ref ctrl) = *cell.borrow() {
                                *ctrl.ivars().github_auth_flow.borrow_mut() = GitHubAuthFlow::Idle;
                                ctrl.rebuild_ui();
                                ctrl.show_toast(&err, ToastTone::Warning);
                            }
                        });
                    });
                    return;
                }
            };

            let cancelled = Arc::new(AtomicBool::new(false));
            let dc_for_ui = dc.clone();
            let cancel_for_ui = Arc::clone(&cancelled);
            DispatchQueue::main().exec_async(move || {
                ACTIVE_CONTROLLER.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow() {
                        let lang = ctrl.ivars().lang.get();
                        let _ = copy_text_to_pasteboard(&dc_for_ui.user_code);
                        let _ = open_external_url(&dc_for_ui.verification_uri);
                        *ctrl.ivars().github_auth_flow.borrow_mut() =
                            GitHubAuthFlow::AwaitingApproval {
                                code: dc_for_ui.clone(),
                                cancelled: cancel_for_ui,
                            };
                        ctrl.rebuild_ui();
                        let msg = match lang {
                            Lang::Zh => format!(
                                "授权码 {} 已自动复制！请在浏览器粘贴并授权",
                                dc_for_ui.user_code
                            ),
                            Lang::En => format!(
                                "Code {} copied! Paste & authorize in your browser",
                                dc_for_ui.user_code
                            ),
                        };
                        ctrl.show_toast(&msg, ToastTone::Info);
                    }
                });
            });

            // Poll GitHub Device Flow until authorized, denied, expired, or cancelled
            let started = std::time::Instant::now();
            let max_wait = Duration::from_secs(dc.expires_in.clamp(60, 900));
            let mut interval_secs = dc.interval.max(5);

            loop {
                let sleep_steps = (interval_secs * 2).max(2);
                for _ in 0..sleep_steps {
                    if cancelled.load(Ordering::SeqCst) || started.elapsed() >= max_wait {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(500));
                }
                if cancelled.load(Ordering::SeqCst) {
                    return;
                }

                match poll_device_token(&dc.device_code) {
                    DevicePollOutcome::Pending => continue,
                    DevicePollOutcome::SlowDown(next_iv) => {
                        interval_secs = next_iv.max(interval_secs + 5);
                        continue;
                    }
                    DevicePollOutcome::Authorized(token) => {
                        match fetch_authenticated_session(&token) {
                            Ok(session) => {
                                let _ = save_github_session(&session);
                                let _ = fetch_avatar_to_cache(&session.avatar_url, &session.login);
                                let repos = fetch_user_public_repos(&session).unwrap_or_default();
                                DispatchQueue::main().exec_async(move || {
                                    ACTIVE_CONTROLLER.with(|cell| {
                                        if let Some(ref ctrl) = *cell.borrow() {
                                            let lang = ctrl.ivars().lang.get();
                                            let login = session.login.clone();
                                            invalidate_github_avatar_cache(&login);
                                            let repo_cnt = repos.len();
                                            {
                                                let mut draft = ctrl.ivars().submit_draft.borrow_mut();
                                                draft.github_handle = session.login.clone();
                                                if draft.author.trim().is_empty() {
                                                    draft.author = session.display_name().to_string();
                                                }
                                            }
                                            *ctrl.ivars().github_session.borrow_mut() = Some(session);
                                            *ctrl.ivars().github_repos.borrow_mut() = repos;
                                            ctrl.ivars().github_loading_repos.set(false);
                                            *ctrl.ivars().github_auth_flow.borrow_mut() =
                                                GitHubAuthFlow::Idle;
                                            ctrl.rebuild_ui();
                                            let msg = match lang {
                                                Lang::Zh => format!(
                                                    "GitHub 登录成功：欢迎 @{login}，已自动加载 {repo_cnt} 个公开仓库"
                                                ),
                                                Lang::En => format!(
                                                    "Signed in as @{login}; loaded {repo_cnt} public repo(s)"
                                                ),
                                            };
                                            ctrl.show_toast(&msg, ToastTone::Success);
                                        }
                                    });
                                });
                            }
                            Err(e) => {
                                DispatchQueue::main().exec_async(move || {
                                    ACTIVE_CONTROLLER.with(|cell| {
                                        if let Some(ref ctrl) = *cell.borrow() {
                                            *ctrl.ivars().github_auth_flow.borrow_mut() =
                                                GitHubAuthFlow::Idle;
                                            ctrl.rebuild_ui();
                                            ctrl.show_toast(&e, ToastTone::Warning);
                                        }
                                    });
                                });
                            }
                        }
                        return;
                    }
                    DevicePollOutcome::Expired => {
                        DispatchQueue::main().exec_async(move || {
                            ACTIVE_CONTROLLER.with(|cell| {
                                if let Some(ref ctrl) = *cell.borrow() {
                                    let lang = ctrl.ivars().lang.get();
                                    *ctrl.ivars().github_auth_flow.borrow_mut() =
                                        GitHubAuthFlow::Idle;
                                    ctrl.rebuild_ui();
                                    ctrl.show_toast(
                                        lang.pick(
                                            "GitHub 授权码已过期，请重新发起登录",
                                            "GitHub device code expired; please sign in again",
                                        ),
                                        ToastTone::Warning,
                                    );
                                }
                            });
                        });
                        return;
                    }
                    DevicePollOutcome::Denied => {
                        DispatchQueue::main().exec_async(move || {
                            ACTIVE_CONTROLLER.with(|cell| {
                                if let Some(ref ctrl) = *cell.borrow() {
                                    let lang = ctrl.ivars().lang.get();
                                    *ctrl.ivars().github_auth_flow.borrow_mut() =
                                        GitHubAuthFlow::Idle;
                                    ctrl.rebuild_ui();
                                    ctrl.show_toast(
                                        lang.pick(
                                            "你取消了 GitHub 授权",
                                            "GitHub authorization was declined",
                                        ),
                                        ToastTone::Info,
                                    );
                                }
                            });
                        });
                        return;
                    }
                    DevicePollOutcome::Error(err) => {
                        DispatchQueue::main().exec_async(move || {
                            ACTIVE_CONTROLLER.with(|cell| {
                                if let Some(ref ctrl) = *cell.borrow() {
                                    *ctrl.ivars().github_auth_flow.borrow_mut() =
                                        GitHubAuthFlow::Idle;
                                    ctrl.rebuild_ui();
                                    ctrl.show_toast(&err, ToastTone::Warning);
                                }
                            });
                        });
                        return;
                    }
                }
            }
        });
    }

    pub(super) fn refresh_github_profile_and_repos_async(&self, interactive: bool) {
        let Some(existing) = self.ivars().github_session.borrow().clone() else {
            return;
        };
        if self.ivars().github_loading_repos.get() {
            return;
        }
        self.ivars().github_loading_repos.set(true);
        if interactive {
            self.set_feedback_loading("github_sync");
        }

        let token = existing.access_token.clone();
        let started = std::time::Instant::now();
        std::thread::spawn(move || {
            let res = fetch_authenticated_session(&token).map(|session| {
                let _ = save_github_session(&session);
                let _ = fetch_avatar_to_cache(&session.avatar_url, &session.login);
                let repos = fetch_user_public_repos(&session).unwrap_or_default();
                (session, repos)
            });
            if interactive {
                ensure_min_loading_ms(started, 420);
            }

            DispatchQueue::main().exec_async(move || {
                ACTIVE_CONTROLLER.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow() {
                        ctrl.ivars().github_loading_repos.set(false);
                        let lang = ctrl.ivars().lang.get();
                        match res {
                            Ok((session, repos)) => {
                                let cnt = repos.len();
                                invalidate_github_avatar_cache(&session.login);
                                {
                                    let prev_disp =
                                        ctrl.ivars().github_session.borrow().as_ref().map(|s| {
                                            (s.display_name().to_string(), s.login.clone())
                                        });
                                    let mut draft = ctrl.ivars().submit_draft.borrow_mut();
                                    let should_update_author = draft.author.trim().is_empty()
                                        || prev_disp.as_ref().is_some_and(|(d, l)| {
                                            draft.author == *d || draft.author == *l
                                        });
                                    if should_update_author {
                                        draft.author = session.display_name().to_string();
                                    }
                                    draft.github_handle = session.login.clone();
                                }
                                *ctrl.ivars().github_session.borrow_mut() = Some(session);
                                *ctrl.ivars().github_repos.borrow_mut() = repos;
                                if interactive {
                                    ctrl.set_feedback_confirmed(
                                        "github_sync",
                                        Some(lang.pick("✓ 已同步", "✓ Synced").to_string()),
                                        1350,
                                    );
                                    ctrl.rebuild_ui();
                                    ctrl.show_toast(
                                        &match lang {
                                            Lang::Zh => {
                                                format!("已同步 GitHub 账号与 {cnt} 个公开仓库")
                                            }
                                            Lang::En => {
                                                format!(
                                                    "Synced GitHub profile & {cnt} public repo(s)"
                                                )
                                            }
                                        },
                                        ToastTone::Success,
                                    );
                                } else {
                                    ctrl.rebuild_ui();
                                }
                            }
                            Err(e) if e == "UNAUTHORIZED" => {
                                ctrl.clear_feedback("github_sync");
                                if let Some(prev) = ctrl.ivars().github_session.borrow().as_ref() {
                                    invalidate_github_avatar_cache(&prev.login);
                                }
                                clear_github_session();
                                *ctrl.ivars().github_session.borrow_mut() = None;
                                ctrl.ivars().github_repos.borrow_mut().clear();
                                ctrl.rebuild_ui();
                                if interactive {
                                    ctrl.show_toast(
                                        lang.pick(
                                            "GitHub 授权已失效，请重新登录",
                                            "GitHub token expired; please sign in again",
                                        ),
                                        ToastTone::Warning,
                                    );
                                }
                            }
                            Err(e) => {
                                ctrl.clear_feedback("github_sync");
                                ctrl.rebuild_ui();
                                if interactive {
                                    ctrl.show_toast(&e, ToastTone::Warning);
                                }
                            }
                        }
                    }
                });
            });
        });
    }

    pub(super) fn sync_search_placeholder(&self) {
        let lang = self.ivars().lang.get();
        let placeholder = lang.pick("搜索", "Search");
        self.ivars()
            .search_field
            .setPlaceholderString(Some(&NSString::from_str(placeholder)));
    }

    pub(super) fn on_search_changed(&self) {
        let query = self.ivars().search_field.stringValue().to_string();
        let changed = {
            let mut q = self.ivars().search_query.borrow_mut();
            if *q == query {
                false
            } else {
                *q = query;
                true
            }
        };
        if !changed {
            return;
        }
        *self.ivars().selected_detail_app_id.borrow_mut() = None;
        if !self.ivars().search_query.borrow().trim().is_empty()
            && matches!(
                self.ivars().active_tab.get(),
                NavTab::Settings | NavTab::Submit
            )
        {
            self.ivars().active_tab.set(NavTab::Featured);
            if let Some(mtm) = MainThreadMarker::new() {
                self.build_sidebar_nav(mtm);
            }
        }
        if let Some(mtm) = MainThreadMarker::new() {
            self.ivars().live_progress_views.borrow_mut().clear();
            self.ivars().feedback_slots.borrow_mut().clear();
            self.ivars().feedback_subtitles.borrow_mut().clear();
            self.build_content(mtm);
        }
    }

    pub(super) fn launch_local_app(&self, name: &str, path: &std::path::Path) {
        let lang = self.ivars().lang.get();
        if has_quarantine_flag(path)
            && let Some(mtm) = MainThreadMarker::new()
        {
            let cmd = quarantine_fix_command(path);
            let body = match lang {
                Lang::Zh => format!(
                    "检测到 {name} 带有 macOS 首次下载安全隔离标记，直接打开可能会被系统拦截。\n\n点击「一键授权并打开」将自动解除隔离（若目录受保护会弹出触控 ID / 管理员密码确认），无需使用终端。\n\n对应命令：\n{cmd}"
                ),
                Lang::En => format!(
                    "{name} carries macOS's download quarantine flag and may be blocked on first launch.\n\nClick 'Authorize & Open' to clear it automatically (prompts Touch ID / admin password only if required).\n\nCommand:\n{cmd}"
                ),
            };
            match three_way_alert(
                &match lang {
                    Lang::Zh => format!("允许「{name}」正常运行？"),
                    Lang::En => format!("Authorize & Open {name}?"),
                },
                &body,
                lang.pick("一键授权并打开", "Authorize & Open"),
                lang.pick("复制命令", "Copy Command"),
                lang.pick("取消", "Cancel"),
                NSAlertStyle::Warning,
                mtm,
            ) {
                ThreeWayChoice::First => {
                    if let Err(err) = clear_quarantine_flag(path) {
                        let _ = copy_text_to_pasteboard(&cmd);
                        show_alert(
                            lang.pick("无法自动解除隔离", "Could Not Clear Automatically"),
                            &format!(
                                "{err}\n\n{}\n{cmd}",
                                lang.pick(
                                    "已将修复命令复制到剪贴板，可在终端运行：",
                                    "Fix command copied to clipboard:"
                                )
                            ),
                            NSAlertStyle::Warning,
                            lang.pick("好", "OK"),
                            mtm,
                        );
                        return;
                    }
                    self.rescan_local_state();
                    self.rebuild_ui();
                }
                ThreeWayChoice::Second => {
                    let _ = copy_text_to_pasteboard(&cmd);
                    self.show_toast(
                        lang.pick("已复制 xattr 隔离修复命令", "Copied xattr fix command"),
                        ToastTone::Success,
                    );
                    return;
                }
                ThreeWayChoice::Cancel => return,
            }
        }

        match launch_app(path) {
            Ok(()) => {
                self.show_toast(
                    &match lang {
                        Lang::Zh => format!("正在打开 {name}"),
                        Lang::En => format!("Launching {name}"),
                    },
                    ToastTone::Success,
                );
            }
            Err(e) => {
                if let Some(mtm) = MainThreadMarker::new() {
                    let cmd = quarantine_fix_command(path);
                    match three_way_alert(
                        lang.pick("无法打开应用", "Failed to Launch App"),
                        &format!(
                            "{e}\n\n{}\n{cmd}",
                            lang.pick(
                                "若被 macOS 拦截，可尝试解除隔离标记或前往系统「隐私与安全性」点击「仍要打开」：",
                                "If blocked by macOS, clear quarantine or click 'Open Anyway' in Privacy & Security:"
                            )
                        ),
                        lang.pick("解除隔离并重试", "Clear Quarantine & Retry"),
                        lang.pick("打开隐私与安全性", "Open Privacy & Security"),
                        lang.pick("取消", "Cancel"),
                        NSAlertStyle::Warning,
                        mtm,
                    ) {
                        ThreeWayChoice::First => {
                            let _ = clear_quarantine_flag(path);
                            self.rescan_local_state();
                            if launch_app(path).is_ok() {
                                self.show_toast(
                                    &match lang {
                                        Lang::Zh => format!("已修复并打开 {name}"),
                                        Lang::En => format!("Fixed and launched {name}"),
                                    },
                                    ToastTone::Success,
                                );
                            } else {
                                let _ = copy_text_to_pasteboard(&cmd);
                                self.show_toast(
                                    lang.pick(
                                        "仍无法打开，已复制终端修复命令",
                                        "Still blocked; copied Terminal fix command",
                                    ),
                                    ToastTone::Warning,
                                );
                            }
                        }
                        ThreeWayChoice::Second => {
                            let _ = open_privacy_security_settings();
                        }
                        ThreeWayChoice::Cancel => {}
                    }
                }
            }
        }
    }

    pub(super) fn show_release_notes_for(&self, spec: &ManagedAppSpec) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let lang = self.ivars().lang.get();
        let remote = self.ivars().remote_apps.borrow().get(&spec.id).cloned();
        let ver = remote
            .as_ref()
            .map(|r| r.version.as_str())
            .unwrap_or(&spec.fallback_version);
        let build_str = remote
            .as_ref()
            .and_then(|r| r.build)
            .map(|b| format!(" (build {b})"))
            .unwrap_or_default();
        let size_str = remote
            .as_ref()
            .and_then(|r| r.size_bytes)
            .map(|s| format!(" · {}", format_file_size(s)))
            .unwrap_or_default();
        let notes = remote
            .as_ref()
            .and_then(|r| r.notes.as_deref())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(lang.pick(
                "暂无详细更新说明，可前往 GitHub Releases 查看完整变更记录。",
                "No detailed release notes provided. Open GitHub Releases for full changelog.",
            ));

        let open_releases = !confirm_alert(
            &format!("{} v{ver}{build_str}{size_str}", spec.name),
            notes,
            lang.pick("好", "OK"),
            lang.pick("打开 GitHub Releases", "Open GitHub Releases"),
            NSAlertStyle::Informational,
            mtm,
        );
        if open_releases {
            let _ = open_external_url(&spec.releases_url);
            self.show_toast(
                &match lang {
                    Lang::Zh => format!("已打开 {} GitHub Releases", spec.name),
                    Lang::En => format!("Opened {} GitHub Releases", spec.name),
                },
                ToastTone::Info,
            );
        }
    }

    pub(super) fn confirm_and_reinstall(&self, spec: ManagedAppSpec) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let lang = self.ivars().lang.get();
        if !spec.supports_verified_direct_install() {
            let _ = open_external_url(&spec.releases_url);
            self.show_toast(
                &match lang {
                    Lang::Zh => format!("已打开 {} Releases 页面", spec.name),
                    Lang::En => format!("Opened {} Releases page", spec.name),
                },
                ToastTone::Info,
            );
            return;
        }
        let latest_ver = self
            .ivars()
            .remote_apps
            .borrow()
            .get(&spec.id)
            .map(|r| r.version.clone())
            .unwrap_or_else(|| spec.fallback_version.clone());

        let confirmed = confirm_alert(
            &match lang {
                Lang::Zh => format!("重新安装 {} v{latest_ver}？", spec.name),
                Lang::En => format!("Reinstall & Repair {} v{latest_ver}?", spec.name),
            },
            lang.pick(
                "将重新拉取最新 Ed25519 签名包（支持 .zip / .dmg）、校验 SHA-256 并原子替换 /Applications 中的应用，用户配置不受影响。",
                "Downloads the latest Ed25519-signed package (.zip or .dmg), verifies SHA-256, and atomically replaces the app while keeping preferences.",
            ),
            lang.pick("开始重装", "Reinstall"),
            lang.pick("取消", "Cancel"),
            NSAlertStyle::Informational,
            mtm,
        );
        if confirmed {
            self.start_install_or_upgrade(spec);
        }
    }

    pub(super) fn confirm_and_uninstall(&self, spec: ManagedAppSpec) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let Some(local) = self.ivars().local_apps.borrow().get(&spec.id).cloned() else {
            return;
        };
        if !self.mark_quick_action_busy(&spec.id) {
            return;
        }
        mistkit::background(
            mtm,
            move || {
                let original = mistkit::bundle::destination(&local.path, &spec.bundle_id)
                    .ok()
                    .flatten();
                let mut scan = scan_app_residuals(&spec);
                if !scan.items.is_empty()
                    && !std::env::var_os("HOME").is_some_and(|h| {
                        mistkit::bundle::exclusive_owner(
                            &local.path,
                            std::slice::from_ref(&spec.bundle_id),
                            std::path::Path::new(&h),
                        )
                    })
                {
                    scan.items.clear();
                    scan.total_bytes = 0;
                }
                (spec, local, original, scan)
            },
            move |(spec, local, original, scan), mtm| {
                ACTIVE_CONTROLLER.with(|cell| {
                    let ctrl = cell.borrow().clone();
                    if let Some(ctrl) = ctrl {
                        ctrl.release_quick_action_busy(&spec.id);
                        if ctrl.ivars().window.isVisible() {
                            if let Some(original) = original {
                                ctrl.review_uninstall(spec, local, original, scan, mtm);
                            } else {
                                ctrl.show_toast(
                                    ctrl.ivars()
                                        .lang
                                        .get()
                                        .pick("应用已变化", "Application changed"),
                                    ToastTone::Warning,
                                );
                            }
                        }
                        ctrl.finalize_quick_action();
                    }
                });
            },
        );
    }
    fn review_uninstall(
        &self,
        spec: ManagedAppSpec,
        local: misthub::core::catalog::LocalAppInfo,
        original: mistkit::files::Identity,
        scan: crate::platform::ResidualScan,
        mtm: MainThreadMarker,
    ) {
        let lang = self.ivars().lang.get();

        let title = match lang {
            Lang::Zh => format!("卸载 {}？", spec.name),
            Lang::En => format!("Uninstall {}?", spec.name),
        };

        let mode = if scan.items.is_empty() {
            let body = match lang {
                Lang::Zh => format!(
                    "将停止 {} 并把 {} 安全移入废纸篓（保留关联数据）。",
                    spec.name,
                    local.path.display()
                ),
                Lang::En => format!(
                    "Stops {} and moves {} safely to Trash (related data will be kept).",
                    spec.name,
                    local.path.display()
                ),
            };
            if !confirm_alert(
                &title,
                &body,
                lang.pick("移入废纸篓", "Move to Trash"),
                lang.pick("取消", "Cancel"),
                NSAlertStyle::Warning,
                mtm,
            ) {
                return;
            }
            UninstallMode::AppOnly
        } else {
            let mut listing = String::new();
            for item in scan.items.iter().take(5) {
                listing.push_str(&format!(
                    "\n• {} ({})",
                    item.display_path,
                    format_file_size(item.size_bytes)
                ));
            }
            let body = match lang {
                Lang::Zh => format!(
                    "所有删除项均安全移入废纸篓，随时可还原。\n\n检测到 {} 项精确关联配置与缓存（共 {}）：{listing}",
                    scan.items.len(),
                    format_file_size(scan.total_bytes)
                ),
                Lang::En => format!(
                    "All removed items go safely to Trash and can be restored anytime.\n\nDetected {} exact config/cache item(s) ({}):{listing}",
                    scan.items.len(),
                    format_file_size(scan.total_bytes)
                ),
            };
            match three_way_alert(
                &title,
                &body,
                lang.pick("仅删除应用（保留配置）", "App Only (Keep Data)"),
                lang.pick("彻底卸载并清理数据", "Uninstall & Clean Data"),
                lang.pick("取消", "Cancel"),
                NSAlertStyle::Warning,
                mtm,
            ) {
                ThreeWayChoice::First => UninstallMode::AppOnly,
                ThreeWayChoice::Second => UninstallMode::AppAndData,
                ThreeWayChoice::Cancel => return,
            }
        };

        let app_id = spec.id.clone();
        let app_name = spec.name.clone();
        if !self.mark_quick_action_busy(&app_id) {
            return;
        }

        std::thread::spawn(move || {
            let res = uninstall_app_to_trash(&spec, &local.path, mode, original, &scan.items);
            DispatchQueue::main().exec_async(move || {
                ACTIVE_CONTROLLER.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow() {
                        let lang = ctrl.ivars().lang.get();
                        match res {
                            Ok(report) => {
                                ctrl.rescan_local_state();
                                ctrl.release_quick_action_busy(&app_id);
                                ctrl.rebuild_ui();
                                let msg = match (lang, mode) {
                                    (Lang::Zh, UninstallMode::AppAndData) => format!(
                                        "已彻底卸载 {app_name} 及 {} 项配置缓存（已移入废纸篓）",
                                        report.trashed_residuals
                                    ),
                                    (Lang::Zh, UninstallMode::AppOnly) => {
                                        format!("已将 {app_name} 安全移入废纸篓（用户配置已保留）")
                                    }
                                    (Lang::En, UninstallMode::AppAndData) => format!(
                                        "Uninstalled {app_name} + {} item(s) safely to Trash",
                                        report.trashed_residuals
                                    ),
                                    (Lang::En, UninstallMode::AppOnly) => {
                                        format!("Moved {app_name} safely to Trash (kept user data)")
                                    }
                                };
                                if report.skipped > 0 {
                                    ctrl.show_toast(
                                        &format!(
                                            "{} {}",
                                            lang.pick(
                                                "应用已移除，保留的数据项",
                                                "App removed. Data items kept"
                                            ),
                                            report.skipped
                                        ),
                                        ToastTone::Info,
                                    );
                                } else {
                                    ctrl.show_toast(&msg, ToastTone::Success);
                                }
                            }
                            Err(e) => {
                                if ctrl.ivars().window.isVisible()
                                    && let Some(mtm) = MainThreadMarker::new()
                                {
                                    show_alert(
                                        lang.pick("卸载失败", "Uninstall Failed"),
                                        &e,
                                        NSAlertStyle::Warning,
                                        lang.pick("好", "OK"),
                                        mtm,
                                    );
                                } else {
                                    eprintln!("MistHub: uninstall failed for {app_id}: {e}");
                                }
                                ctrl.release_quick_action_busy(&app_id);
                                ctrl.rebuild_ui();
                            }
                        }
                        ctrl.finalize_quick_action();
                    }
                });
            });
        });
    }

    pub(super) fn mark_quick_action_busy(&self, app_id: &str) -> bool {
        self.mark_quick_action_busy_inner(app_id, false)
    }

    fn mark_quick_action_busy_inner(&self, app_id: &str, allow_during_waiting: bool) -> bool {
        if self.app_actions_paused_for_relaunch_inner(allow_during_waiting) {
            return false;
        }
        let inserted = self
            .ivars()
            .busy_quick_actions
            .borrow_mut()
            .insert(app_id.to_string());
        if inserted {
            ACTIVE_TASK_COUNT.fetch_add(1, Ordering::SeqCst);
            self.rebuild_ui();
        }
        inserted
    }

    fn release_quick_action_busy(&self, app_id: &str) {
        if self.ivars().busy_quick_actions.borrow_mut().remove(app_id) {
            ACTIVE_TASK_COUNT.fetch_sub(1, Ordering::SeqCst);
        }
    }

    fn finalize_quick_action(&self) {
        if self.ivars().install_queue.borrow().phase() == SelfUpdatePhase::Waiting {
            self.pump_install_queue();
        }
        self.terminate_if_window_closed_and_idle();
    }

    pub(super) fn show_toast(&self, text: &str, tone: ToastTone) {
        let next_gen = self.ivars().toast_gen.get().wrapping_add(1);
        self.ivars().toast_gen.set(next_gen);
        *self.ivars().toast.borrow_mut() = Some(ToastState {
            text: text.to_string(),
            tone,
            generation: next_gen,
        });
        if let Some(mtm) = MainThreadMarker::new() {
            self.render_toast(mtm);
        }

        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(3800));
            DispatchQueue::main().exec_async(move || {
                ACTIVE_CONTROLLER.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow()
                        && ctrl.ivars().toast_gen.get() == next_gen
                    {
                        *ctrl.ivars().toast.borrow_mut() = None;
                        if let Some(mtm) = MainThreadMarker::new() {
                            ctrl.render_toast(mtm);
                        }
                    }
                });
            });
        });
    }

    pub(super) fn render_toast(&self, mtm: MainThreadMarker) {
        let host = &self.ivars().toast_host;
        clear_subviews(host);
        let state = self.ivars().toast.borrow().clone();
        if let Some(t) = state {
            let _ = t.generation;
            let (pane_w, _, _, _) = self.content_metrics();
            let pill = make_floating_toast(&t.text, t.tone, pane_w, 4.0, mtm);
            host.addSubview(&pill);
            host.setHidden(false);
        } else {
            host.setHidden(true);
        }
    }

    pub fn refresh_all_async(&self, interactive: bool) {
        if self.ivars().is_refreshing.get() {
            return;
        }
        self.ivars().is_refreshing.set(true);
        self.set_feedback_loading("refresh_all");
        self.rescan_local_state();

        let (ver, build, _) = current_bundle_info(env!("CARGO_PKG_VERSION"));
        let started = std::time::Instant::now();
        std::thread::spawn(move || {
            let snap = fetch_all_updates_concurrent(ver, build);
            // Zero-fork native local scan on background thread (0ms main-thread disk I/O)
            let scanned_local = scan_local_apps(&snap.catalog);
            if interactive {
                ensure_min_loading_ms(started, 420);
            }
            DispatchQueue::main().exec_async(move || {
                ACTIVE_CONTROLLER.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow() {
                        *ctrl.ivars().catalog.borrow_mut() = snap.catalog;
                        *ctrl.ivars().remote_apps.borrow_mut() = snap.remote_apps;
                        *ctrl.ivars().local_apps.borrow_mut() = scanned_local;
                        ctrl.ivars().synced_registry.set(snap.synced_registry);
                        ctrl.ivars().verified_manifests.set(snap.verified_manifests);
                        let offer = match snap.self_update {
                            SelfUpdateCheckResult::UpdateAvailable(m) => Some(m),
                            _ => None,
                        };
                        ctrl.ivars()
                            .install_queue
                            .borrow_mut()
                            .offer_self_update(offer);
                        ctrl.ivars().is_refreshing.set(false);
                        clear_app_icon_cache();

                        if interactive {
                            let lang = ctrl.ivars().lang.get();
                            let (installed, updatable) = ctrl.count_summary();
                            let has_self = ctrl.ivars().install_queue.borrow().manifest().is_some();
                            let total_updates = updatable + usize::from(has_self);
                            if total_updates > 0 {
                                ctrl.set_feedback_confirmed(
                                    "refresh_all",
                                    Some(lang.pick("✓ 已完成", "✓ Done").to_string()),
                                    1350,
                                );
                                ctrl.rebuild_ui();
                                ctrl.show_toast(
                                    &match lang {
                                        Lang::Zh => {
                                            format!("检查完成：发现 {total_updates} 项软件可更新")
                                        }
                                        Lang::En => format!(
                                            "Check complete: {total_updates} update(s) available"
                                        ),
                                    },
                                    ToastTone::Info,
                                );
                            } else if snap.synced_registry || snap.verified_manifests > 0 {
                                ctrl.set_feedback_confirmed(
                                    "refresh_all",
                                    Some(lang.pick("✓ 已最新", "✓ Up to Date").to_string()),
                                    1350,
                                );
                                ctrl.rebuild_ui();
                                ctrl.show_toast(
                                    &match lang {
                                        Lang::Zh => format!(
                                            "检查完成：已安装的 {installed} 款工具均为最新版本"
                                        ),
                                        Lang::En => format!(
                                            "All {installed} installed tool(s) are up to date"
                                        ),
                                    },
                                    ToastTone::Success,
                                );
                            } else {
                                ctrl.clear_feedback("refresh_all");
                                ctrl.rebuild_ui();
                                ctrl.show_toast(
                                    lang.pick(
                                        "网络不可达，暂时显示本地缓存状态",
                                        "Network unreachable; showing local status",
                                    ),
                                    ToastTone::Warning,
                                );
                            }
                        } else {
                            ctrl.clear_feedback("refresh_all");
                            ctrl.rebuild_ui();
                        }
                    }
                });
            });
        });
    }

    pub(super) fn rescan_local_state(&self) {
        let specs = self.ivars().catalog.borrow().clone();
        let local = scan_local_apps(&specs);
        *self.ivars().local_apps.borrow_mut() = local;
    }

    pub(super) fn app_by_tag(&self, tag: isize) -> Option<ManagedAppSpec> {
        let idx = usize::try_from(tag).ok()?;
        self.ivars().catalog.borrow().get(idx).cloned()
    }

    pub(super) fn find_spec_by_id(&self, id: &str) -> Option<ManagedAppSpec> {
        self.ivars()
            .catalog
            .borrow()
            .iter()
            .find(|s| s.id == id)
            .cloned()
    }

    pub(super) fn count_summary(&self) -> (usize, usize) {
        let specs = self.ivars().catalog.borrow();
        let local = self.ivars().local_apps.borrow();
        let remote = self.ivars().remote_apps.borrow();
        let mut installed = 0usize;
        let mut updatable = 0usize;
        for spec in specs.iter() {
            match evaluate_app_status(local.get(&spec.id), remote.get(&spec.id)) {
                AppStatus::NotInstalled => {}
                AppStatus::Unknown | AppStatus::UpToDate => installed += 1,
                AppStatus::UpdateAvailable { .. } => {
                    installed += 1;
                    updatable += 1;
                }
            }
        }
        (installed, updatable)
    }

    pub(super) fn enqueue_all_updatable(&self) {
        let ids: Vec<String> = {
            let specs = self.ivars().catalog.borrow();
            let local = self.ivars().local_apps.borrow();
            let remote = self.ivars().remote_apps.borrow();
            specs
                .iter()
                .filter(|spec| {
                    spec.supports_verified_direct_install()
                        && matches!(
                            evaluate_app_status(local.get(&spec.id), remote.get(&spec.id)),
                            AppStatus::UpdateAvailable { .. }
                        )
                })
                .map(|s| s.id.clone())
                .collect()
        };
        self.enqueue_batch(ids);
    }

    pub(super) fn enqueue_batch(&self, ids: Vec<String>) {
        if ids.is_empty() || self.app_actions_paused_for_relaunch() {
            return;
        }
        {
            let mut queue = self.ivars().install_queue.borrow_mut();
            let active = self.ivars().active_tasks.borrow();
            for id in ids {
                if !active.contains_key(&id) {
                    queue.enqueue(id);
                }
            }
        }
        self.pump_install_queue();
    }

    fn pump_install_queue(&self) {
        let apps_running = !self.ivars().active_tasks.borrow().is_empty();
        let actions_running = !self.ivars().busy_quick_actions.borrow().is_empty();
        loop {
            let job = self
                .ivars()
                .install_queue
                .borrow_mut()
                .next_job(apps_running, actions_running);
            match job {
                Some(InstallJob::App(id)) => {
                    // A registry refresh can delist an app while it is queued.
                    if let Some(spec) = self.find_spec_by_id(&id) {
                        self.launch_install_or_upgrade(spec);
                        return;
                    }
                }
                Some(InstallJob::SelfUpdate(manifest)) => {
                    self.run_misthub_self_update(manifest);
                    return;
                }
                None => return,
            }
        }
    }

    fn app_actions_paused_for_relaunch(&self) -> bool {
        self.app_actions_paused_for_relaunch_inner(false)
    }

    fn app_actions_paused_for_relaunch_inner(&self, allow_during_waiting: bool) -> bool {
        let phase = self.ivars().install_queue.borrow().phase();
        let paused = match phase {
            SelfUpdatePhase::Idle => false,
            SelfUpdatePhase::Waiting => !allow_during_waiting,
            SelfUpdatePhase::Applying => true,
        };
        if !paused {
            return false;
        }
        let lang = self.ivars().lang.get();
        let msg = match phase {
            SelfUpdatePhase::Waiting => lang.pick(
                "MistHub 已排队等待更新重启，请在当前任务完成并重启后重试",
                "MistHub is queued to update and relaunch. Try again after it restarts.",
            ),
            _ => lang.pick(
                "MistHub 正在更新，请在重启后重试",
                "MistHub is updating. Try again after it relaunches.",
            ),
        };
        self.show_toast(msg, ToastTone::Info);
        true
    }

    pub(super) fn start_install_or_upgrade(&self, spec: ManagedAppSpec) {
        if self.app_actions_paused_for_relaunch() {
            return;
        }
        self.launch_install_or_upgrade(spec);
    }

    fn launch_install_or_upgrade(&self, spec: ManagedAppSpec) {
        if self.ivars().install_queue.borrow().phase() == SelfUpdatePhase::Applying
            || self.ivars().active_tasks.borrow().contains_key(&spec.id)
        {
            return;
        }
        self.ivars().install_queue.borrow_mut().remove_app(&spec.id);
        let cancelled = Arc::new(AtomicBool::new(false));
        let is_fresh_install = !self.ivars().local_apps.borrow().contains_key(&spec.id);
        let preverified = self
            .ivars()
            .remote_apps
            .borrow()
            .get(&spec.id)
            .and_then(|r| r.verified_manifest.clone());

        self.ivars().active_tasks.borrow_mut().insert(
            spec.id.clone(),
            ActiveTaskState {
                stage: InstallStage::FetchingManifest,
                cancelled: Arc::clone(&cancelled),
                is_fresh_install,
            },
        );
        ACTIVE_TASK_COUNT.fetch_add(1, Ordering::SeqCst);
        self.rebuild_ui();

        let app_id = spec.id.clone();
        std::thread::spawn(move || {
            install_or_upgrade_app(spec, preverified, cancelled, move |stage| {
                let id_for_ui = app_id.clone();
                DispatchQueue::main().exec_async(move || {
                    ACTIVE_CONTROLLER.with(|cell| {
                        if let Some(ref ctrl) = *cell.borrow() {
                            ctrl.handle_install_stage(&id_for_ui, stage);
                        }
                    });
                });
            });
        });
    }

    pub(super) fn handle_install_stage(&self, app_id: &str, stage: InstallStage) {
        let lang = self.ivars().lang.get();
        match stage {
            InstallStage::Downloading {
                received,
                total,
                speed,
            } => {
                if let Some(task) = self.ivars().active_tasks.borrow_mut().get_mut(app_id) {
                    task.stage = InstallStage::Downloading {
                        received,
                        total,
                        speed,
                    };
                }
                if let Some(refs) = self.ivars().live_progress_views.borrow().get(app_id) {
                    refs.bar.setIndeterminate(total == 0);
                    if total > 0 {
                        let pct = ((received as f64 / total as f64) * 100.0).clamp(0.0, 100.0);
                        refs.bar.animator().setDoubleValue(pct);
                    }
                    let txt = match lang {
                        Lang::Zh => format!(
                            "正在下载 {} / {} · {}",
                            format_file_size(received),
                            format_file_size(total.max(received)),
                            format_speed(speed)
                        ),
                        Lang::En => format!(
                            "Downloading {} / {} · {}",
                            format_file_size(received),
                            format_file_size(total.max(received)),
                            format_speed(speed)
                        ),
                    };
                    refs.label.setStringValue(&NSString::from_str(&txt));
                }
            }
            InstallStage::FetchingManifest
            | InstallStage::Verifying
            | InstallStage::Extracting
            | InstallStage::Installing
            | InstallStage::PostSetup => {
                if let Some(task) = self.ivars().active_tasks.borrow_mut().get_mut(app_id) {
                    task.stage = stage.clone();
                }
                if let Some(refs) = self.ivars().live_progress_views.borrow().get(app_id) {
                    refs.bar.setIndeterminate(true);
                    unsafe { refs.bar.startAnimation(None) };
                    let txt = stage_label(&stage, lang);
                    refs.label.setStringValue(&NSString::from_str(&txt));
                }
            }
            InstallStage::Completed { version } => {
                let is_fresh_install = self
                    .ivars()
                    .active_tasks
                    .borrow()
                    .get(app_id)
                    .is_some_and(|t| t.is_fresh_install);
                let spec_opt = self.find_spec_by_id(app_id);
                let name = spec_opt
                    .as_ref()
                    .map(|s| s.name.clone())
                    .unwrap_or_else(|| app_id.to_string());
                let msg = match lang {
                    Lang::Zh => format!("{name} v{version} 已校验并安装就绪"),
                    Lang::En => format!("{name} v{version} verified and installed"),
                };
                self.rescan_local_state();
                if is_fresh_install
                    && self.ivars().window.isVisible()
                    && let Some(spec) = spec_opt
                    && let Some(script) = spec
                        .audited_scripts
                        .iter()
                        .find(|s| s.post_install_prompt)
                        .cloned()
                {
                    self.prompt_post_install_script(&spec, &script);
                }
                self.ivars().active_tasks.borrow_mut().remove(app_id);
                ACTIVE_TASK_COUNT.fetch_sub(1, Ordering::SeqCst);
                self.set_feedback_confirmed(&format!("install_done:{app_id}"), None, 1300);
                self.rebuild_ui();
                self.show_toast(&msg, ToastTone::Success);
                self.pump_install_queue();
                self.terminate_if_window_closed_and_idle();
            }
            InstallStage::Cancelled => {
                self.ivars().active_tasks.borrow_mut().remove(app_id);
                ACTIVE_TASK_COUNT.fetch_sub(1, Ordering::SeqCst);
                self.rebuild_ui();
                self.show_toast(
                    lang.pick("已取消安装任务", "Installation cancelled"),
                    ToastTone::Info,
                );
                self.pump_install_queue();
                self.terminate_if_window_closed_and_idle();
            }
            InstallStage::Failed(err) => {
                self.ivars().active_tasks.borrow_mut().remove(app_id);
                ACTIVE_TASK_COUNT.fetch_sub(1, Ordering::SeqCst);
                self.rebuild_ui();
                let waiting_to_restart =
                    self.ivars().install_queue.borrow().phase() == SelfUpdatePhase::Waiting;
                if (!waiting_to_restart || self.ivars().window.isVisible())
                    && let Some(mtm) = MainThreadMarker::new()
                {
                    let name = self
                        .find_spec_by_id(app_id)
                        .map(|s| s.name)
                        .unwrap_or_else(|| app_id.to_string());
                    show_alert(
                        &match lang {
                            Lang::Zh => format!("安装 {name} 失败"),
                            Lang::En => format!("Failed to Install {name}"),
                        },
                        &err,
                        NSAlertStyle::Warning,
                        lang.pick("好", "OK"),
                        mtm,
                    );
                } else {
                    eprintln!("MistHub: install failed for {app_id}: {err}");
                }
                self.pump_install_queue();
                self.terminate_if_window_closed_and_idle();
            }
        }
    }

    pub(super) fn terminate_if_window_closed_and_idle(&self) {
        if !has_active_tasks()
            && !self.ivars().window.isVisible()
            && let Some(mtm) = MainThreadMarker::new()
        {
            NSApplication::sharedApplication(mtm).terminate(None);
        }
    }

    pub(super) fn check_misthub_self_update_interactive(&self) {
        if self.ivars().is_checking_self_update.get()
            || self.ivars().install_queue.borrow().phase() != SelfUpdatePhase::Idle
        {
            return;
        }
        self.ivars().is_checking_self_update.set(true);
        self.set_feedback_loading("self_update");

        let (cur_ver, cur_build, _) = current_bundle_info(env!("CARGO_PKG_VERSION"));
        let started = std::time::Instant::now();
        std::thread::spawn(move || {
            let res = check_misthub_self_update_blocking(&cur_ver, cur_build);
            ensure_min_loading_ms(started, 420);
            DispatchQueue::main().exec_async(move || {
                ACTIVE_CONTROLLER.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow() {
                        ctrl.ivars().is_checking_self_update.set(false);
                        if ctrl.ivars().install_queue.borrow().phase() != SelfUpdatePhase::Idle {
                            ctrl.clear_feedback("self_update");
                            ctrl.rebuild_ui();
                            return;
                        }
                        let lang = ctrl.ivars().lang.get();
                        let Some(mtm) = MainThreadMarker::new() else {
                            return;
                        };
                        match res {
                            SelfUpdateCheckResult::UpdateAvailable(manifest) => {
                                ctrl.clear_feedback("self_update");
                                ctrl.ivars().install_queue.borrow_mut().offer_self_update(Some(manifest.clone()));
                                ctrl.rebuild_ui();
                                let apply = confirm_alert(
                                    &format!(
                                        "MistHub v{} {}",
                                        manifest.version,
                                        lang.pick("已发布", "is Available")
                                    ),
                                    &format!(
                                        "{}\n\n{}",
                                        lang.pick(
                                            "MistHub 将自动下载并校验 Ed25519 签名，完成 APFS 原子替换后自动重启。",
                                            "MistHub will download, verify Ed25519 & SHA-256, atomically replace itself, and relaunch."
                                        ),
                                        manifest.notes
                                    ),
                                    ctrl.self_update_action_title(lang),
                                    lang.pick("稍后", "Later"),
                                    NSAlertStyle::Informational,
                                    mtm,
                                );
                                if apply {
                                    ctrl.request_misthub_self_update(manifest);
                                }
                            }
                            SelfUpdateCheckResult::UpToDate => {
                                let had_banner = ctrl.ivars().install_queue.borrow().manifest().is_some();
                                ctrl.ivars().install_queue.borrow_mut().offer_self_update(None);
                                ctrl.set_feedback_confirmed(
                                    "self_update",
                                    Some(lang.pick("✓ 已最新", "✓ Up to Date").to_string()),
                                    1400,
                                );
                                if had_banner {
                                    ctrl.rebuild_ui();
                                }
                                ctrl.show_toast(
                                    &match lang {
                                        Lang::Zh => format!("MistHub v{cur_ver} 已是最新版本"),
                                        Lang::En => format!("MistHub v{cur_ver} is up to date"),
                                    },
                                    ToastTone::Success,
                                );
                            }
                            SelfUpdateCheckResult::NotConfiguredYet => {
                                ctrl.clear_feedback("self_update");
                                let open_rel = !confirm_alert(
                                    lang.pick("MistHub 本地预览版", "MistHub Local Preview"),
                                    &match lang {
                                        Lang::Zh => format!(
                                            "当前为 MistHub v{cur_ver} (build {cur_build}) 首个本地构建版，尚未绑定线上 Ed25519 发布公钥。\n\n使用 `misthub-sign keygen` 生成签名密钥并发布至 MistRipple/misthub-releases 后，此处即可一键校验并热更新 MistHub 自身。"
                                        ),
                                        Lang::En => format!(
                                            "Running MistHub v{cur_ver} (build {cur_build}) local preview before first signed public release.\n\nOnce a release key is generated with `misthub-sign keygen` and published to MistRipple/misthub-releases, MistHub will self-update atomically here."
                                        ),
                                    },
                                    lang.pick("好", "OK"),
                                    lang.pick("打开 MistRipple 主页", "Open MistRipple"),
                                    NSAlertStyle::Informational,
                                    mtm,
                                );
                                if open_rel {
                                    let _ = open_external_url(GITHUB_ORG_URL);
                                }
                            }
                            SelfUpdateCheckResult::Failed(e) => {
                                ctrl.clear_feedback("self_update");
                                let open_rel = !confirm_alert(
                                    lang.pick(
                                        "检查 MistHub 更新失败",
                                        "MistHub Update Check Failed",
                                    ),
                                    &e,
                                    lang.pick("好", "OK"),
                                    lang.pick("前往 Releases", "Open Releases"),
                                    NSAlertStyle::Warning,
                                    mtm,
                                );
                                if open_rel {
                                    let _ = open_external_url(MISTHUB_RELEASES_PAGE_URL);
                                }
                            }
                        }
                    }
                });
            });
        });
    }

    pub(super) fn request_misthub_self_update(&self, manifest: UpdateManifest) {
        if !self
            .ivars()
            .install_queue
            .borrow_mut()
            .request_self_update(manifest)
        {
            return;
        }
        // Keep the process alive from acceptance through staging, including between apps.
        ACTIVE_TASK_COUNT.fetch_add(1, Ordering::SeqCst);
        self.pump_install_queue();
        if self.ivars().install_queue.borrow().phase() == SelfUpdatePhase::Waiting {
            self.rebuild_ui();
            self.show_toast(
                self.ivars().lang.get().pick(
                    "应用任务结束后，MistHub 将自动更新并重启",
                    "MistHub will update and relaunch after app tasks finish.",
                ),
                ToastTone::Info,
            );
        }
    }

    fn run_misthub_self_update(&self, manifest: UpdateManifest) {
        let lang = self.ivars().lang.get();
        let (_, _, bundle_path) = current_bundle_info(env!("CARGO_PKG_VERSION"));
        self.rebuild_ui();
        self.show_toast(
            lang.pick(
                "正在下载并校验 MistHub 更新包，完成后将自动重启…",
                "Downloading & verifying MistHub update; will relaunch automatically…",
            ),
            ToastTone::Info,
        );

        std::thread::spawn(move || {
            let res = stage_and_spawn_misthub_self_update(&manifest, &bundle_path);
            DispatchQueue::main().exec_async(move || {
                ACTIVE_CONTROLLER.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow() {
                        ACTIVE_TASK_COUNT.fetch_sub(1, Ordering::SeqCst);
                        let lang = ctrl.ivars().lang.get();
                        match res {
                            Ok(()) => {
                                if let Some(mtm) = MainThreadMarker::new() {
                                    NSApplication::sharedApplication(mtm).terminate(None);
                                }
                            }
                            Err(e) => {
                                ctrl.ivars().install_queue.borrow_mut().self_update_failed();
                                ctrl.rebuild_ui();
                                if ctrl.ivars().window.isVisible()
                                    && let Some(mtm) = MainThreadMarker::new()
                                {
                                    show_alert(
                                        lang.pick(
                                            "MistHub 自更新失败",
                                            "MistHub Self-Update Failed",
                                        ),
                                        &e,
                                        NSAlertStyle::Warning,
                                        lang.pick("好", "OK"),
                                        mtm,
                                    );
                                } else {
                                    eprintln!("MistHub: self-update failed: {e}");
                                }
                                ctrl.terminate_if_window_closed_and_idle();
                            }
                        }
                    }
                });
            });
        });
    }

    // -----------------------------------------------------------------------
    // Authentic Apple Mac App Store Rendering
    // -----------------------------------------------------------------------

    pub(super) fn trigger_audited_script(&self, encoded: isize) {
        let app_tag = encoded >> 16;
        let script_idx = (encoded & 0xFFFF) as usize;
        let Some(spec) = self.app_by_tag(app_tag) else {
            return;
        };
        let Some(script) = spec.audited_scripts.get(script_idx).cloned() else {
            return;
        };
        self.run_audited_script_flow(&spec, &script, true, false);
    }

    /// Shows a non-intrusive, explicit user confirmation dialog right after a fresh install when
    /// an app defines a `postInstallPrompt: true` audited setup script (never executes silently).
    fn prompt_post_install_script(
        &self,
        spec: &ManagedAppSpec,
        script: &misthub::core::catalog::AuditedScriptSpec,
    ) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let lang = self.ivars().lang.get();
        let sha_short = &script.sha256[..12.min(script.sha256.len())];
        let title = match lang {
            Lang::Zh => format!("「{}」已安装，是否顺手完成初始化？", spec.name),
            Lang::En => format!("{} Installed — Complete Setup?", spec.name),
        };
        let body = match lang {
            Lang::Zh => format!(
                "推荐操作：{}\n{}\n\n来源：MistHub 人工审核脚本（{}，SHA-256: {sha_short}…）\n仅在你点击确认后执行；也可以先跳过，随时在应用详情页手动运行。",
                script.title(lang),
                script.description(lang),
                script.script_path,
            ),
            Lang::En => format!(
                "Recommended setup: {}\n{}\n\nSource: MistHub audited script ({}, SHA-256: {sha_short}…)\nRuns only with your confirmation; you can also skip and run it anytime from the app details page.",
                script.title(lang),
                script.description(lang),
                script.script_path,
            ),
        };
        match three_way_alert(
            &title,
            &body,
            lang.pick("立即完成初始化", "Complete Setup"),
            lang.pick("查看脚本源码", "Inspect Source"),
            lang.pick("暂不设置", "Skip"),
            NSAlertStyle::Informational,
            mtm,
        ) {
            ThreeWayChoice::First => self.run_audited_script_flow(spec, script, false, true),
            ThreeWayChoice::Second => self.run_audited_script_flow(spec, script, true, true),
            ThreeWayChoice::Cancel => {}
        }
    }

    fn run_audited_script_flow(
        &self,
        spec: &ManagedAppSpec,
        script: &misthub::core::catalog::AuditedScriptSpec,
        require_source_preview: bool,
        allow_during_waiting: bool,
    ) {
        let lang = self.ivars().lang.get();
        let Some(local) = self.ivars().local_apps.borrow().get(&spec.id).cloned() else {
            self.show_toast(
                lang.pick(
                    "请先安装该应用，再运行其辅助脚本",
                    "Install the app first before running its helper script",
                ),
                ToastTone::Warning,
            );
            return;
        };
        if !self.mark_quick_action_busy_inner(&spec.id, allow_during_waiting) {
            return;
        }
        self.show_toast(
            lang.pick(
                "正在拉取并校验已审核脚本的 SHA-256…",
                "Fetching & verifying SHA-256 of audited script…",
            ),
            ToastTone::Info,
        );

        let app_id = spec.id.clone();
        let app_name = spec.name.clone();
        let app_path = local.path;
        let script = script.clone();
        std::thread::spawn(move || {
            let verified = fetch_and_verify_audited_script(&script);
            DispatchQueue::main().exec_async(move || {
                ACTIVE_CONTROLLER.with(|cell| {
                    if let Some(ref ctrl) = *cell.borrow() {
                        let lang = ctrl.ivars().lang.get();
                        let Some(mtm) = MainThreadMarker::new() else {
                            ctrl.release_quick_action_busy(&app_id);
                            ctrl.finalize_quick_action();
                            return;
                        };
                        match verified {
                            Ok(source) => {
                                if !require_source_preview {
                                    ctrl.spawn_verified_audited_script(
                                        app_id,
                                        app_path,
                                        script.title(lang).to_string(),
                                        source,
                                    );
                                    return;
                                }
                                if !ctrl.ivars().window.isVisible() {
                                    eprintln!(
                                        "MistHub: skipped script preview for {app_id} because window is closed"
                                    );
                                } else {
                                    let preview = if source.chars().count() > 900 {
                                        let cut: String = source.chars().take(900).collect();
                                        format!("{cut}\n…（内容过长，可点击「复制完整脚本」查看全文）")
                                    } else {
                                        source.clone()
                                    };
                                    let sha_short = &script.sha256[..16.min(script.sha256.len())];
                                    let body = match lang {
                                        Lang::Zh => format!(
                                            "⚠️ 安全风险提示：即将执行开发者提交并经 MistHub 特别审核的辅助脚本。\n脚本在你的用户权限下运行，请在确认前仔细核对下方完整源码。\n\n用途：{}\n文件：{}\nSHA-256：{sha_short}…（已通过完整性校验）\n\n----- 脚本源码预览 -----\n{preview}",
                                            script.description(lang),
                                            script.script_path,
                                        ),
                                        Lang::En => format!(
                                            "⚠️ Security Warning: You are about to run an audited helper script submitted by the developer and reviewed by MistHub.\nIt runs with your user permissions — inspect the full source below before continuing.\n\nPurpose: {}\nFile: {}\nSHA-256: {sha_short}… (verified)\n\n----- Script Source -----\n{preview}",
                                            script.description(lang),
                                            script.script_path,
                                        ),
                                    };
                                    match three_way_alert(
                                        &match lang {
                                            Lang::Zh => format!(
                                                "确认执行「{app_name}」辅助脚本：{}？",
                                                script.title(lang)
                                            ),
                                            Lang::En => format!(
                                                "Run Helper Script for {app_name}: {}?",
                                                script.title(lang)
                                            ),
                                        },
                                        &body,
                                        lang.pick("确认执行脚本", "Run Script"),
                                        lang.pick("复制完整脚本", "Copy Full Script"),
                                        lang.pick("取消", "Cancel"),
                                        NSAlertStyle::Critical,
                                        mtm,
                                    ) {
                                        ThreeWayChoice::First => {
                                            ctrl.spawn_verified_audited_script(
                                                app_id,
                                                app_path,
                                                script.title(lang).to_string(),
                                                source,
                                            );
                                            return;
                                        }
                                        ThreeWayChoice::Second => {
                                            let _ = copy_text_to_pasteboard(&source);
                                            ctrl.show_toast(
                                                lang.pick(
                                                    "已复制完整脚本源码到剪贴板，可自行审阅",
                                                    "Copied full script source to clipboard",
                                                ),
                                                ToastTone::Info,
                                            );
                                        }
                                        ThreeWayChoice::Cancel => {}
                                    }
                                }
                            }
                            Err(err) => {
                                if ctrl.ivars().window.isVisible() {
                                    show_alert(
                                        lang.pick("脚本校验失败（已拦截）", "Script Blocked"),
                                        &err,
                                        NSAlertStyle::Warning,
                                        lang.pick("好", "OK"),
                                        mtm,
                                    );
                                } else {
                                    eprintln!("MistHub: audited script blocked for {app_id}: {err}");
                                }
                            }
                        }
                        ctrl.release_quick_action_busy(&app_id);
                        ctrl.rebuild_ui();
                        ctrl.finalize_quick_action();
                    }
                });
            });
        });
    }

    fn spawn_verified_audited_script(
        &self,
        app_id: String,
        app_path: PathBuf,
        run_title: String,
        source: String,
    ) {
        // The source-fetch phase keeps the app busy through execution and its completion callback.
        std::thread::spawn(move || {
            let exec_res = execute_audited_script(&source, &app_path, &app_id);
            DispatchQueue::main().exec_async(move || {
                ACTIVE_CONTROLLER.with(|cell| {
                    if let Some(ref c) = *cell.borrow() {
                        c.rescan_local_state();
                        let l = c.ivars().lang.get();
                        match exec_res {
                            Ok(msg) => {
                                if msg.contains('\n') || msg.chars().count() > 64 {
                                    if c.ivars().window.isVisible()
                                        && let Some(m) = MainThreadMarker::new()
                                    {
                                        let copied = confirm_alert(
                                            &format!(
                                                "{}：{run_title}",
                                                l.pick("脚本执行完成", "Script Completed")
                                            ),
                                            &msg,
                                            l.pick("复制输出", "Copy Output"),
                                            l.pick("好", "OK"),
                                            NSAlertStyle::Informational,
                                            m,
                                        );
                                        if copied {
                                            let _ = copy_text_to_pasteboard(&msg);
                                            c.show_toast(
                                                l.pick("已复制脚本输出", "Copied script output"),
                                                ToastTone::Info,
                                            );
                                        }
                                    }
                                } else {
                                    c.show_toast(
                                        &format!("✓ {run_title}：{msg}"),
                                        ToastTone::Success,
                                    );
                                }
                            }
                            Err(err) => {
                                if c.ivars().window.isVisible()
                                    && let Some(m) = MainThreadMarker::new()
                                {
                                    show_alert(
                                        l.pick("脚本执行失败", "Script Failed"),
                                        &err,
                                        NSAlertStyle::Warning,
                                        l.pick("好", "OK"),
                                        m,
                                    );
                                } else {
                                    eprintln!("MistHub: audited script failed for {app_id}: {err}");
                                }
                            }
                        }
                        c.release_quick_action_busy(&app_id);
                        c.rebuild_ui();
                        c.finalize_quick_action();
                    }
                });
            });
        });
    }
}
