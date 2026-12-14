use super::history::{ClipWriteOutcome, activate_clip_item};
use super::*;
pub(super) fn toggle_paste_stack_mode(st: &Rc<AppState>, mtm: MainThreadMarker) {
    let (active, len, order) = {
        let mut stack = st.paste_stack.borrow_mut();
        let now_active = stack.toggle_recording();
        if !now_active {
            st.pending_stack_write.set(None);
        }
        (now_active, stack.len(), stack.order)
    };
    if active && st.stack_bar.borrow().is_none() {
        let st_weak = Rc::downgrade(st);
        let bar = PasteStackBar::new(
            move |ev| {
                let Some(st) = st_weak.upgrade() else { return };
                let Some(m) = MainThreadMarker::new() else {
                    return;
                };
                handle_stack_bar_event(&st, ev, m);
            },
            mtm,
        );
        *st.stack_bar.borrow_mut() = Some(bar);
    }

    if let Some(ref bar) = *st.stack_bar.borrow() {
        bar.update(active, len, order, current_lang(st), current_theme(st), mtm);
    }
    reload_panel_data(st, mtm);
    show_hud(
        st,
        if active {
            current_lang(st).t(
                "粘贴队列已开启：连续复制自动入队",
                "Paste Stack started · New copies will be added",
            )
        } else {
            current_lang(st).t("已退出粘贴队列", "Paste Stack stopped")
        },
        mtm,
    );
}

pub(super) fn handle_stack_hotkey(st: &Rc<AppState>, mtm: MainThreadMarker) {
    let active_has_items = {
        let stack = st.paste_stack.borrow();
        stack.active && !stack.is_empty()
    };
    if active_has_items {
        pop_paste_stack_next(st, mtm);
    } else {
        toggle_paste_stack_mode(st, mtm);
    }
}

pub(super) fn handle_stack_bar_event(st: &Rc<AppState>, ev: StackBarEvent, mtm: MainThreadMarker) {
    match ev {
        StackBarEvent::PopNext => pop_paste_stack_next(st, mtm),
        StackBarEvent::ToggleOrder => {
            let mut settings = st.settings.borrow().clone();
            settings.stack_order = match settings.stack_order {
                crate::core::model::StackOrder::Fifo => crate::core::model::StackOrder::Lifo,
                crate::core::model::StackOrder::Lifo => crate::core::model::StackOrder::Fifo,
            };
            apply_updated_settings(st, settings, mtm);
        }
        StackBarEvent::ClearAndClose => {
            st.pending_stack_write.set(None);
            st.paste_stack.borrow_mut().clear();
            if let Some(ref bar) = *st.stack_bar.borrow() {
                bar.update(
                    false,
                    0,
                    st.settings.borrow().stack_order,
                    current_lang(st),
                    current_theme(st),
                    mtm,
                );
            }
            reload_panel_data(st, mtm);
        }
    }
}

fn pop_paste_stack_next(st: &Rc<AppState>, mtm: MainThreadMarker) {
    if st.pending_stack_write.get().is_some() {
        return;
    }
    let (index, id) = {
        let stack = st.paste_stack.borrow();
        let Some(id) = stack.peek_next() else {
            show_hud(
                st,
                current_lang(st).t("粘贴队列为空", "Paste Stack is empty"),
                mtm,
            );
            return;
        };
        let index = match stack.order {
            crate::core::model::StackOrder::Fifo => 0,
            crate::core::model::StackOrder::Lifo => stack.len() - 1,
        };
        (index, id)
    };
    match activate_clip_item(
        st,
        id,
        false,
        false,
        frontmost_paste_target(),
        Some(index),
        mtm,
    ) {
        ClipWriteOutcome::Copied | ClipWriteOutcome::Deleted => {
            consume_stack_item(st, index, id, mtm)
        }
        ClipWriteOutcome::AwaitingPaste | ClipWriteOutcome::Failed => (),
    }
}

pub(super) fn consume_stack_item(st: &Rc<AppState>, index: usize, id: i64, mtm: MainThreadMarker) {
    let (active, remaining, order) = {
        let mut stack = st.paste_stack.borrow_mut();
        stack.consume_at(index, id);
        (stack.active, stack.len(), stack.order)
    };
    if let Some(ref bar) = *st.stack_bar.borrow() {
        bar.update(
            active,
            remaining,
            order,
            current_lang(st),
            current_theme(st),
            mtm,
        );
    }
    reload_panel_data(st, mtm);
}
