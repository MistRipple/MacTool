use super::*;
pub(super) fn handle_history_action(
    st: &Rc<AppState>,
    action: HistoryAction,
    mtm: MainThreadMarker,
) {
    match action {
        HistoryAction::SearchChanged(q) => {
            if let Some(view) = st.history_view.borrow().as_ref() {
                view.end_editing();
            }
            *st.search_query.borrow_mut() = q;
            reload_panel_data(st, mtm);
        }
        HistoryAction::FilterChanged(tab) => {
            if let Some(view) = st.history_view.borrow().as_ref() {
                view.end_editing();
            }
            st.active_filter.set(tab);
            reload_panel_data(st, mtm);
        }
        HistoryAction::ActivateItem {
            id,
            shift_pressed,
            copy_only,
        } => {
            let target = st.previous_app.borrow().clone();
            activate_clip_item(st, id, shift_pressed, copy_only, target, None, mtm);
        }
        HistoryAction::TogglePinItem(id) => {
            if let Some(item) = load_item(st, id, mtm) {
                if let Err(error) = st.db.set_pinned(id, !item.is_pinned) {
                    show_hud(st, &error, mtm);
                    return;
                }
                reload_panel_data(st, mtm);
                show_hud(
                    st,
                    if !item.is_pinned {
                        current_lang(st).t(
                            "已置顶（免疫自动清理）",
                            "Pinned · Excluded from automatic cleanup",
                        )
                    } else {
                        current_lang(st).t("已取消置顶", "Unpinned")
                    },
                    mtm,
                );
            }
        }
        HistoryAction::DeleteItem(id) => {
            if let Err(error) = st.db.delete_item(id) {
                show_hud(st, &error, mtm);
                return;
            }
            if let Some(view) = st.history_view.borrow().as_ref()
                && view.selected_item().is_some_and(|item| item.id == id)
            {
                view.end_editing();
            }
            if let Err(error) = collect_unreferenced(&st.db, &st.blobs) {
                show_hud(st, &error, mtm);
            }
            reload_panel_data(st, mtm);
        }
        HistoryAction::PromptNote(id) => {
            if let Some(item) = load_item(st, id, mtm) {
                hide_panel(st);
                if let Some(new_note) = prompt_single_line_input(
                    current_lang(st).t("设置条目备注 / 别名", "Edit Note or Alias"),
                    current_lang(st).t("备注将置顶显示并参与全文与拼音检索（留空可清除备注）：", "The note appears on the item and can be searched. Leave it blank to remove it."),
                    &item.note, false, current_lang(st),
                    mtm,
                ) {
                    match st.db.set_item_note(id, new_note.trim()) {
                        Ok(()) => show_hud(st, current_lang(st).t("已更新备注", "Note saved"), mtm),
                        Err(error) => show_hud(st, &error, mtm),
                    }
                }
                present_history_panel(st, mtm);
            }
        }
        HistoryAction::SaveEditedText {
            id,
            new_text,
            and_paste,
        } => {
            save_edited_item_text(st, id, &new_text, and_paste, mtm);
        }
        HistoryAction::PromptEditDialog(id) => {
            if let Some(item) = load_item(st, id, mtm) {
                hide_panel(st);
                let mut draft = item.plain_text;
                loop {
                    let Some((edited, and_paste)) =
                        prompt_multiline_editor(&draft, current_lang(st), mtm)
                    else {
                        present_history_panel(st, mtm);
                        break;
                    };
                    if save_edited_item_text(st, id, &edited, and_paste, mtm) {
                        if !and_paste {
                            present_history_panel(st, mtm);
                        }
                        break;
                    }
                    draft = edited;
                }
            }
        }
        HistoryAction::ApplyQuickAction { id, action } => {
            if let Some(item) = load_item(st, id, mtm) {
                match apply_text_action(&item.plain_text, action) {
                    Ok(result) => {
                        deliver_plain_text(st, &result, false, mtm);
                    }
                    Err(err) => {
                        show_hud(st, &err, mtm);
                    }
                }
            }
        }
        HistoryAction::CopyOcrText(id) => {
            if let Some(item) = load_item(st, id, mtm) {
                if !item.ocr_text.trim().is_empty() {
                    if deliver_plain_text(st, item.ocr_text.trim(), true, mtm) {
                        show_hud(
                            st,
                            current_lang(st).t("已提取并复制图中文字", "Image text copied"),
                            mtm,
                        );
                    }
                } else {
                    show_hud(
                        st,
                        current_lang(st).t(
                            "该图片暂无可提取的文字",
                            "No text has been recognized in this image",
                        ),
                        mtm,
                    );
                }
            }
        }
        HistoryAction::SaveImageAs(id) => {
            let Some(item) = load_item(st, id, mtm) else {
                return;
            };
            let Some(hash) = item.blob_hash.as_deref() else {
                show_hud(
                    st,
                    current_lang(st).t("图片附件丢失", "Image attachment missing"),
                    mtm,
                );
                return;
            };
            let ext = item.blob_ext.as_deref().unwrap_or("png");
            match st.blobs.read_blob(hash, ext) {
                Ok(bytes) => {
                    hide_panel(st);
                    if let Err(error) = save_image_dialog(&bytes, ext, current_lang(st), mtm) {
                        show_hud(st, &error, mtm);
                    }
                }
                Err(error) => show_hud(st, &error.to_string(), mtm),
            }
        }
        HistoryAction::BodyUnavailable => show_hud(
            st,
            current_lang(st).t(
                "原记录已更改或读取失败",
                "The original item changed or could not be loaded",
            ),
            mtm,
        ),
        HistoryAction::OpenUrl(id) => {
            let Some(item) = load_item(st, id, mtm) else {
                return;
            };
            let url = item.plain_text;
            if !st.pin_window.get() {
                hide_panel(st);
            }
            if !open_external_url(&url) {
                show_hud(
                    st,
                    current_lang(st).t("无法打开链接", "Couldn’t open this link"),
                    mtm,
                );
            }
        }
        HistoryAction::RevealInFinder(path) => {
            if !st.pin_window.get() {
                hide_panel(st);
            }
            reveal_in_finder(&path);
        }
        HistoryAction::AddToPasteStack(id) => {
            let mut stack = st.paste_stack.borrow_mut();
            stack.push(id);
            let len = stack.len();
            let order = stack.order;
            drop(stack);
            if let Some(ref bar) = *st.stack_bar.borrow() {
                bar.update(true, len, order, current_lang(st), current_theme(st), mtm);
            }
            reload_panel_data(st, mtm);
            show_hud(
                st,
                &match current_lang(st) {
                    Lang::Zh => format!("已加入粘贴队列（共 {len} 项）"),
                    Lang::En => format!("Added to Paste Stack ({len})"),
                },
                mtm,
            );
        }
        HistoryAction::IgnoreSourceApp {
            bundle_id,
            app_name,
        } => {
            let mut settings = st.settings.borrow().clone();
            if !settings
                .ignored_bundle_ids
                .iter()
                .any(|b| b.eq_ignore_ascii_case(&bundle_id))
            {
                settings.ignored_bundle_ids.push(bundle_id);
                if !apply_updated_settings(st, settings, mtm) {
                    return;
                }
            }
            show_hud(
                st,
                &match current_lang(st) {
                    Lang::Zh => format!("已将「{app_name}」加入隐私黑名单"),
                    Lang::En => format!("Ignoring copies from {app_name}"),
                },
                mtm,
            );
        }
        HistoryAction::ToggleItemPinboard {
            item_id,
            pinboard_id,
            currently_member,
        } => {
            let result = if currently_member {
                st.db.remove_item_from_pinboard(pinboard_id, item_id)
            } else {
                st.db.add_item_to_pinboard(pinboard_id, item_id)
            };
            if let Err(error) = result {
                show_hud(st, &error, mtm);
            }
            reload_panel_data(st, mtm);
        }
        HistoryAction::PromptCreatePinboard => {
            hide_panel(st);
            prompt_and_create_pinboard(st, mtm);
            present_history_panel(st, mtm);
        }
        HistoryAction::ShowSplitPreview => {
            let mut settings = st.settings.borrow().clone();
            settings.layout_mode = LayoutMode::VerticalSplit;
            apply_updated_settings(st, settings, mtm);
        }
        HistoryAction::CycleLayoutMode => {
            let mut settings = st.settings.borrow().clone();
            settings.layout_mode = match settings.layout_mode {
                LayoutMode::VerticalSplit => LayoutMode::VerticalCompact,
                LayoutMode::VerticalCompact => LayoutMode::HorizontalBottom,
                LayoutMode::HorizontalBottom => LayoutMode::VerticalSplit,
            };
            apply_updated_settings(st, settings, mtm);
        }
        HistoryAction::TogglePasteStackMode => {
            toggle_paste_stack_mode(st, mtm);
        }
        HistoryAction::TogglePinWindow => {
            let next = !st.pin_window.get();
            st.pin_window.set(next);
            reload_panel_data(st, mtm);
            show_hud(
                st,
                if next {
                    current_lang(st).t("已钉住浮窗（点选条目不会自动关闭）", "Panel pinned")
                } else {
                    current_lang(st).t("已取消钉住浮窗", "Panel unpinned")
                },
                mtm,
            );
        }
        HistoryAction::OpenSettings => {
            hide_panel(st);
            open_settings_window(st, None, mtm);
        }
        HistoryAction::OpenAccessibilityFix => {
            hide_panel(st);
            open_settings_window(st, Some(SettingsTab::Shortcuts), mtm);
        }
        HistoryAction::ClosePanel => {
            hide_panel(st);
        }
    }
}

