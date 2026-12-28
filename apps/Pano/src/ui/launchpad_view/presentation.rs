use super::*;
use objc2_core_graphics::CGImage;

impl SceneLayers {
    fn layout_backdrop(&self, mut bounds: CGRect, covered_height: f64) {
        let screen = bounds.size;
        let inset = covered_height.clamp(0.0, bounds.size.height);
        bounds.origin.y += inset;
        bounds.size.height -= inset;
        self.backdrop.layout(bounds, screen);
        self.folder_dim_layer.setFrame(bounds);
    }
}

impl PanoLaunchpadView {
    pub fn set_background(&self, levels: &[Retained<CGImage>], strength: u8) {
        if let Some(layers) = self.ivars().layers.borrow().as_ref()
            && layers.backdrop.set_background(levels, strength)
        {
            if let Some(panel) = &layers.folder_panel_glass {
                let style = if levels.is_empty() {
                    GlassStyle::Clear
                } else {
                    GlassStyle::Regular
                };
                glass::set_glass_style(panel, style);
            }
            self.sync_canvas_appearance();
            layers.refresh_tile_styles(self.ivars().state.borrow().backing_scale);
            self.sync_page_dots();
        }
    }

    pub(super) fn sync_canvas_appearance(&self) {
        let Some(ref layers) = *self.ivars().layers.borrow() else {
            return;
        };
        let theme = layers.backdrop.theme();
        self.apply_language(i18n::active_lang());
        self.sync_search_pill_visuals();
        for (layer, fill, stroke) in [
            (&layers.insertion_bar_layer, 0.10, 0.42),
            (&layers.folder_drop_slot_layer, 0.12, 0.48),
        ] {
            layer.setBackgroundColor(Some(&tile_layer::foreground(theme, fill).CGColor()));
            layer.setBorderColor(Some(&tile_layer::foreground(theme, stroke).CGColor()));
        }
        layers
            .title_edit_pill_layer
            .setBorderColor(Some(&tile_layer::foreground(theme, 0.42).CGColor()));
        let scale = self.ivars().state.borrow().backing_scale;
        for (layer, glyph) in [
            (&layers.search_magnifier_layer, SearchGlyph::Magnifier),
            (&layers.search_settings_layer, SearchGlyph::Settings),
            (&layers.search_clear_layer, SearchGlyph::Clear),
        ] {
            tile_layer::draw_search_glyph(layer, glyph, scale);
        }
    }

    pub fn set_display_metrics(&self, backing_scale: f64, covered_height: f64) {
        let (scale_changed, inset_changed) = {
            let mut state = self.ivars().state.borrow_mut();
            let scale = backing_scale.max(1.0);
            let scale_changed = (state.backing_scale - scale).abs() > 0.01;
            let inset_changed = state.covered_height != covered_height;
            state.backing_scale = scale;
            state.covered_height = covered_height;
            state.grid_dirty |= scale_changed;
            (scale_changed, inset_changed)
        };
        if scale_changed {
            self.sync_canvas_appearance();
            self.relayout_all_layers();
        } else if inset_changed && let Some(layers) = self.ivars().layers.borrow().as_ref() {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            layers.layout_backdrop(self.bounds(), covered_height);
            CATransaction::commit();
        }
    }

    /// Starts silky 120Hz critically-damped spring Launchpad entrance (blurred backdrop wash +
    /// organic zoom 1.17 -> 1.0). When `reverse_if_visible` is true (rapid Dock double-toggle
    /// mid-close), seamlessly reverses from current position & velocity with zero jump!
    pub fn begin_open_animation(&self, reverse_if_visible: bool) {
        {
            let mut st = self.ivars().state.borrow_mut();
            st.present_done_cb = None;
            if !reverse_if_visible {
                st.present_progress = 0.0;
                st.present_vel = 0.0;
            }
            st.present_target = 1.0;
        }
        self.apply_present_frame();
        if !reverse_if_visible {
            // Flush frame 0 (opacity = 0, scale = 1.17x) to WindowServer BEFORE window orders front
            // so the very first onscreen frame starts cleanly from invisible with zero flash!
            CATransaction::flush();
        }
        self.ensure_anim_timer();
    }

