use super::*;

impl HistoryPanelView {
    pub(super) fn build_context_menu(
        &self,
        item_id: i64,
        mtm: MainThreadMarker,
    ) -> Retained<NSMenu> {
        let menu = NSMenu::initWithTitle(mtm.alloc::<NSMenu>(), &NSString::from_str(""));
        let Some(item) = self
            .items
            .borrow()
            .iter()
            .map(|r| &r.summary)
            .find(|i| i.id == item_id)
            .cloned()
        else {
            return menu;
        };
        let lang = self.lang.get();
        self.menu_table.borrow_mut().clear();

        let add_item = |m: &NSMenu, title: &str, action: HistoryAction| {
            let mut tbl = self.menu_table.borrow_mut();
            let tag = tbl.len() as isize;
            tbl.push(action);
            drop(tbl);
            let mi = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    mtm.alloc::<NSMenuItem>(),
                    &NSString::from_str(title),
                    Some(sel!(onTagAction:)),
                    &NSString::from_str(""),
                )
            };
            mi.setTag(tag);
            unsafe {
                mi.setTarget(Some(&self.menu_target));
            }
            m.addItem(&mi);
        };

        add_item(
            &menu,
            lang.t("粘贴 / 选用", "Paste / Use"),
            HistoryAction::ActivateItem {
                id: item.id,
                shift_pressed: false,
                copy_only: false,
            },
        );
        if item.kind == ClipKind::Rtf {
            let alt_title = if self.plain_text_default.get() {
                lang.t("保留富文本格式粘贴", "Paste with Rich Formatting")
            } else {
                lang.t("以纯文本粘贴", "Paste as Plain Text")
            };
            add_item(
                &menu,
                alt_title,
                HistoryAction::ActivateItem {
                    id: item.id,
                    shift_pressed: true,
                    copy_only: false,
                },
            );
        }
        add_item(
            &menu,
            lang.t("仅复制到剪贴板", "Copy Only"),
            HistoryAction::ActivateItem {
                id: item.id,
                shift_pressed: false,
                copy_only: true,
            },
        );
        menu.addItem(&NSMenuItem::separatorItem(mtm));

        if item.is_text_editable() {
            add_item(
                &menu,
                lang.t("在线编辑文本…", "Edit Text…"),
                HistoryAction::PromptEditDialog(item.id),
            );

            let qa_parent = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    mtm.alloc::<NSMenuItem>(),
                    &NSString::from_str(lang.t("快捷加工并粘贴", "Quick Actions")),
                    None,
                    &NSString::from_str(""),
                )
            };
            let qa_sub = NSMenu::initWithTitle(mtm.alloc::<NSMenu>(), &NSString::from_str(""));
            for &qa in TextQuickAction::ALL {
                add_item(
                    &qa_sub,
                    qa.label_i18n(lang),
                    HistoryAction::ApplyQuickAction {
                        id: item.id,
                        action: qa,
                    },
                );
            }
            qa_parent.setSubmenu(Some(&qa_sub));
            menu.addItem(&qa_parent);
        }

        if item.kind == ClipKind::Image {
            add_item(
                &menu,
                lang.t("提取并复制图中文字 (OCR)", "Copy Text from Image (OCR)"),
                HistoryAction::CopyOcrText(item.id),
            );
            add_item(
                &menu,
                lang.t("图片另存为…", "Save Image As…"),
                HistoryAction::SaveImageAs(item.id),
            );
        }
        if item.kind == ClipKind::Link {
            add_item(
                &menu,
                lang.t("在默认浏览器中打开", "Open in Default Browser"),
                HistoryAction::OpenUrl(item.id),
            );
        }
        if item.kind == ClipKind::File
            && let Some(first) = item.file_paths.first()
        {
            add_item(
                &menu,
                lang.t("在 Finder 中显示", "Reveal in Finder"),
                HistoryAction::RevealInFinder(first.clone()),
            );
        }

        menu.addItem(&NSMenuItem::separatorItem(mtm));
        add_item(
            &menu,
            lang.t("添加 / 修改备注…", "Add / Edit Note…"),
            HistoryAction::PromptNote(item.id),
        );
        add_item(
            &menu,
            if item.is_pinned {
                lang.t("取消置顶", "Unpin")
            } else {
                lang.t("置顶此条", "Pin Item")
            },
            HistoryAction::TogglePinItem(item.id),
        );
        add_item(
            &menu,
            lang.t("加入连续粘贴队列", "Add to Paste Stack"),
            HistoryAction::AddToPasteStack(item.id),
        );

        let pb_parent = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                mtm.alloc::<NSMenuItem>(),
                &NSString::from_str(lang.t("加入分组收藏夹", "Add to Pinboard")),
                None,
                &NSString::from_str(""),
            )
        };
        let pb_sub = NSMenu::initWithTitle(mtm.alloc::<NSMenu>(), &NSString::from_str(""));
        for pb in self.pinboards.borrow().iter() {
            let member = item.pinboard_ids.contains(&pb.id);
            let title = if member {
                format!("✓ {}", pb.name)
            } else {
                pb.name.clone()
            };
            add_item(
                &pb_sub,
                &title,
                HistoryAction::ToggleItemPinboard {
                    item_id: item.id,
                    pinboard_id: pb.id,
                    currently_member: member,
                },
            );
        }
        if !self.pinboards.borrow().is_empty() {
            pb_sub.addItem(&NSMenuItem::separatorItem(mtm));
        }
        add_item(
            &pb_sub,
            lang.t("新建分组…", "New Pinboard…"),
            HistoryAction::PromptCreatePinboard,
        );
        pb_parent.setSubmenu(Some(&pb_sub));
        menu.addItem(&pb_parent);

        menu.addItem(&NSMenuItem::separatorItem(mtm));
        if !item.source_bundle_id.is_empty() {
            let app_label = if item.source_app_name.is_empty() {
                &item.source_bundle_id
            } else {
                &item.source_app_name
            };
            let ig_title = match lang {
                Lang::Zh => format!("忽略来自「{app_label}」的复制"),
                Lang::En => format!("Ignore copies from “{app_label}”"),
            };
            add_item(
                &menu,
                &ig_title,
                HistoryAction::IgnoreSourceApp {
                    bundle_id: item.source_bundle_id.clone(),
                    app_name: app_label.to_string(),
                },
            );
        }
        add_item(
            &menu,
            lang.t("删除此条", "Delete Item"),
            HistoryAction::DeleteItem(item.id),
        );
        menu
    }
}
