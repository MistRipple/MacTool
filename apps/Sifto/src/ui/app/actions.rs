use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum FileAction {
    Open,
    Reveal,
    Preview,
    RefreshPreview,
    Terminal,
    Copy,
    Trash,
}

#[derive(Default)]
pub(super) struct ActionQueue {
    busy: bool,
    pub(super) pending: Option<(FileAction, DisplayRowData)>,
}

impl SiftoAppController {
    pub(super) fn select_sender(&self, sender: &AnyObject) -> bool {
        let Some(button) = sender.downcast_ref::<SiftoIconButton>() else {
            return false;
        };
        // The sender is retained by AppKit for the duration of this action.
        let Some(parent) = (unsafe { button.superview() }) else {
            return false;
        };
        let Some(row) = parent.downcast_ref::<SiftoResultRow>() else {
            return false;
        };
        let idx = row.position();
        let active = self
            .ivars()
            .views
            .borrow()
            .as_ref()
            .and_then(|v| v.mounted_rows.get(&idx))
            .is_some_and(|v| std::ptr::eq::<NSView>(&***v, &*parent));
        if active {
            self.select_row(idx);
        }
        active
    }
    pub(crate) fn begin_context(&self, idx: usize, data: &DisplayRowData) -> bool {
        if !self.active_row(idx, data) {
            return false;
        }
        self.select_row(idx);
        self.ivars().menu_target.replace(Some(data.clone()));
        true
    }
    pub(crate) fn end_context(&self) {
        self.ivars().menu_target.take();
    }
    pub(super) fn active_row(&self, idx: usize, data: &DisplayRowData) -> bool {
        self.ivars()
            .views
            .borrow()
            .as_ref()
            .and_then(|v| v.mounted_rows.get(&idx))
            .is_some_and(|v| v.matches(data))
    }
    pub(crate) fn handle_row_click(&self, idx: usize, clicks: isize, data: &DisplayRowData) {
        if !self.active_row(idx, data) {
            return;
        }

        self.select_row(idx);
        if clicks >= 2 {
            self.perform_file_action(FileAction::Open);
        }
    }

    pub(super) fn select_row(&self, idx: usize) {
        let len = self.ivars().session.borrow().hits.len();
        if idx >= len {
            return;
        }
        self.ivars().session.borrow_mut().selected_idx = Some(idx);

        // Update mounted row styles, then release `views` borrow BEFORE scrolling so synchronous
        // `NSViewBoundsDidChangeNotification` never re-enters a borrowed `RefCell`.
        let scroll_target = {
            let guard = self.ivars().views.borrow();
            if let Some(ref vw) = *guard {
                for (&row_idx, row_view) in &vw.mounted_rows {
                    row_view.set_selected(row_idx == idx);
                }
                match (&vw.scroll_view, &vw.clip_view) {
                    (Some(scroll), Some(clip)) => {
                        let bounds = clip.bounds();
                        let row_top = 4.0 + (idx as f64) * ROW_HEIGHT;
                        let row_bot = row_top + ROW_HEIGHT;
                        if row_top < bounds.origin.y {
                            Some((scroll.clone(), clip.clone(), row_top.max(0.0)))
                        } else if row_bot > bounds.origin.y + bounds.size.height {
                            Some((
                                scroll.clone(),
                                clip.clone(),
                                (row_bot - bounds.size.height).max(0.0),
                            ))
                        } else {
                            None
                        }
                    }
                    _ => None,
                }
            } else {
                None
            }
        };

        if let Some((scroll, clip, target_y)) = scroll_target {
            clip.scrollToPoint(CGPoint::new(0.0, target_y));
            scroll.reflectScrolledClipView(&clip);
            self.mount_visible_rows();
        }
        self.refresh_inspector();
        self.refresh_preview();
    }

    pub(super) fn move_selection(&self, delta: isize) {
        let (len, cur) = {
            let sess = self.ivars().session.borrow();
            (sess.hits.len(), sess.selected_idx)
        };
        if len == 0 {
            return;
        }
        let next = match cur {
            Some(c) => (c as isize + delta).clamp(0, (len - 1) as isize) as usize,
            None => 0,
        };
        self.select_row(next);
    }

    pub(super) fn handle_escape(&self) {
        let has_query = !self.ivars().session.borrow().query.is_empty();
        if has_query {
            self.ivars().session.borrow_mut().query.clear();
            if let Some(ref vw) = *self.ivars().views.borrow()
                && let Some(ref sf) = vw.search_field
            {
                sf.setStringValue(&ns(""));
            }
            self.dispatch_search(true);
        } else {
            self.close_window();
        }
    }

