use super::*;

impl PanoLaunchpadView {
    pub(super) fn setup_scene_layers(&self, mtm: MainThreadMarker) {
        if self.layer().is_none() {
            return;
        }
        let bounds = self.bounds();
        let scale = self.ivars().state.borrow().backing_scale;

        // Pure subview Z-stack (zero mixed addSublayer vs addSubview ambiguity on `self.layer()`):
        // 1. fallback_blur_view (NSVisualEffectView FullScreenUI, hidden & zero-cost when wallpaper decoded)
        // 2. backdrop_host_view (blurred desktop wallpaper backdrop_layer + adaptive scrim_layer)
        // 3. pages_viewport_view (icon grid + Liquid Glass folder bubbles)
        // 4. search_pill_host (top Liquid Glass search bar)
        // 5. chrome_layers_view (search_results_layer, page_dots_layer, insertion_bar, folder_dim)
        // 6. folder_host_view (expanded folder modal)
        // 7. drag_host_view (topmost drag preview & vanish ghosts)
        let fallback_blur_view = PassThroughVisualEffectView::new_fullscreen_backdrop(bounds, mtm);
        self.addSubview(&fallback_blur_view);

        let backdrop_host_view = PassThroughView::new(bounds, mtm);
        let backdrop_layer = CALayer::layer();
        backdrop_layer.setFrame(bounds);
        backdrop_layer.setMasksToBounds(true);

        let scrim_layer = CALayer::layer();
        scrim_layer.setFrame(bounds);

        if let Some(bl) = backdrop_host_view.layer() {
            bl.addSublayer(&backdrop_layer);
            bl.addSublayer(&scrim_layer);
        }
        self.addSubview(&backdrop_host_view);

        // GPU view hierarchy for pages (hosts both App CALayers AND native NSGlassEffectView folders!)
        let pages_viewport_view = PassThroughView::new(bounds, mtm);
        if let Some(l) = pages_viewport_view.layer() {
            l.setMasksToBounds(true);
        }
        let pages_strip_view = PassThroughView::new(bounds, mtm);
        pages_viewport_view.addSubview(&pages_strip_view);
        self.addSubview(&pages_viewport_view);

        let search_results_layer = CALayer::layer();
        search_results_layer.setFrame(bounds);
        search_results_layer.setHidden(true);

        // Top Liquid Glass capsule search bar (real NSGlassEffectView on macOS 26/27!)
        let pill_rect = self.search_pill_rect();
        let search_pill_host = PassThroughView::new(pill_rect, mtm);
        let search_pill_glass = glass::create_glass_effect_view(
            CGRect::new(CGPoint::new(0.0, 0.0), pill_rect.size),
            pill_rect.size.height * 0.5,
            GlassStyle::Clear,
            mtm,
        );
        let search_pill_layer = tile_layer::build_liquid_glass_plate(
            CGRect::new(CGPoint::new(0.0, 0.0), pill_rect.size),
            pill_rect.size.height * 0.5,
            0.14,
            0.06,
            scale,
        );
        if let Some(ref gv) = search_pill_glass {
            search_pill_host.addSubview(gv);
            search_pill_layer.setHidden(true);
        } else if let Some(host_layer) = search_pill_host.layer() {
            host_layer.addSublayer(&search_pill_layer);
        }

        let search_glyphs_overlay =
            PassThroughView::new(CGRect::new(CGPoint::new(0.0, 0.0), pill_rect.size), mtm);
        let search_magnifier_layer = tile_layer::make_search_glyph_layer(
            SearchGlyph::Magnifier,
            CGSize::new(16.0, 16.0),
            scale,
        );
        let search_settings_layer = tile_layer::make_search_glyph_layer(
            SearchGlyph::Settings,
            CGSize::new(18.0, 18.0),
            scale,
        );
        search_settings_layer.setOpacity(0.78);
        let search_clear_layer =
            tile_layer::make_search_glyph_layer(SearchGlyph::Clear, CGSize::new(18.0, 18.0), scale);
        search_clear_layer.setHidden(true);
        if let Some(gl) = search_glyphs_overlay.layer() {
            gl.addSublayer(&search_magnifier_layer);
            gl.addSublayer(&search_settings_layer);
            gl.addSublayer(&search_clear_layer);
        }
        search_pill_host.addSubview(&search_glyphs_overlay);
        self.addSubview(&search_pill_host);

        let page_dots_layer = CALayer::layer();
        page_dots_layer.setFrame(bounds);

        let insertion_bar_layer = CALayer::layer();
        insertion_bar_layer.setCornerCurve(unsafe { kCACornerCurveContinuous });
        insertion_bar_layer
            .setBackgroundColor(Some(&tile_layer::rgba_cgcolor(1.0, 1.0, 1.0, 0.10)));
        insertion_bar_layer.setBorderWidth(1.5);
        insertion_bar_layer.setBorderColor(Some(&tile_layer::rgba_cgcolor(1.0, 1.0, 1.0, 0.42)));
        insertion_bar_layer.setHidden(true);

        let folder_dim_layer = CALayer::layer();
        folder_dim_layer.setFrame(bounds);
        folder_dim_layer.setBackgroundColor(Some(&tile_layer::rgba_cgcolor(0.0, 0.0, 0.0, 0.34)));
        folder_dim_layer.setOpacity(0.0);
        folder_dim_layer.setHidden(true);

        let chrome_layers_view = PassThroughView::new(bounds, mtm);
        if let Some(cl) = chrome_layers_view.layer() {
            cl.addSublayer(&search_results_layer);
            cl.addSublayer(&page_dots_layer);
            cl.addSublayer(&insertion_bar_layer);
            cl.addSublayer(&folder_dim_layer);
        }
        self.addSubview(&chrome_layers_view);

        // Expanded folder overlay view with ONE permanently pooled NSGlassEffectView
        // (never torn down or recreated between folder switches -> zero frame hitches!).
        let folder_host_view = PassThroughView::new(bounds, mtm);
        folder_host_view.setHidden(true);
        if let Some(fl) = folder_host_view.layer() {
            fl.setOpacity(0.0);
        }
        self.addSubview(&folder_host_view);

        let init_panel_rect = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(640.0, 480.0));
        let mut folder_panel_glass: Option<Retained<NSView>> = None;
        let mut folder_content_view: Option<Retained<PassThroughView>> = None;
        let mut folder_panel_layer: Option<Retained<CALayer>> = None;
        let folder_content_layer: Retained<CALayer> = if let Some(gv) =
            glass::create_glass_effect_view(init_panel_rect, 34.0, GlassStyle::Regular, mtm)
        {
            let content = PassThroughView::new(
                CGRect::new(CGPoint::new(0.0, 0.0), init_panel_rect.size),
                mtm,
            );
            let cl = content.layer().unwrap_or_else(CALayer::layer);
            glass::set_glass_content_view(&gv, &content);
            folder_host_view.addSubview(&gv);
            folder_panel_glass = Some(gv);
            folder_content_view = Some(content);
            cl
        } else {
            let panel =
                tile_layer::build_liquid_glass_plate(init_panel_rect, 34.0, 0.15, 0.14, scale);
            if let Some(host_l) = folder_host_view.layer() {
                host_l.addSublayer(&panel);
            }
            let cl = CALayer::layer();
            cl.setFrame(CGRect::new(CGPoint::new(0.0, 0.0), init_panel_rect.size));
            panel.addSublayer(&cl);
            folder_panel_layer = Some(panel);
            cl
        };

