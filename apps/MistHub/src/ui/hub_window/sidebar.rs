use super::*;

impl HubWindowController {
    pub(super) fn build_sidebar_nav(&self, mtm: MainThreadMarker) {
        let host = &self.ivars().sidebar_nav_host;
        clear_subviews(host);

        let lang = self.ivars().lang.get();
        let active_tab = self.ivars().active_tab.get();
        let target: &AnyObject = self;
        let (installed_count, updatable_count) = self.count_summary();
        let has_self_update = self.ivars().install_queue.borrow().manifest().is_some();
        let total_updates = updatable_count + usize::from(has_self_update);
        let brew_outdated = self.brew_outdated_badge();
        let uninstall_count = self.uninstall_app_count();

        let catalog = self.ivars().catalog.borrow();
        let sys_count = catalog
            .iter()
            .filter(|a| a.category == AppCategory::System)
            .count();
        let media_count = catalog
            .iter()
            .filter(|a| a.category == AppCategory::Media)
            .count();
        let dev_count = catalog
            .iter()
            .filter(|a| a.category == AppCategory::Developer)
            .count();

        let apple_blue = NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.478, 1.0, 1.0);

        struct NavItem<'a> {
            tag: isize,
            tab: NavTab,
            sym: &'a str,
            label: &'a str,
            badge: Option<(String, bool)>,
        }

        let sections: [(&str, Vec<NavItem<'_>>); 4] = [
            (
                lang.pick("探索", "DISCOVER"),
                vec![NavItem {
                    tag: 0,
                    tab: NavTab::Featured,
                    sym: "star",
                    label: lang.pick("精选探索", "Discover"),
                    badge: None,
                }],
            ),
            (
                lang.pick("分类", "CATEGORIES"),
                vec![
                    NavItem {
                        tag: 1,
                        tab: NavTab::System,
                        sym: "gearshape.2",
                        label: lang.pick("系统工具", "System"),
                        badge: (sys_count > 0).then(|| (sys_count.to_string(), false)),
                    },
                    NavItem {
                        tag: 2,
                        tab: NavTab::Media,
                        sym: "photo.on.rectangle.angled",
                        label: lang.pick("媒体影像", "Media"),
                        badge: (media_count > 0).then(|| (media_count.to_string(), false)),
                    },
                    NavItem {
                        tag: 3,
                        tab: NavTab::Developer,
                        sym: "chevron.left.forwardslash.chevron.right",
                        label: lang.pick("编程开发", "Developer"),
                        badge: (dev_count > 0).then(|| (dev_count.to_string(), false)),
                    },
                ],
            ),
            (
                lang.pick("管理", "LIBRARY"),
                vec![
                    NavItem {
                        tag: 4,
                        tab: NavTab::Installed,
                        sym: "square.grid.2x2",
                        label: lang.pick("已安装", "Installed"),
                        badge: (installed_count > 0).then(|| (installed_count.to_string(), false)),
                    },
                    NavItem {
                        tag: 5,
                        tab: NavTab::Updates,
                        sym: "arrow.triangle.2.circlepath",
                        label: lang.pick("软件更新", "Updates"),
                        badge: (total_updates > 0).then(|| (total_updates.to_string(), true)),
                    },
                    NavItem {
                        tag: 8,
                        tab: NavTab::Homebrew,
                        sym: "shippingbox",
                        label: "Homebrew",
                        badge: (brew_outdated > 0).then(|| (brew_outdated.to_string(), true)),
                    },
                    NavItem {
                        tag: 9,
                        tab: NavTab::Uninstall,
                        sym: "trash",
                        label: lang.pick("应用卸载", "Uninstall"),
                        badge: (uninstall_count > 0).then(|| (uninstall_count.to_string(), false)),
                    },
                ],
            ),
            (
                lang.pick("更多", "MORE"),
                vec![
                    NavItem {
                        tag: 6,
                        tab: NavTab::Submit,
                        sym: "hammer",
                        label: lang.pick("开发者中心", "Developer Hub"),
                        badge: None,
                    },
                    NavItem {
                        tag: 7,
                        tab: NavTab::Settings,
                        sym: "gearshape",
                        label: lang.pick("设置与关于", "Settings"),
                        badge: None,
                    },
                ],
            ),
        ];

        let mut y = 4.0;
        for (sec_title, items) in sections {
            let sec_lbl =
                make_colored_label(sec_title, 10.5, true, &NSColor::tertiaryLabelColor(), mtm);
            sec_lbl.setFrame(CGRect::new(
                CGPoint::new(22.0, y),
                CGSize::new(SIDEBAR_W - 36.0, 14.0),
            ));
            host.addSubview(&sec_lbl);
            y += 17.0;

            for item in items {
                let selected = active_tab == item.tab;
                let row = MistCardView::new(
                    CGRect::new(CGPoint::new(12.0, y), CGSize::new(SIDEBAR_W - 24.0, 29.0)),
                    SurfaceStyle::NavRow { selected },
                    false,
                    mtm,
                );

                // Clean Mac App Store monochrome / Apple-Blue SF Symbol (no loud colored boxes)
                let iv = NSImageView::initWithFrame(
                    NSImageView::alloc(mtm),
                    CGRect::new(CGPoint::new(10.0, 5.5), CGSize::new(18.0, 18.0)),
                );
                iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
                if let Some(img) = sf_symbol(item.sym, 14.0, selected) {
                    iv.setImage(Some(&img));
                    let secondary = NSColor::secondaryLabelColor();
                    iv.setContentTintColor(Some(if selected { &apple_blue } else { &secondary }));
                }
                row.addSubview(&iv);

                let lbl = make_label(item.label, 13.0, selected, false, mtm);
                lbl.setFrame(CGRect::new(
                    CGPoint::new(36.0, 5.5),
                    CGSize::new(128.0, 18.0),
                ));
                row.addSubview(&lbl);

                if let Some((txt, is_alert)) = item.badge {
                    if is_alert {
                        let (pill, pw) = make_pill(
                            &txt,
                            SurfaceStyle::Pill {
                                r: 0.0,
                                g: 0.478,
                                b: 1.0,
                                alpha: 0.16,
                            },
                            &apple_blue,
                            CGPoint::ZERO,
                            mtm,
                        );
                        pill.setFrame(CGRect::new(
                            CGPoint::new(SIDEBAR_W - 24.0 - pw - 8.0, 5.0),
                            CGSize::new(pw, 19.0),
                        ));
                        row.addSubview(&pill);
                    } else {
                        let cnt = make_colored_label(
                            &txt,
                            11.5,
                            false,
                            &NSColor::tertiaryLabelColor(),
                            mtm,
                        );
                        cnt.setAlignment(NSTextAlignment::Right);
                        cnt.setFrame(CGRect::new(
                            CGPoint::new(SIDEBAR_W - 24.0 - 34.0, 6.5),
                            CGSize::new(24.0, 16.0),
                        ));
                        row.addSubview(&cnt);
                    }
                }

                let hit = make_transparent_hit_button(
                    CGRect::new(CGPoint::ZERO, CGSize::new(SIDEBAR_W - 24.0, 29.0)),
                    item.tag,
                    mtm,
                );
                unsafe {
                    hit.setTarget(Some(target));
                    hit.setAction(Some(objc2::sel!(hubSelectNav:)));
                }
                row.addSubview(&hit);

                host.addSubview(&row);
                y += 30.0;
            }
            y += 10.0;
        }

        // Mac App Store bottom-left Smart Footer:
        // - Signed out: MistHub app info (never surprise-jumps to a webpage!)
        // - Signed in: Real GitHub circular avatar + user's GitHub name + native account NSMenu
        let (_, win_h) = self.current_win_size();
        let nav_h = (win_h - 92.0).max(460.0);
        let footer_y = nav_h - 60.0;
        let sep = MistCardView::new(
            CGRect::new(
                CGPoint::new(16.0, footer_y),
                CGSize::new(SIDEBAR_W - 32.0, 0.5),
            ),
            SurfaceStyle::Hairline,
            false,
            mtm,
        );
        host.addSubview(&sep);

        let session_opt = self.ivars().github_session.borrow().clone();
        if let Some(session) = session_opt {
            let avatar_v = NSImageView::initWithFrame(
                NSImageView::alloc(mtm),
                CGRect::new(CGPoint::new(16.0, footer_y + 13.0), CGSize::new(32.0, 32.0)),
            );
            avatar_v.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            avatar_v.setWantsLayer(true);
            if let Some(layer) = avatar_v.layer() {
                layer.setCornerRadius(16.0);
                layer.setMasksToBounds(true);
            }
            if let Some(img) = cached_github_avatar_image(&session.login) {
                avatar_v.setImage(Some(&img));
            } else if let Some(sym) = sf_symbol("person.crop.circle.fill", 26.0, false) {
                avatar_v.setImage(Some(&sym));
            }
            host.addSubview(&avatar_v);

            let gh_name = make_label(session.display_name(), 12.5, true, false, mtm);
            gh_name.setFrame(CGRect::new(
                CGPoint::new(56.0, footer_y + 12.0),
                CGSize::new(154.0, 16.0),
            ));
            host.addSubview(&gh_name);

            let gh_sub = make_label(
                &format!("@{} · {}", session.login, lang.pick("开发者", "Developer")),
                10.5,
                false,
                true,
                mtm,
            );
            gh_sub.setFrame(CGRect::new(
                CGPoint::new(56.0, footer_y + 29.0),
                CGSize::new(154.0, 14.0),
            ));
            host.addSubview(&gh_sub);
        } else {
            let (cur_ver, _, _) = current_bundle_info(env!("CARGO_PKG_VERSION"));

            let brand_name = make_label("MistHub", 12.5, true, false, mtm);
            brand_name.setFrame(CGRect::new(
                CGPoint::new(18.0, footer_y + 12.0),
                CGSize::new(SIDEBAR_W - 36.0, 16.0),
            ));
            host.addSubview(&brand_name);

            let brand_sub = make_label(
                &match lang {
                    Lang::Zh => format!("Rust 应用商店 · v{cur_ver}"),
                    Lang::En => format!("Rust App Store · v{cur_ver}"),
                },
                10.5,
                false,
                true,
                mtm,
            );
            brand_sub.setFrame(CGRect::new(
                CGPoint::new(18.0, footer_y + 29.0),
                CGSize::new(SIDEBAR_W - 36.0, 14.0),
            ));
            host.addSubview(&brand_sub);
        }

        let footer_hit = make_transparent_hit_button(
            CGRect::new(
                CGPoint::new(12.0, footer_y + 6.0),
                CGSize::new(SIDEBAR_W - 24.0, 46.0),
            ),
            0,
            mtm,
        );
        unsafe {
            footer_hit.setTarget(Some(target));
            footer_hit.setAction(Some(objc2::sel!(hubClickSidebarFooter:)));
        }
        host.addSubview(&footer_hit);
    }
}
