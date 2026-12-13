use super::*;

impl PanoLaunchpadView {
    pub(super) fn handle_key_down(&self, event: &NSEvent) {
        let key_code = event.keyCode();
        let mods = event.modifierFlags();

        if mods.contains(NSEventModifierFlags::Command)
            && let Some(chars) = event.charactersIgnoringModifiers()
        {
            let c = chars.to_string().to_lowercase();
            if c == "f" {
                self.focus_search();
                return;
            }
            if c == "," {
                self.emit(LaunchpadAction::OpenSettings);
                return;
            }
            if c == "r" {
                self.emit(LaunchpadAction::RefreshApps);
                return;
            }
        }

        match key_code {
            53 => {
                let (folder_open, jiggle, searching) = {
                    let st = self.ivars().state.borrow();
                    (
                        st.open_folder_id.is_some() && st.folder_target_anim > 0.5,
                        st.jiggle_mode,
                        !st.search_query.is_empty(),
                    )
                };
                if folder_open {
                    self.close_folder();
                } else if jiggle {
                    self.set_jiggle_mode(false);
                } else if searching {
                    self.clear_search();
                } else {
                    self.emit(LaunchpadAction::Dismiss);
                }
            }
            36 | 76 => self.activate_selected_item(),
            123 => {
                if mods.contains(NSEventModifierFlags::Command) {
                    self.step_page(-1);
                } else {
                    self.move_grid_selection(-1, 0);
                }
            }
            124 => {
                if mods.contains(NSEventModifierFlags::Command) {
                    self.step_page(1);
                } else {
                    self.move_grid_selection(1, 0);
                }
            }
            125 => self.move_grid_selection(0, 1),
            126 => self.move_grid_selection(0, -1),
            116 => self.step_page(-1),
            121 => self.step_page(1),
            51 => {
                if !self.ivars().state.borrow().search_query.is_empty() {
                    self.focus_search();
                }
            }
            _ => {
                if !mods.contains(NSEventModifierFlags::Command)
                    && !mods.contains(NSEventModifierFlags::Control)
                    && let Some(chars) = event.characters()
                {
                    let s = chars.to_string();
                    if !s.is_empty() && s.chars().all(|c| !c.is_control()) {
                        self.focus_search_with_initial(&s);
                    }
                }
            }
        }
    }
}