    pub(super) fn handle_window_key(&self, key_code: u16, cmd: bool, opt: bool) -> bool {
        if !cmd
            && self
                .ivars()
                .views
                .borrow()
                .as_ref()
                .and_then(|v| v.search_field.as_ref())
                .and_then(|s| s.currentEditor())
                .is_some_and(|e| unsafe { msg_send![&*e, hasMarkedText] })
        {
            return false;
        }
        if self.ivars().session.borrow().showing_settings
            && !(cmd && key_code == 3)
            && key_code != 53
        {
            return false;
        }

        // Key codes: 3=F, 8=C, 16=Y, 34=I, 15=R, 36=Return, 49=Space, 51=Backspace, 53=Esc,
        // 125=Down, 126=Up.
        if cmd && opt && key_code == 8 {
            self.action_copy_path_selected();
            return true;
        }
        if cmd && !opt {
            match key_code {
                3 => {
                    // ⌘F focus search field
                    self.focus_window_and_search();
                    return true;
                }
                16 => {
                    // ⌘Y Quick Look
                    self.perform_file_action(FileAction::Preview);
                    return true;
                }
                36 => {
                    // ⌘↩ Reveal in Finder
                    self.perform_file_action(FileAction::Reveal);
                    return true;
                }
                51 => {
                    // ⌘⌫ Move to Trash
                    self.perform_file_action(FileAction::Trash);
                    return true;
                }
                _ => {}
            }
        }
        if !cmd && !opt {
            match key_code {
                49 => {
                    // Space Quick Look when not typing inside search field
                    self.perform_file_action(FileAction::Preview);
                    return true;
                }
                125 => {
                    self.move_selection(1);
                    return true;
                }
                126 => {
                    self.move_selection(-1);
                    return true;
                }
                36 => {
                    self.perform_file_action(FileAction::Open);
                    return true;
                }
                53 => {
                    self.handle_escape();
                    return true;
                }
                _ => {}
            }
        }
        false
    }

    pub(super) fn selected_row_data(&self) -> Option<DisplayRowData> {
        let sess = self.ivars().session.borrow();
        let idx = sess.selected_idx?;
        let hit = *sess.hits.get(idx)?;
        let terms = sess.highlight_terms.clone();
        drop(sess);
        let eng = self.ivars().session.borrow().version.clone();
        let pinyin_enabled = self.ivars().config.borrow().pinyin_enabled;
        materialize_row(
            &eng,
            hit,
            &terms,
            pinyin_enabled,
            self.ivars().home_prefix.as_deref(),
        )
    }

    /// AppKit requires the drag session to start synchronously inside mouseDragged:.
    pub(crate) fn can_drag(&self, row: &DisplayRowData) -> bool {
        row.is_current(&self.ivars().index.view()) && row.target.verify().is_ok()
    }
    pub(super) fn refresh_preview(&self) {
        if !self.ivars().quick_look.is_visible() {
            return;
        }
        if let Some(row) = self.selected_row_data() {
            self.check_action(FileAction::RefreshPreview, row);
        } else {
            self.ivars().quick_look.close_if_visible();
        }
    }
    pub(super) fn action_target(&self) -> Option<DisplayRowData> {
        self.ivars()
            .menu_target
            .borrow()
            .clone()
            .or_else(|| self.selected_row_data())
    }
    pub(super) fn perform_file_action(&self, action: FileAction) {
        if let Some(row) = self.action_target() {
            self.check_action(action, row);
        }
    }