pub(super) enum ClipWriteOutcome {
    Copied,
    AwaitingPaste,
    Deleted,
    Failed,
}

pub(super) fn activate_clip_item(
    st: &Rc<AppState>,
    id: i64,
    shift_pressed: bool,
    copy_only: bool,
    target: Option<Retained<NSRunningApplication>>,
    stack_index: Option<usize>,
    mtm: MainThreadMarker,
) -> ClipWriteOutcome {
    let item = match st.db.get_item(id) {
        Ok(Some(item)) => item,
        Ok(None) => {
            show_hud(
                st,
                current_lang(st).t("此条历史已删除", "This history item was deleted"),
                mtm,
            );
            return ClipWriteOutcome::Deleted;
        }
        Err(error) => {
            show_hud(st, &error, mtm);
            return ClipWriteOutcome::Failed;
        }
    };
    let settings = st.settings.borrow().clone();
    let prefer_plain = if shift_pressed {
        !settings.plain_text_default
    } else {
        settings.plain_text_default
    };

    let new_cc = match write_item_to_pasteboard(&item, &st.blobs, prefer_plain) {
        Ok(new_cc) => {
            st.last_change_count.set(new_cc);
            if let Err(error) = st.db.touch_item_used(id) {
                eprintln!("Reko: updating item usage failed: {error}");
            }
            new_cc
        }
        Err(e) => {
            show_hud(st, &e, mtm);
            return ClipWriteOutcome::Failed;
        }
    };

    if !st.pin_window.get() {
        hide_panel(st);
    }

    perform_optional_auto_paste(
        st,
        copy_only,
        target,
        new_cc,
        stack_index.map(|index| (index, id)),
        mtm,
    )
}

