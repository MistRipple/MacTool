use super::*;

impl HubWindowController {
    pub(in super::super) fn start_github_device_login(&self) {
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

    pub(in super::super) fn refresh_github_profile_and_repos_async(&self, interactive: bool) {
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
}