        folder_content_layer.setMasksToBounds(true);

        // Inner vertical scroll container for overflowing folders (120Hz pure-GPU positioning via
        // `anchorPoint = (0,0) + bounds + position(0, -scroll_y)`, NEVER `setFrame` over a transform!).
        let folder_scroll_layer = CALayer::layer();
        folder_scroll_layer.setAnchorPoint(CGPoint::new(0.0, 0.0));
        folder_content_layer.addSublayer(&folder_scroll_layer);

        // Soft top/bottom edge fade mask (only attached when folder content overflows vertically)
        let folder_scroll_mask_layer = CAGradientLayer::layer();
        folder_scroll_mask_layer.setGeometryFlipped(true);
        folder_scroll_mask_layer.setStartPoint(CGPoint::new(0.5, 0.0));
        folder_scroll_mask_layer.setEndPoint(CGPoint::new(0.5, 1.0));

        // Frosted drop placeholder squircle permanently mounted inside folder scroll layer
        let folder_drop_slot_layer = CALayer::layer();
        folder_drop_slot_layer.setCornerCurve(unsafe { kCACornerCurveContinuous });
        folder_drop_slot_layer
            .setBackgroundColor(Some(&tile_layer::rgba_cgcolor(1.0, 1.0, 1.0, 0.12)));
        folder_drop_slot_layer.setBorderWidth(1.5);
        folder_drop_slot_layer.setBorderColor(Some(&tile_layer::rgba_cgcolor(1.0, 1.0, 1.0, 0.48)));
        folder_drop_slot_layer.setHidden(true);
        folder_scroll_layer.addSublayer(&folder_drop_slot_layer);