fn deliver_plain_text(
    st: &Rc<AppState>,
    text: &str,
    copy_only: bool,
    mtm: MainThreadMarker,
) -> bool {
    let target = st.previous_app.borrow().clone();
    let new_cc = match write_plain_text_to_pasteboard(text) {
        Ok(cc) => cc,
        Err(error) => {
            show_hud(st, &error, mtm);
            return false;
        }
    };
    st.last_change_count.set(new_cc);
    if !st.pin_window.get() && !copy_only {
        hide_panel(st);
    }
    perform_optional_auto_paste(st, copy_only, target, new_cc, None, mtm);
    true
}

fn perform_optional_auto_paste(
    st: &Rc<AppState>,
    copy_only: bool,
    target: Option<Retained<NSRunningApplication>>,
    generation: isize,
    stack_item: Option<(usize, i64)>,
    mtm: MainThreadMarker,
) -> ClipWriteOutcome {
    let lang = current_lang(st);
    let manual = lang.t("已复制 · 按 ⌘V 粘贴", "Copied · Press ⌘V to paste");
    if copy_only || !st.settings.borrow().auto_paste {
        show_hud(st, manual, mtm);
        return ClipWriteOutcome::Copied;
    }
    if !is_accessibility_trusted() {
        show_hud(
            st,
            lang.t(
                "已复制 · 自动粘贴需要辅助功能权限",
                "Copied · Auto-paste needs Accessibility permission",
            ),
            mtm,
        );
        return ClipWriteOutcome::Copied;
    }
    let Some(target) = target else {
        show_hud(st, manual, mtm);
        return ClipWriteOutcome::Copied;
    };
    let current = NSWorkspace::sharedWorkspace().frontmostApplication();
    if current.as_deref() != Some(&target) {
        // Restore focus only from Reko's own dialog. A user-selected external
        // app must keep focus even if a panel or activation callback is stale.
        #[allow(deprecated)]
        let restoring = current
            .as_ref()
            .is_some_and(|app| app.processIdentifier() as u32 == std::process::id())
            && !target.isTerminated()
            && target
                .activateWithOptions(NSApplicationActivationOptions::ActivateIgnoringOtherApps);
        if !restoring {
            show_hud(st, manual, mtm);
            return ClipWriteOutcome::Copied;
        }
    }
    let weak = Rc::downgrade(st);
    let pending = stack_item.map(|(index, id)| (generation, index, id));
    if pending.is_some() {
        st.pending_stack_write.set(pending);
    }
    let block = RcBlock::new(move |_t: NonNull<NSTimer>| {
        let Some(st) = weak.upgrade() else { return };
        if pending.is_some() {
            if pending != st.pending_stack_write.get() {
                return;
            }
            st.pending_stack_write.set(None);
        }
        let unchanged = current_change_count() == generation;
        if !unchanged {
            if st.last_change_count.get() == generation {
                show_hud(
                    &st,
                    lang.t(
                        "剪贴板已更新，已取消粘贴",
                        "Clipboard changed · Paste canceled",
                    ),
                    mtm,
                );
            }
        } else if !synthesize_cmd_v(&target) {
            show_hud(&st, manual, mtm);
        }
        if unchanged && let Some((_, index, id)) = pending {
            consume_stack_item(&st, index, id, mtm);
        }
    });
    let _ = unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.045, false, &block) };
    ClipWriteOutcome::AwaitingPaste
}

