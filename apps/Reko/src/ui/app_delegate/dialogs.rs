use super::*;
pub(super) fn confirm_and_clear_history(st: &Rc<AppState>, mtm: MainThreadMarker) {
    let lang = current_lang(st);
    hide_panel(st);
    activate_reko_app(mtm);
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Warning);
    alert.setMessageText(&NSString::from_str(
        lang.t("清空未置顶剪贴板历史？", "Clear Unpinned History?"),
    ));
    let clear_board = st.settings.borrow().clear_system_pasteboard_on_clear;
    let mut details = lang.t("已置顶或收藏到分组的条目将保留。其余条目与未使用附件将被永久删除。", "Pinned items and items in pinboards will be kept. All other items and unused attachments will be deleted permanently.").to_owned();
    if clear_board {
        details.push_str(lang.t(
            " 系统剪贴板也将被清空。",
            " The system clipboard will also be cleared.",
        ));
    }
    alert.setInformativeText(&NSString::from_str(&details));
    alert.addButtonWithTitle(&NSString::from_str(lang.t("确认清空", "Clear History")));
    alert.addButtonWithTitle(&NSString::from_str(lang.t("取消", "Cancel")));
    if alert.runModal() == NSAlertFirstButtonReturn {
        if let Err(error) = st
            .db
            .clear_unpinned()
            .and_then(|_| collect_unreferenced(&st.db, &st.blobs))
        {
            show_hud(st, &error, mtm);
            return;
        }
        if clear_board {
            let cc = clear_system_pasteboard();
            st.last_change_count.set(cc);
        }
        show_hud(
            st,
            current_lang(st).t("已清空未置顶历史", "Unpinned history cleared"),
            mtm,
        );
    }
}

pub(super) fn prompt_and_create_pinboard(st: &Rc<AppState>, mtm: MainThreadMarker) {
    if let Some(name) = prompt_single_line_input(
        current_lang(st).t("新建分组收藏夹（Pinboard）", "Create Pinboard"),
        current_lang(st).t(
            "输入分组名称（例如：常用命令、发票财务、工作模板）：",
            "Enter a name for this pinboard.",
        ),
        "",
        false,
        current_lang(st),
        mtm,
    ) {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            let count = match st.db.list_pinboards() {
                Ok(items) => items.len(),
                Err(error) => {
                    show_hud(st, &error, mtm);
                    return;
                }
            };
            let color = PINBOARD_PALETTE[count % PINBOARD_PALETTE.len()];
            match st.db.create_pinboard(trimmed, color) {
                Ok(_) => show_hud(
                    st,
                    &match current_lang(st) {
                        Lang::Zh => format!("已创建分组「{trimmed}」"),
                        Lang::En => format!("Created pinboard “{trimmed}”"),
                    },
                    mtm,
                ),
                Err(e) => show_hud(st, &e, mtm),
            }
        }
    }
}

pub(super) fn prompt_single_line_input(
    title: &str,
    info: &str,
    initial: &str,
    secure: bool,
    lang: Lang,
    mtm: MainThreadMarker,
) -> Option<String> {
    activate_reko_app(mtm);
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Informational);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(info));
    alert.addButtonWithTitle(&NSString::from_str(lang.t("确定", "OK")));
    alert.addButtonWithTitle(&NSString::from_str(lang.t("取消", "Cancel")));
    let frame = CGRect::new(CGPoint::ZERO, CGSize::new(300.0, 24.0));
    let input = if secure {
        objc2_app_kit::NSSecureTextField::initWithFrame(mtm.alloc(), frame).into_super()
    } else {
        NSTextField::initWithFrame(mtm.alloc(), frame)
    };
    input.setStringValue(&NSString::from_str(initial));
    alert.setAccessoryView(Some(&input));
    let _ = alert.window().makeFirstResponder(Some(&input));

    if alert.runModal() == NSAlertFirstButtonReturn {
        Some(input.stringValue().to_string())
    } else {
        None
    }
}