    // At most one metadata lookup and one pending intent, even while a held
    // arrow key is advancing an open Quick Look panel.
    fn check_action(&self, action: FileAction, row: DisplayRowData) {
        let mut queue = self.ivars().actions.borrow_mut();
        if queue.busy {
            if action != FileAction::RefreshPreview
                || queue
                    .pending
                    .as_ref()
                    .is_none_or(|(a, _)| *a == FileAction::RefreshPreview)
            {
                queue.pending = Some((action, row));
            }
            return;
        }
        queue.busy = true;
        drop(queue);
        let epoch = self.ivars().window_epoch.get();
        let service = self.ivars().index.clone();
        mistkit::app::background(
            self.mtm(),
            move || {
                let stamp = if row.is_current(&service.view()) {
                    row.target.verify().ok()
                } else {
                    None
                };
                (row, stamp)
            },
            move |(row, stamp), _| {
                with_active_controller(|ctrl| {
                    if epoch == ctrl.ivars().window_epoch.get()
                        && ctrl.ivars().views.borrow().is_some()
                        && !ctrl.ivars().session.borrow().showing_settings
                    {
                        ctrl.run_action(action, row, stamp);
                    }
                    let mut q = ctrl.ivars().actions.borrow_mut();
                    q.busy = false;
                    let next = q.pending.take();
                    drop(q);
                    if let Some((act, row)) = next {
                        ctrl.check_action(act, row);
                    }
                });
            },
        );
    }
    fn run_action(
        &self,
        action: FileAction,
        row: DisplayRowData,
        stamp: Option<mistkit::filesystem::Identity>,
    ) {
        if action == FileAction::RefreshPreview
            && self
                .selected_row_data()
                .is_none_or(|r| r.target != row.target)
        {
            return;
        }
        let l = current_lang();
        let Some(stamp) = stamp.filter(|_| row.is_current(&self.ivars().index.view())) else {
            if action == FileAction::RefreshPreview {
                self.ivars().quick_look.close_if_visible();
            } else {
                self.show_toast(
                    l.pick(
                        "文件已变更、未下载或不可用，请刷新后重试",
                        "File changed or unavailable. Refresh and try again.",
                    ),
                    ToastTone::Warning,
                );
                if row.online
                    && let Some(p) = row.full_path.parent()
                {
                    self.ivars().index.changed(Changes {
                        dirs: [p.to_owned()].into_iter().collect(),
                        ..Changes::default()
                    });
                }
                self.dispatch_search(false);
            }
            return;
        };
        let path = &row.full_path;
        match action {
            FileAction::Preview => self.ivars().quick_look.toggle_panel(Some(path)),
            FileAction::RefreshPreview => self.ivars().quick_look.refresh_if_visible(Some(path)),
            FileAction::Trash => self.confirm_trash(row, stamp),
            FileAction::Copy if copy_file_url(path) => {
                self.show_toast(l.pick("已拷贝文件", "File copied"), ToastTone::Success)
            }
            FileAction::Copy => {
                self.show_toast(l.pick("拷贝失败", "Copy failed"), ToastTone::Warning)
            }
            FileAction::Open if !open_default(path) => self.show_toast(
                l.pick("无法打开文件", "Could not open file"),
                ToastTone::Warning,
            ),
            FileAction::Reveal if !reveal_in_finder(path) => self.show_toast(
                l.pick("无法在访达中定位", "Could not reveal file"),
                ToastTone::Warning,
            ),
            FileAction::Terminal if !open_in_terminal(path, row.is_dir) => self.show_toast(
                l.pick(
                    "无法在终端中打开所在目录",
                    "Could not open folder in terminal",
                ),
                ToastTone::Warning,
            ),
            _ => {}
        }
    }
    pub(super) fn action_copy_path_selected(&self) {
        if let Some(row) = self.action_target()
            && copy_path(&row.full_path)
        {
            self.show_toast(
                current_lang().pick("已拷贝完整路径", "Path copied"),
                ToastTone::Success,
            );
        }
    }
    fn confirm_trash(&self, row: DisplayRowData, stamp: mistkit::filesystem::Identity) {
        let lang = current_lang();
        let epoch = self.ivars().window_epoch.get();
        if !confirm_alert(
            lang.pick("移到废纸篓？", "Move to Trash?"),
            &format!("{}\n{}", row.name, row.full_path.display()),
            lang.pick("移到废纸篓", "Move to Trash"),
            lang.pick("取消", "Cancel"),
            objc2_app_kit::NSAlertStyle::Warning,
            self.mtm(),
        ) || epoch != self.ivars().window_epoch.get()
        {
            return;
        }
        let service = self.ivars().index.clone();
        mistkit::app::background(
            self.mtm(),
            move || {
                if !row.is_current(&service.view()) {
                    return Err("index changed".to_owned());
                }
                trash_verified(&row.target, stamp)?;
                if let Some(parent) = row.full_path.parent() {
                    service.changed(Changes {
                        dirs: [parent.to_owned()].into_iter().collect(),
                        ..Changes::default()
                    });
                }
                Ok(())
            },
            move |result, _| {
                with_active_controller(|ctrl| {
                    if ctrl.ivars().window_epoch.get() != epoch {
                        return;
                    }
                    let lang = current_lang();
                    match result {
                        Ok(()) => ctrl.show_toast(
                            lang.pick("已移到废纸篓", "Moved to Trash"),
                            ToastTone::Success,
                        ),
                        Err(err) => ctrl.show_toast(
                            format!("{}: {err}", lang.pick("移到废纸篓失败", "Trash failed")),
                            ToastTone::Warning,
                        ),
                    }
                });
            },
        );
    }
}
