use super::*;

/// A slot locates the layer. Only its bound identity may be acted on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Slot {
    Grid { page: usize, index: usize },
    Search(usize),
    Folder(usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TileTarget {
    pub(super) slot: Slot,
    pub(super) id: TileId,
}

impl SceneLayers {
    pub(super) fn target_at(&self, st: &ViewState, slot: Slot) -> Option<TileTarget> {
        let id = self.node(slot)?.id.clone();
        let target = TileTarget { slot, id };
        target.matches(st).then_some(target)
    }

    pub(super) fn node(&self, slot: Slot) -> Option<&TileNode> {
        match slot {
            Slot::Grid { page, index } => self.page_tiles(page)?.get(index),
            Slot::Search(i) => self.search_tiles.get(i),
            Slot::Folder(i) => self.folder_tiles.get(&i),
        }
    }
}

impl TileTarget {
    fn matches(&self, st: &ViewState) -> bool {
        if st.present_target < 0.5
            || st.settings_open
            || st.editing_folder_title
            || matches!(&self.id, TileId::App(p) if !st.apps.contains_key(p))
        {
            return false;
        }
        if let Some(fid) = &st.open_folder_id {
            return matches!((&self.slot,&self.id),(Slot::Folder(i),TileId::App(p))
                if st.folder_target_anim > 0.5 && st.layout.find_folder(fid).and_then(|f| f.apps.get(*i)) == Some(p));
        }
        if !st.search_query.trim().is_empty() {
            return matches!((&self.slot,&self.id),(Slot::Search(i),TileId::App(p)) if st.search_results.get(*i) == Some(p));
        }
        let Slot::Grid { page, index } = self.slot else {
            return false;
        };
        match (
            st.layout.pages.get(page).and_then(|row| row.get(index)),
            &self.id,
        ) {
            (Some(GridItem::App { path }), TileId::App(p)) => path == p,
            (Some(GridItem::Folder(f)), TileId::Folder(id)) => f.id == *id,
            _ => false,
        }
    }

    pub(super) fn drag_source(&self, st: &ViewState) -> Option<DragSource> {
        match (self.slot, &self.id) {
            (Slot::Grid { page, index }, _) => Some(DragSource::MainGrid {
                origin: DragOrigin::MainGrid { page, index },
                item: st.layout.pages.get(page)?.get(index)?.clone(),
            }),
            (Slot::Folder(index), TileId::App(path)) => Some(DragSource::FolderApp {
                folder_id: st.open_folder_id.clone()?,
                index,
                app_path: path.clone(),
            }),
            _ => None,
        }
    }
}

impl PanoLaunchpadView {
    pub(super) fn target_at(&self, slot: Slot) -> Option<TileTarget> {
        let layers = self.ivars().layers.borrow();
        layers
            .as_ref()?
            .target_at(&self.ivars().state.borrow(), slot)
    }

    pub(super) fn cancel_pending_click(&self) {
        if !self
            .ivars()
            .state
            .borrow()
            .drag
            .as_ref()
            .is_some_and(|d| d.active)
        {
            self.cancel_interaction();
        }
    }

    pub(super) fn activate_tile(&self, target: TileTarget) {
        let jiggle = {
            let st = self.ivars().state.borrow();
            if !target.matches(&st) || st.drag.as_ref().is_some_and(|d| d.active) {
                return;
            }
            st.jiggle_mode
        };
        match target.id {
            TileId::App(path) if !jiggle => self.launch_and_dismiss(path),
            TileId::Folder(id) => self.open_folder(id),
            _ => {}
        }
    }

    /// Releasing a held gesture after a refresh, query change or dismissal must
    /// never apply the old event to the replacement scene.
    pub(super) fn cancel_interaction(&self) {
        let (pressed, drag) = {
            let mut st = self.ivars().state.borrow_mut();
            st.long_press_since = None;
            st.context_menu = None;
            (st.pressed.take(), st.drag.take())
        };
        if let Some(p) = pressed {
            self.set_tile_pressed(&p, false)
        }
        if let Some(d) = drag
            && d.active
            && let Some(ghost) = self.clear_drag_visual_taking_ghost(&d.source)
        {
            ghost.removeFromSuperlayer();
        }
    }

    pub(super) fn menu_target(&self, sender: Option<&NSMenuItem>) -> Option<TileTarget> {
        // SAFETY: the action sender and its owning menu are retained on the main thread.
        let menu = unsafe { sender?.menu() }?;
        let st = self.ivars().state.borrow();
        let (owner, target) = st.context_menu.as_ref()?;
        (std::ptr::eq(&**owner, &*menu) && target.matches(&st)).then(|| target.clone())
    }
}
