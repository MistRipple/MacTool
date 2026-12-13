use super::*;

impl HubWindowController {
    pub(super) fn handle_pick_local_app_bundle(&self) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let lang = self.ivars().lang.get();
        let panel = NSOpenPanel::openPanel(mtm);
        panel.setCanChooseFiles(true);
        panel.setCanChooseDirectories(false);
        panel.setAllowsMultipleSelection(false);
        panel.setTreatsFilePackagesAsDirectories(false);
        panel.setPrompt(Some(&NSString::from_str(
            lang.pick("读取 .app", "Inspect .app"),
        )));
        panel.setMessage(Some(&NSString::from_str(lang.pick(
            "选择一个已打包的 macOS .app 应用包，自动读取精准的 Bundle ID 与应用名称",
            "Choose a built macOS .app bundle to auto-read its exact Bundle ID and name",
        ))));
        let apps_dir = NSURL::fileURLWithPath(&NSString::from_str("/Applications"));
        panel.setDirectoryURL(Some(&apps_dir));

        let panel_for_cb = panel.clone();
        let handler = RcBlock::new(move |resp: NSModalResponse| {
            if resp != NSModalResponseOK {
                return;
            }
            let Some(path) = panel_for_cb
                .URL()
                .and_then(|u| u.path())
                .map(|p| PathBuf::from(p.to_string()))
            else {
                return;
            };
            ACTIVE_CONTROLLER.with(|cell| {
                if let Some(ref ctrl) = *cell.borrow() {
                    ctrl.apply_inspected_local_app_bundle(&path);
                }
            });
        });
        panel.beginSheetModalForWindow_completionHandler(&self.ivars().window, &handler);
    }

    pub(super) fn handle_open_repo_picker(&self, sender: &NSButton) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let lang = self.ivars().lang.get();
        let repos = self.ivars().github_repos.borrow().clone();
        let is_loading = self.ivars().github_loading_repos.get();
        let selected = self.ivars().selected_repo_idx.get();

        let menu = NSMenu::new(mtm);
        menu.setAutoenablesItems(false);
        let target: &AnyObject = self;

        let placeholder_item = if is_loading {
            lang.pick("正在同步公开仓库…", "Loading repositories…")
        } else if repos.is_empty() {
            lang.pick(
                "暂无公开仓库（可手动填写）",
                "No public repos (fill manually)",
            )
        } else {
            lang.pick("选择公开仓库自动填充…", "Select a repository…")
        };
        unsafe {
            let first = NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(placeholder_item),
                Some(objc2::sel!(hubPickGitHubRepo:)),
                &NSString::from_str(""),
            );
            first.setTag(0);
            first.setTarget(Some(target));
            if selected.is_none() {
                first.setState(NSControlStateValueOn);
            }
            menu.addItem(&first);
        }

        if !repos.is_empty() {
            menu.addItem(&NSMenuItem::separatorItem(mtm));
        }

        // Cap visible entries to 16 so the popup never overflows vertically even at min window height.
        let max_items = 16usize;
        let catalog = self.ivars().catalog.borrow();
        for (idx, r) in repos.iter().take(max_items).enumerate() {
            let norm = normalize_repo_identity(&r.html_url);
            let listed = catalog
                .iter()
                .any(|s| normalize_repo_identity(&s.repo_url) == norm);
            let lang_tag = if r.is_rust() {
                "[Rust] "
            } else if !r.language.is_empty() {
                "[其他] "
            } else {
                ""
            };
            let listed_tag = if listed {
                lang.pick(" · 已上架", " · Listed")
            } else {
                ""
            };
            let star_tag = if r.stargazers_count > 0 {
                format!(" ★{}", r.stargazers_count)
            } else {
                String::new()
            };
            let mut short_name = r.full_name.clone();
            if short_name.chars().count() > 30 {
                short_name = short_name.chars().take(29).collect::<String>() + "…";
            }
            let item_title = format!("{lang_tag}{short_name}{star_tag}{listed_tag}");
            unsafe {
                let item = NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &NSString::from_str(&item_title),
                    Some(objc2::sel!(hubPickGitHubRepo:)),
                    &NSString::from_str(""),
                );
                item.setTag((idx + 1) as isize);
                item.setTarget(Some(target));
                if selected == Some(idx) {
                    item.setState(NSControlStateValueOn);
                }
                menu.addItem(&item);
            }
        }
        if repos.len() > max_items {
            menu.addItem(&NSMenuItem::separatorItem(mtm));
            let extra = repos.len() - max_items;
            let more_lbl = match lang {
                Lang::Zh => format!("另有 {extra} 个仓库可在下方直接填写链接"),
                Lang::En => format!("{extra} more repos — paste URL below"),
            };
            unsafe {
                let hint = NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &NSString::from_str(&more_lbl),
                    None,
                    &NSString::from_str(""),
                );
                hint.setEnabled(false);
                menu.addItem(&hint);
            }
        }

        popup_menu_inside_window(&menu, sender, &self.ivars().window);
    }

    pub(super) fn handle_pick_github_repo(&self, sender: &NSMenuItem) {
        let lang = self.ivars().lang.get();
        let sel = sender.tag();
        if sel <= 0 {
            self.ivars().selected_repo_idx.set(None);
            self.rebuild_ui();
            return;
        }
        let repo_idx = (sel - 1) as usize;
        let Some(repo) = self.ivars().github_repos.borrow().get(repo_idx).cloned() else {
            return;
        };
        let Some(session) = self.ivars().github_session.borrow().clone() else {
            return;
        };

        // Check if this repo is already listed in the registry
        let repo_norm = normalize_repo_identity(&repo.html_url);
        let already_listed = self
            .ivars()
            .catalog
            .borrow()
            .iter()
            .find(|spec| normalize_repo_identity(&spec.repo_url) == repo_norm)
            .map(|s| s.name.clone());
        if let Some(existing_name) = already_listed {
            self.ivars().selected_repo_idx.set(None);
            self.rebuild_ui();
            self.show_toast(
                    &match lang {
                        Lang::Zh => format!(
                            "仓库 {} 已上架为「{existing_name}」，无需重复提交；可在「我的作品」直接编辑",
                            repo.full_name
                        ),
                        Lang::En => format!(
                            "{} is already listed as {existing_name}; edit it under My Apps",
                            repo.full_name
                        ),
                    },
                    ToastTone::Warning,
                );
            return;
        }

        let mut draft = self.capture_submit_draft();
        draft.mode = SubmissionMode::GithubReleases;
        draft.name = repo.suggested_app_name();
        draft.id.clear();
        draft.author = if repo.owner.eq_ignore_ascii_case(&session.login) {
            session.display_name().to_string()
        } else {
            repo.owner.clone()
        };
        draft.github_handle = session.login.clone();
        draft.bundle_id = repo.suggested_bundle_id();
        draft.repo_url = repo.html_url.clone();
        draft.icon_url.clear();
        if !repo.description.is_empty() {
            draft.tagline = repo.description.clone();
        }
        if repo.is_rust() && draft.rust_stack.trim().is_empty() {
            draft.rust_stack = "Rust · macOS Native".to_string();
        }
        *self.ivars().submit_draft.borrow_mut() = draft;
        *self.ivars().last_submission_result.borrow_mut() = None;
        self.ivars().selected_repo_idx.set(Some(repo_idx));
        *self.ivars().last_release_probe.borrow_mut() = Some(match lang {
            Lang::Zh => format!("正在探测 {} 的最新 GitHub Release 与图标…", repo.full_name),
            Lang::En => format!("Probing latest Release & icon for {}…", repo.full_name),
        });
        self.rebuild_ui();

        let full_name = repo.full_name.clone();
        let default_branch = repo.default_branch.clone();
        let app_name = repo.suggested_app_name();
        let token = session.access_token.clone();

        std::thread::spawn(move || {
            let probe = fetch_latest_release_probe(&token, &full_name);
            let discovered_icon = probe_repo_icon_url(&token, &full_name, &default_branch);
            DispatchQueue::main().exec_async(move || {
                    ACTIVE_CONTROLLER.with(|cell| {
                        if let Some(ref ctrl) = *cell.borrow() {
                            if let Some(icon_url) = discovered_icon {
                                let mut d = ctrl.capture_submit_draft();
                                if d.icon_url.trim().is_empty() {
                                    d.icon_url = icon_url;
                                    *ctrl.ivars().submit_draft.borrow_mut() = d;
                                }
                            }
                            let lang = ctrl.ivars().lang.get();
                            let (status_line, tone) = match probe {
                                Some(p) => match (&p.asset_name, lang) {
                                    (Some(asset), Lang::Zh) => (
                                        format!(
                                            "✓ 已自动填充 {app_name} · 检测到最新 Release v{}（{asset}）",
                                            p.version
                                        ),
                                        ToastTone::Success,
                                    ),
                                    (Some(asset), Lang::En) => (
                                        format!(
                                            "✓ Filled {app_name} · Found latest Release v{} ({asset})",
                                            p.version
                                        ),
                                        ToastTone::Success,
                                    ),
                                    (None, Lang::Zh) => (
                                        format!(
                                            "✓ 已自动填充 {app_name} · 检测到 Release v{}（暂未见 .dmg/.zip 资产）",
                                            p.version
                                        ),
                                        ToastTone::Info,
                                    ),
                                    (None, Lang::En) => (
                                        format!(
                                            "✓ Filled {app_name} · Found Release v{} (no .dmg/.zip asset yet)",
                                            p.version
                                        ),
                                        ToastTone::Info,
                                    ),
                                },
                                None => (
                                    match lang {
                                        Lang::Zh => format!(
                                            "✓ 已自动填充 {app_name} 的仓库信息（暂未检测到正式 Release）"
                                        ),
                                        Lang::En => format!(
                                            "✓ Auto-filled {app_name} from GitHub (no published Release yet)"
                                        ),
                                    },
                                    ToastTone::Info,
                                ),
                            };
                            *ctrl.ivars().last_release_probe.borrow_mut() =
                                Some(status_line.clone());
                            if ctrl.ivars().active_tab.get() == NavTab::Submit
                                && ctrl.ivars().dev_subtab.get() == DevSubTab::SubmitNew
                            {
                                ctrl.rebuild_ui();
                            }
                            ctrl.show_toast(&status_line, tone);
                        }
                    });
                });
        });
    }

    pub(super) fn handle_open_category_picker(&self, sender: &NSButton) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let lang = self.ivars().lang.get();
        let current = self.ivars().submit_draft.borrow().category;
        let menu = NSMenu::new(mtm);
        let target: &AnyObject = self;
        let items = [
            (0isize, AppCategory::System, lang.pick("系统工具", "System")),
            (1isize, AppCategory::Media, lang.pick("媒体影像", "Media")),
            (
                2isize,
                AppCategory::Developer,
                lang.pick("编程开发", "Developer"),
            ),
        ];
        for (tag, cat, title) in items {
            unsafe {
                let item = NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &NSString::from_str(title),
                    Some(objc2::sel!(hubPickSubmitCategory:)),
                    &NSString::from_str(""),
                );
                item.setTag(tag);
                item.setTarget(Some(target));
                if cat == current {
                    item.setState(NSControlStateValueOn);
                }
                menu.addItem(&item);
            }
        }
        popup_menu_inside_window(&menu, sender, &self.ivars().window);
    }

    pub(super) fn handle_open_mode_picker(&self, sender: &NSButton) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let lang = self.ivars().lang.get();
        let current = self.ivars().submit_draft.borrow().mode;
        let menu = NSMenu::new(mtm);
        let target: &AnyObject = self;
        let items = [
            (
                0isize,
                SubmissionMode::GithubReleases,
                lang.pick("GitHub 自动追踪（推荐）", "GitHub Auto-Sync (Recommended)"),
            ),
            (
                1isize,
                SubmissionMode::Ed25519Manifest,
                lang.pick("Ed25519 签名清单 (latest.json)", "Ed25519 Signed Manifest"),
            ),
            (
                2isize,
                SubmissionMode::VerifiedArchive,
                lang.pick(
                    "单版本固定安装包 (.dmg / .zip)",
                    "Fixed Archive (.dmg / .zip)",
                ),
            ),
        ];
        for (tag, mode, title) in items {
            unsafe {
                let item = NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &NSString::from_str(title),
                    Some(objc2::sel!(hubPickSubmitMode:)),
                    &NSString::from_str(""),
                );
                item.setTag(tag);
                item.setTarget(Some(target));
                if mode == current {
                    item.setState(NSControlStateValueOn);
                }
                menu.addItem(&item);
            }
        }
        popup_menu_inside_window(&menu, sender, &self.ivars().window);
    }

    pub(super) fn handle_copy_submission_template(&self) {
        let draft = self.capture_submit_draft();
        let lang = self.ivars().lang.get();
        if let Err(dup) = draft.check_duplicates(&self.ivars().catalog.borrow(), lang) {
            if let Some(mtm) = MainThreadMarker::new() {
                show_alert(
                    lang.pick("检测到重复上架", "Duplicate App Detected"),
                    &dup,
                    NSAlertStyle::Warning,
                    lang.pick("知道了", "OK"),
                    mtm,
                );
            }
            return;
        }
        let json_str = draft.to_manifest_json();
        let ok = copy_text_to_pasteboard(&json_str);
        if ok {
            self.set_feedback_confirmed(
                "copy_submission",
                Some(lang.pick("✓ 已复制", "✓ Copied").to_string()),
                1250,
            );
        }
        self.show_toast(
            if ok {
                lang.pick(
                    "已根据当前表单生成并复制标准 JSON 清单",
                    "Generated & copied manifest JSON from current form",
                )
            } else {
                lang.pick("写入剪贴板失败", "Failed to copy manifest JSON")
            },
            if ok {
                ToastTone::Success
            } else {
                ToastTone::Warning
            },
        );
    }

    pub(super) fn handle_copy_script_example(&self) {
        const TEMPLATE: &str = r##"# 1. 脚本文件路径：app-scripts/<app-id>/setup-helper.sh
#!/bin/sh
set -e
APP_PATH="${MISTHUB_APP_PATH:-/Applications/YourApp.app}"
[ -d "$APP_PATH" ] || { echo "未找到应用：$APP_PATH"; exit 1; }
echo "检测完成：$MISTHUB_APP_ID ($APP_PATH)"

# 2. 在 apps/<app-id>.json 中声明（SHA-256 由注册表 CI 自动锁定）：
# "auditedScripts": [
#   {
#     "id": "setup-helper",
#     "titleZh": "检测运行环境",
#     "titleEn": "Inspect Runtime",
#     "descriptionZh": "说明脚本用途与影响范围（展示在风险确认弹窗中）",
#     "descriptionEn": "Explain what this script does",
#     "scriptPath": "app-scripts/<app-id>/setup-helper.sh"
#   }
# ]
"##;
        let ok = copy_text_to_pasteboard(TEMPLATE);
        let lang = self.ivars().lang.get();
        if ok {
            self.set_feedback_confirmed(
                "copy_script_tpl",
                Some(lang.pick("✓ 已复制", "✓ Copied").to_string()),
                1250,
            );
        }
        self.show_toast(
            if ok {
                lang.pick(
                    "已复制辅助脚本与 auditedScripts 清单示例",
                    "Copied audited script & manifest JSON template",
                )
            } else {
                lang.pick("写入剪贴板失败", "Failed to copy template")
            },
            if ok {
                ToastTone::Success
            } else {
                ToastTone::Warning
            },
        );
    }
}