fn save_edited_item_text(
    st: &Rc<AppState>,
    id: i64,
    new_text: &str,
    and_paste: bool,
    mtm: MainThreadMarker,
) -> bool {
    let item = match st.db.get_item(id) {
        Ok(Some(item)) => item,
        Ok(None) => {
            show_hud(
                st,
                current_lang(st).t("此条历史已删除", "This history item was deleted"),
                mtm,
            );
            return false;
        }
        Err(error) => {
            show_hud(st, &error, mtm);
            return false;
        }
    };
    let new_kind = classify_text_kind(new_text, false);
    let new_hash = compute_content_hash(ClipKind::Text, new_text.as_bytes());
    let (py_full, py_init) = build_combined_pinyin(&item.note, new_text, "");
    let saved = st
        .db
        .update_text_content(id, new_text, &new_hash, new_kind, &py_full, &py_init);
    if let Err(error) = saved {
        let message = current_lang(st).t("保存失败", "Save failed");
        show_hud(st, &format!("{message} · {error}"), mtm);
        return false;
    }
    if let Some(view) = st.history_view.borrow().as_ref() {
        view.end_editing();
    }
    reload_panel_data(st, mtm);
    if and_paste {
        deliver_plain_text(st, new_text, false, mtm);
    } else {
        show_hud(st, current_lang(st).t("已保存修改", "Changes saved"), mtm);
    }
    true
}