    /// Starts silky 120Hz critically-damped spring Launchpad exit (immediate smooth departure +
    /// gentle zoom 1.0 -> 1.13 + soft fade out), invoking `on_done` once settled at `0.0`.
    pub fn begin_close_animation<F: FnOnce() + 'static>(&self, on_done: F) {
        // Stop infinite GPU jiggle animations and commit any active inline rename immediately on hide.
        if self.ivars().state.borrow().editing_folder_title {
            self.commit_folder_title_edit();
        }
        self.cancel_interaction();
        self.set_jiggle_mode(false);
        {
            let mut st = self.ivars().state.borrow_mut();
            st.long_press_since = None;
            st.settings_open = false;
            st.settings_target_anim = 0.0;
            st.present_target = 0.0;
            st.present_done_cb = Some(Box::new(on_done));
        }
        self.ensure_anim_timer();
    }

    pub(super) fn apply_present_frame(&self) {
        let (p, target, folder_anim, settings_anim) = {
            let st = self.ivars().state.borrow();
            (
                st.present_progress.clamp(0.0, 1.0),
                st.present_target,
                st.folder_anim.clamp(0.0, 1.0),
                st.settings_anim.clamp(0.0, 1.0),
            )
        };
        // Unified Plan A ("Quiet Fluid") optical curves driven by the critically-damped spring `p`:
        // - Closing: calm immediate retreat `1.0x -> 1.06x` dissolving smoothly into the desktop
        let opening = target >= 0.5;
        let backdrop_op = if opening {
            smoothstep(0.0, 0.78, p)
        } else {
            smoothstep(0.0, 0.92, p)
        };
        let grid_reveal = if opening {
            smoothstep(0.04, 0.92, p)
        } else {
            smoothstep(0.06, 1.0, p)
        };
        let bounds = self.bounds();
        let cx = bounds.size.width * 0.5;
        let cy = bounds.size.height * 0.5;

        let zoom_span = if opening { 0.10 } else { 0.06 };
        let present_scale = 1.0 + zoom_span * (1.0 - p);
        let folder_scale = 1.0 - 0.05 * folder_anim;
        let settings_scale = 1.0 - 0.025 * settings_anim;
        let combined_scale = present_scale * folder_scale * settings_scale;
        let centered_zoom = if (combined_scale - 1.0).abs() < 0.0005 {
            CATransform3D::new_scale(1.0, 1.0, 1.0)
        } else {
            scale_about_point(combined_scale, cx, cy)
        };

        let raw_grid_op = (grid_reveal * (1.0 - 0.84 * folder_anim)) as f32;
        let grid_opacity = if raw_grid_op > 0.998 {
            1.0
        } else {
            raw_grid_op
        };
        let pill_reveal = if opening {
            smoothstep(0.06, 0.94, p)
        } else {
            grid_reveal
        };
        let pill_opacity = (pill_reveal * (1.0 - 0.72 * folder_anim)) as f32;
        let pill_dy = if (1.0 - p).abs() < 0.0005 {
            0.0
        } else {
            -12.0 * (1.0 - p)
        };
        let dots_opacity = (grid_reveal * (1.0 - folder_anim)) as f32;
        let dim_level = folder_anim.max(settings_anim * 0.78);

        if let Some(ref layers) = *self.ivars().layers.borrow() {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            layers.backdrop.host.setAlphaValue(backdrop_op);
            layers.search_results_layer.setOpacity(grid_reveal as f32);
            layers.page_dots_layer.setOpacity(dots_opacity);
            if let Some(vl) = layers.pages_viewport_view.layer() {
                vl.setTransform(centered_zoom);
                vl.setOpacity(grid_opacity);
            }
            if let Some(pl) = layers.search_pill_host.layer() {
                pl.setTransform(if pill_dy.abs() < 0.01 {
                    CATransform3D::new_scale(1.0, 1.0, 1.0)
                } else {
                    CATransform3D::new_translation(0.0, pill_dy, 0.0)
                });
                pl.setOpacity(pill_opacity);
            }
            if dim_level > 0.002 {
                layers.folder_dim_layer.setHidden(false);
                layers
                    .folder_dim_layer
                    .setOpacity((dim_level * backdrop_op) as f32);
            } else {
                layers.folder_dim_layer.setHidden(true);
                layers.folder_dim_layer.setOpacity(0.0);
            }
            // Keep any mid-close folder overlay fading smoothly in lockstep with Launchpad exit!
            if folder_anim > 0.002 {
                let folder_op = (smoothstep(0.0, 0.55, folder_anim) * backdrop_op) as f32;
                if let Some(fl) = layers.folder_host_view.layer() {
                    fl.setOpacity(if folder_op > 0.998 { 1.0 } else { folder_op });
                }
            }
            CATransaction::commit();
        }
        if let Some(ref sf) = *self.ivars().search_field.borrow() {
            sf.setAlphaValue(pill_opacity as f64);
        }
        if let Some(ref hook) = *self.ivars().on_backdrop_sync.borrow() {
            hook(backdrop_op as f32, dim_level as f32);
        }
    }

    pub(super) fn relayout_all_layers(&self) {
        let bounds = self.bounds();
        let pill = self.search_pill_rect();
        if let Some(ref layers) = *self.ivars().layers.borrow() {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            let id_xform = CATransform3D::new_scale(1.0, 1.0, 1.0);
            if let Some(vl) = layers.pages_viewport_view.layer() {
                vl.setTransform(id_xform);
            }
            if let Some(fl) = layers.folder_host_view.layer() {
                fl.setTransform(id_xform);
            }
            if let Some(pl) = layers.search_pill_host.layer() {
                pl.setTransform(id_xform);
            }
            layers.layout_backdrop(bounds, self.ivars().state.borrow().covered_height);
            layers.pages_viewport_view.setFrame(bounds);
            layers.chrome_layers_view.setFrame(bounds);
            layers.search_results_layer.setFrame(bounds);
            layers.page_dots_layer.setFrame(bounds);
            layers.folder_host_view.setFrame(bounds);
            layers.drag_host_view.setFrame(bounds);

            layers.search_pill_host.setFrame(pill);
            let local_pill = CGRect::new(CGPoint::new(0.0, 0.0), pill.size);
            if let Some(ref gv) = layers.search_pill_glass {
                gv.setFrame(local_pill);
                glass::set_glass_corner_radius(gv, pill.size.height * 0.5);
            } else {
                layers.search_pill_layer.setFrame(local_pill);
                layers
                    .search_pill_layer
                    .setCornerRadius(pill.size.height * 0.5);
                if let Some(sublayers) = unsafe { layers.search_pill_layer.sublayers() }
                    && let Some(first) = sublayers.iter().next()
                {
                    first.setFrame(local_pill);
                }
            }
            for sv in layers.search_pill_host.subviews().iter() {
                sv.setFrame(local_pill);
            }
            layers
                .search_magnifier_layer
                .setPosition(CGPoint::new(15.0, pill.size.height * 0.5));
            layers
                .search_settings_layer
                .setPosition(CGPoint::new(pill.size.width - 16.0, pill.size.height * 0.5));
            layers
                .search_clear_layer
                .setPosition(CGPoint::new(pill.size.width - 16.0, pill.size.height * 0.5));
            CATransaction::commit();
        }
        self.position_embedded_fields();
        self.rebuild_grid();
        if self.ivars().state.borrow().open_folder_id.is_some() {
            self.rebuild_folder_overlay_layers();
        }
        if !self.ivars().state.borrow().search_query.trim().is_empty() {
            self.rebuild_search_results_layers();
        }
    }

    pub(super) fn position_embedded_fields(&self) {
        let pill = self.search_pill_rect();
        if let Some(ref sf) = *self.ivars().search_field.borrow() {
            sf.setFrame(CGRect::new(
                CGPoint::new(pill.origin.x + 30.0, pill.origin.y + 7.5),
                CGSize::new((pill.size.width - 62.0).max(40.0), 19.0),
            ));
        }
        if self.ivars().state.borrow().editing_folder_title {
            self.sync_title_edit_pill_geometry();
        }
    }

    pub(super) fn sync_search_pill_visuals(&self) {
        let (focused, has_query) = {
            let st = self.ivars().state.borrow();
            (st.search_focused, !st.search_query.is_empty())
        };
        if let Some(ref layers) = *self.ivars().layers.borrow() {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            let theme = layers.backdrop.theme();
            let alpha = if focused { 0.48 } else { 0.26 };
            layers
                .search_pill_layer
                .setBorderColor(Some(&tile_layer::foreground(theme, alpha).CGColor()));
            layers.search_settings_layer.setHidden(has_query);
            layers.search_clear_layer.setHidden(!has_query);
            CATransaction::commit();
        }
    }
}