        // Topmost drag overlay host (ALWAYS above pages, search pill, AND open folder modal!)
        let drag_host_view = PassThroughView::new(bounds, mtm);
        self.addSubview(&drag_host_view);

        // Adaptive-width frosted capsule pill behind the inline folder title `NSTextField`
        // (separating capsule border from transparent NSTextField guarantees perfect vertical centering!).
        let title_edit_pill_layer = CALayer::layer();
        title_edit_pill_layer.setCornerRadius(10.0);
        title_edit_pill_layer.setCornerCurve(unsafe { kCACornerCurveContinuous });
        title_edit_pill_layer
            .setBackgroundColor(Some(&tile_layer::rgba_cgcolor(1.0, 1.0, 1.0, 0.18)));
        title_edit_pill_layer.setBorderWidth(1.0);
        title_edit_pill_layer.setBorderColor(Some(&tile_layer::rgba_cgcolor(1.0, 1.0, 1.0, 0.42)));
        title_edit_pill_layer.setHidden(true);
        if let Some(dl) = drag_host_view.layer() {
            dl.addSublayer(&title_edit_pill_layer);
        }

        *self.ivars().layers.borrow_mut() = Some(SceneLayers {
            fallback_blur_view,
            backdrop_host_view,
            backdrop_layer,
            scrim_layer,
            pages_viewport_view,
            pages_strip_view,
            chrome_layers_view,
            search_results_layer,
            search_pill_host,
            search_pill_glass,
            search_pill_layer,
            search_magnifier_layer,
            search_settings_layer,
            search_clear_layer,
            page_dots_layer,
            insertion_bar_layer,
            folder_dim_layer,
            folder_host_view,
            folder_title_layer: None,
            folder_panel_glass,
            folder_content_view,
            folder_content_layer,
            folder_scroll_layer,
            folder_scroll_mask_layer,
            folder_panel_layer,
            folder_panel_rect_cached: CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(0.0, 0.0)),
            folder_drop_slot_layer,
            title_edit_pill_layer,
            drag_host_view,
            drag_floating_layer: None,
            drag_hint_layer: None,
            grid_pages: Default::default(),
            search_tiles: Vec::new(),
            folder_tiles: Default::default(),
            dot_layers: Vec::new(),
        });
    }

    pub(super) fn setup_embedded_fields(&self, mtm: MainThreadMarker) {
        let sf = NSTextField::initWithFrame(
            NSTextField::alloc(mtm),
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(170.0, 20.0)),
        );
        sf.setBordered(false);
        sf.setDrawsBackground(false);
        sf.setFocusRingType(NSFocusRingType::None);
        sf.setFont(Some(&NSFont::systemFontOfSize(13.0)));
        if let Some(cell) = sf.cell() {
            cell.setUsesSingleLineMode(true);
            cell.setScrollable(true);
        }
        unsafe {
            sf.setDelegate(Some(ProtocolObject::from_ref(self)));
        }
        self.addSubview(&sf);
        *self.ivars().search_field.borrow_mut() = Some(sf);

        let tf = NSTextField::initWithFrame(
            NSTextField::alloc(mtm),
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(200.0, 24.0)),
        );
        tf.setEditable(true);
        tf.setSelectable(true);
        tf.setBordered(false);
        // Transparent background: the frosted capsule is rendered by `title_edit_pill_layer`,
        // allowing `tf` to be sized to exact line height and centered vertically with zero top offset!
        tf.setDrawsBackground(false);
        tf.setFocusRingType(NSFocusRingType::None);
        tf.setAlignment(NSTextAlignment::Center);
        tf.setFont(Some(&NSFont::systemFontOfSize_weight(26.0, unsafe {
            NSFontWeightMedium
        })));
        if let Some(cell) = tf.cell() {
            cell.setUsesSingleLineMode(true);
            cell.setScrollable(true);
        }
        tf.setHidden(true);
        unsafe {
            tf.setDelegate(Some(ProtocolObject::from_ref(self)));
        }
        self.addSubview(&tf);
        *self.ivars().folder_title_field.borrow_mut() = Some(tf);
        self.apply_language(i18n::active_lang());
    }
}