pub(super) fn prompt_multiline_editor(
    initial: &str,
    lang: Lang,
    mtm: MainThreadMarker,
) -> Option<(String, bool)> {
    activate_reko_app(mtm);
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Informational);
    alert.setMessageText(&NSString::from_str(
        lang.t("在线编辑历史文本", "Edit Clipboard Text"),
    ));
    alert.setInformativeText(&NSString::from_str(lang.t(
        "修改后可保存回历史，或直接保存并粘贴：",
        "Save the edited text to history, or save and paste it.",
    )));
    alert.addButtonWithTitle(&NSString::from_str(lang.t("保存并粘贴", "Save and Paste")));
    alert.addButtonWithTitle(&NSString::from_str(lang.t("仅保存", "Save Only")));
    alert.addButtonWithTitle(&NSString::from_str(lang.t("取消", "Cancel")));

    let sv = NSScrollView::initWithFrame(
        mtm.alloc::<NSScrollView>(),
        CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(380.0, 180.0)),
    );
    sv.setHasVerticalScroller(true);
    let tv = NSTextView::initWithFrame(
        mtm.alloc::<NSTextView>(),
        CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(365.0, 180.0)),
    );
    tv.setEditable(true);
    tv.setSelectable(true);
    tv.setRichText(false);
    tv.setFont(Some(&NSFont::systemFontOfSize_weight(12.5, unsafe {
        NSFontWeightRegular
    })));
    tv.setString(&NSString::from_str(initial));
    sv.setDocumentView(Some(&tv));
    alert.setAccessoryView(Some(&sv));
    let _ = alert.window().makeFirstResponder(Some(&tv));

    let resp = alert.runModal();
    if resp == NSAlertFirstButtonReturn {
        Some((tv.string().to_string(), true))
    } else if resp == objc2_app_kit::NSAlertSecondButtonReturn {
        Some((tv.string().to_string(), false))
    } else {
        None
    }
}

pub(super) fn save_image_dialog(
    bytes: &[u8],
    ext: &str,
    lang: Lang,
    mtm: MainThreadMarker,
) -> Result<(), String> {
    activate_reko_app(mtm);
    let panel = NSSavePanel::savePanel(mtm);
    panel.setTitle(Some(&NSString::from_str(
        lang.t("图片另存为", "Save Image As"),
    )));
    panel.setNameFieldStringValue(&NSString::from_str(&format!("reko-image.{ext}")));
    if panel.runModal() == NSModalResponseOK {
        let url = panel.URL().ok_or("No destination URL")?;
        let data = objc2_foundation::NSData::with_bytes(bytes);
        data.writeToURL_options_error(&url, objc2_foundation::NSDataWritingOptions::Atomic)
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub(super) fn begin_pick_app_bundle_id(
    parent: &NSWindow,
    lang: Lang,
    mtm: MainThreadMarker,
    on_complete: Rc<dyn Fn(Option<String>)>,
) {
    let panel = NSOpenPanel::openPanel(mtm);
    panel.setTitle(Some(&NSString::from_str(
        lang.t("选择要忽略的应用程序", "Choose an App to Ignore"),
    )));
    panel.setCanChooseFiles(true);
    panel.setCanChooseDirectories(false);
    panel.setAllowsMultipleSelection(false);
    let apps_url = NSURL::fileURLWithPath(&NSString::from_str("/Applications"));
    panel.setDirectoryURL(Some(&apps_url));

    let panel_for_callback = panel.clone();
    let handler = RcBlock::new(move |response: isize| {
        let bundle_id = if response == NSModalResponseOK {
            panel_for_callback
                .URL()
                .and_then(|url| url.path())
                .and_then(|path| NSBundle::bundleWithPath(&path))
                .and_then(|bundle| bundle.bundleIdentifier())
                .map(|id| id.to_string())
        } else {
            None
        };
        on_complete(bundle_id);
    });
    panel.beginSheetModalForWindow_completionHandler(parent, &handler);
}
