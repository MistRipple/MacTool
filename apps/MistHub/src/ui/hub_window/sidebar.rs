use super::*;

impl HubWindowController {
    pub(super) fn build_sidebar_nav(&self, mtm: MainThreadMarker) {
        let host = &self.ivars().sidebar_nav_host;
        clear_subviews(host);

        let lang = self.ivars().lang.get();
        let active_tab = self.ivars().active_tab.get();
        let target: &AnyObject = self;
        let (_, updatable_count) = self.count_summary();
        let has_self_update = self.ivars().install_queue.borrow().manifest().is_some();
        let total_updates = updatable_count + usize::from(has_self_update);
        let brew_outdated = self.brew_outdated_badge();
        let uninstall_count = self.uninstall_app_count();
        let uninstall_tip = if uninstall_count > 0 {
            match lang {
                Lang::Zh => format!("应用卸载与残留清理（已扫描 {uninstall_count} 款）"),
                Lang::En => format!("App Uninstaller ({uninstall_count} scanned)"),
            }
        } else {
            lang.pick("应用卸载与残留清理", "App Uninstaller")
                .to_string()
        };

        let apple_blue = NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.478, 1.0, 1.0);
        let secondary = NSColor::secondaryLabelColor();

        struct RailItem<'a> {
            tag: isize,
            active: bool,
            sym: &'a str,
            label: &'a str,
            tip: &'a str,
            alert_dot: bool,
        }

        let discover_active = matches!(
            active_tab,
            NavTab::Featured | NavTab::System | NavTab::Media | NavTab::Developer
        );
        let primary_items = [
            RailItem {
                tag: 0,
                active: discover_active,
                sym: "star",
                label: lang.pick("探索", "Explore"),
                tip: lang.pick("精选探索与分类", "Discover & Categories"),
                alert_dot: false,
            },
            RailItem {
                tag: 4,
                active: active_tab == NavTab::Installed,
                sym: "square.grid.2x2",
                label: lang.pick("已装", "Apps"),
                tip: lang.pick("已安装应用", "Installed Apps"),
                alert_dot: false,
            },
            RailItem {
                tag: 5,
                active: active_tab == NavTab::Updates,
                sym: "arrow.triangle.2.circlepath",
                label: lang.pick("更新", "Updates"),
                tip: lang.pick("软件更新", "Software Updates"),
                alert_dot: total_updates > 0,
            },
            RailItem {
                tag: 8,
                active: active_tab == NavTab::Homebrew,
                sym: "shippingbox",
                label: "Brew",
                tip: lang.pick("Homebrew 软件包管理", "Homebrew Manager"),
                alert_dot: brew_outdated > 0,
            },
            RailItem {
                tag: 9,
                active: active_tab == NavTab::Uninstall,
                sym: "trash",
                label: lang.pick("卸载", "Remove"),
                tip: &uninstall_tip,
                alert_dot: false,
            },
        ];

        let tile_w = 54.0;
        let tile_h = 48.0;
        let tile_x = ((SIDEBAR_W - tile_w) * 0.5).floor();
        let mut y = 8.0;

        for item in primary_items {
            let container: Retained<NSView> = if item.active {
                Retained::into_super(MistCardView::new(
                    CGRect::new(CGPoint::new(tile_x, y), CGSize::new(tile_w, tile_h)),
                    SurfaceStyle::GlassRailActiveTile,
                    false,
                    mtm,
                ))
            } else {
                Retained::into_super(MistFlippedView::new(
                    CGRect::new(CGPoint::new(tile_x, y), CGSize::new(tile_w, tile_h)),
                    mtm,
                ))
            };

            let iv = NSImageView::initWithFrame(
                NSImageView::alloc(mtm),
                CGRect::new(
                    CGPoint::new((tile_w - 20.0) * 0.5, 7.0),
                    CGSize::new(20.0, 20.0),
                ),
            );
            iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            if let Some(img) = sf_symbol(item.sym, 16.0, item.active) {
                iv.setImage(Some(&img));
                iv.setContentTintColor(Some(if item.active { &apple_blue } else { &secondary }));
            }
            container.addSubview(&iv);

            let lbl = make_colored_label(
                item.label,
                10.0,
                item.active,
                if item.active { &apple_blue } else { &secondary },
                mtm,
            );
            lbl.setAlignment(NSTextAlignment::Center);
            lbl.setFrame(CGRect::new(
                CGPoint::new(0.0, 30.0),
                CGSize::new(tile_w, 14.0),
            ));
            container.addSubview(&lbl);

            if item.alert_dot {
                let dot = MistCardView::new(
                    CGRect::new(CGPoint::new(tile_w - 13.0, 6.0), CGSize::new(7.0, 7.0)),
                    SurfaceStyle::Pill {
                        r: 0.0,
                        g: 0.478,
                        b: 1.0,
                        alpha: 1.0,
                    },
                    false,
                    mtm,
                );
                container.addSubview(&dot);
            }

            let hit = make_transparent_hit_button(
                CGRect::new(CGPoint::ZERO, CGSize::new(tile_w, tile_h)),
                item.tag,
                mtm,
            );
            hit.setToolTip(Some(&NSString::from_str(item.tip)));
            unsafe {
                hit.setTarget(Some(target));
                hit.setAction(Some(objc2::sel!(hubSelectNav:)));
            }
            container.addSubview(&hit);

            host.addSubview(&container);
            y += tile_h + 7.0;
        }

        // Bottom utility anchors wrapped in a single bottom-pinned container so vertical
        // window resizing slides them natively at 120Hz via ViewMinYMargin with zero rebuilds.
        let (_, win_h) = self.current_win_size();
        let nav_h = (win_h - SIDEBAR_NAV_TOP).max(380.0);
        let av_sz = 30.0;
        let util_sz = 36.0;
        let bottom_h = util_sz * 2.0 + 6.0 + 10.0 + av_sz + 14.0;
        let bottom_group = MistFlippedView::new(
            CGRect::new(
                CGPoint::new(0.0, nav_h - bottom_h),
                CGSize::new(SIDEBAR_W, bottom_h),
            ),
            mtm,
        );
        bottom_group.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinYMargin);

        // Avatar badge pinned at the very bottom (never MistHub's desktop AppIcon)
        let av_y = bottom_h - av_sz - 14.0;
        let av_x = ((SIDEBAR_W - av_sz) * 0.5).floor();
        let session_opt = self.ivars().github_session.borrow().clone();

        let av_host = MistFlippedView::new(
            CGRect::new(CGPoint::new(av_x, av_y), CGSize::new(av_sz, av_sz)),
            mtm,
        );
        if let Some(ref session) = session_opt {
            let avatar_v = NSImageView::initWithFrame(
                NSImageView::alloc(mtm),
                CGRect::new(CGPoint::ZERO, CGSize::new(av_sz, av_sz)),
            );
            avatar_v.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            avatar_v.setWantsLayer(true);
            if let Some(layer) = avatar_v.layer() {
                layer.setCornerRadius(av_sz * 0.5);
                layer.setMasksToBounds(true);
            }
            if let Some(img) = cached_github_avatar_image(&session.login) {
                avatar_v.setImage(Some(&img));
            } else if let Some(sym) = sf_symbol("person.crop.circle.fill", 24.0, false) {
                avatar_v.setImage(Some(&sym));
                avatar_v.setContentTintColor(Some(&secondary));
            }
            av_host.addSubview(&avatar_v);
        } else {
            let circle = MistCardView::new(
                CGRect::new(CGPoint::ZERO, CGSize::new(av_sz, av_sz)),
                SurfaceStyle::Pill {
                    r: 0.12,
                    g: 0.14,
                    b: 0.18,
                    alpha: 0.88,
                },
                false,
                mtm,
            );
            if let Some(layer) = circle.layer() {
                layer.setCornerRadius(av_sz * 0.5);
            }
            let init_lbl = make_colored_label("M", 12.5, true, &NSColor::whiteColor(), mtm);
            init_lbl.setAlignment(NSTextAlignment::Center);
            init_lbl.setFrame(CGRect::new(
                CGPoint::new(0.0, 6.5),
                CGSize::new(av_sz, 17.0),
            ));
            circle.addSubview(&init_lbl);
            av_host.addSubview(&circle);
        }

        let av_hit = make_transparent_hit_button(
            CGRect::new(CGPoint::ZERO, CGSize::new(av_sz, av_sz)),
            0,
            mtm,
        );
        let av_tip = if let Some(ref s) = session_opt {
            format!("{} (@{})", s.display_name(), s.login)
        } else {
            let (cur_ver, _, _) = current_bundle_info(env!("CARGO_PKG_VERSION"));
            format!("MistHub v{cur_ver}")
        };
        av_hit.setToolTip(Some(&NSString::from_str(&av_tip)));
        unsafe {
            av_hit.setTarget(Some(target));
            av_hit.setAction(Some(objc2::sel!(hubClickSidebarFooter:)));
        }
        av_host.addSubview(&av_hit);
        bottom_group.addSubview(&av_host);

        // Compact icon triggers for Settings & Developer Hub cleanly above avatar
        let util_x = ((SIDEBAR_W - util_sz) * 0.5).floor();
        let util_items = [
            (
                7isize,
                active_tab == NavTab::Settings,
                "gearshape",
                lang.pick("设置与关于", "Settings & About"),
                av_y - util_sz - 10.0,
            ),
            (
                6isize,
                active_tab == NavTab::Submit,
                "chevron.left.forwardslash.chevron.right",
                lang.pick("开发者中心（提交 Rust 工具）", "Developer Hub"),
                0.0,
            ),
        ];

        for (tag, active, sym, tip, uy) in util_items {
            let btn_host: Retained<NSView> = if active {
                Retained::into_super(MistCardView::new(
                    CGRect::new(CGPoint::new(util_x, uy), CGSize::new(util_sz, util_sz)),
                    SurfaceStyle::GlassRailActiveTile,
                    false,
                    mtm,
                ))
            } else {
                Retained::into_super(MistFlippedView::new(
                    CGRect::new(CGPoint::new(util_x, uy), CGSize::new(util_sz, util_sz)),
                    mtm,
                ))
            };
            let iv = NSImageView::initWithFrame(
                NSImageView::alloc(mtm),
                CGRect::new(
                    CGPoint::new((util_sz - 18.0) * 0.5, (util_sz - 18.0) * 0.5),
                    CGSize::new(18.0, 18.0),
                ),
            );
            iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            if let Some(img) = sf_symbol(sym, 14.5, active) {
                iv.setImage(Some(&img));
                iv.setContentTintColor(Some(if active { &apple_blue } else { &secondary }));
            }
            btn_host.addSubview(&iv);

            let hit = make_transparent_hit_button(
                CGRect::new(CGPoint::ZERO, CGSize::new(util_sz, util_sz)),
                tag,
                mtm,
            );
            hit.setToolTip(Some(&NSString::from_str(tip)));
            unsafe {
                hit.setTarget(Some(target));
                hit.setAction(Some(objc2::sel!(hubSelectNav:)));
            }
            btn_host.addSubview(&hit);
            bottom_group.addSubview(&btn_host);
        }
        host.addSubview(&bottom_group);
    }
}
