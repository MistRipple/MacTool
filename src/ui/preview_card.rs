use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSButton, NSColor, NSImageScaling, NSImageView, NSTextField};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::NSString;

use crate::ui::icon_for_extension;
use crate::ui::widgets::{
    CardStyle, MenoCardView, make_inset_separator, make_label, make_transparent_hit_button,
    sf_symbol,
};

/// Visual miniature macOS Finder menu preview card used on the "通用" pane.
/// Uses real 12×12 Retina document icons and live top enabled file types.
pub struct LayoutPreviewCard {
    pub card: Retained<MenoCardView>,
    pub check_iv: Retained<NSImageView>,
    pub hit: Retained<NSButton>,
    row_icons: [Retained<NSImageView>; 3],
    row_labels: [Retained<NSTextField>; 3],
    is_submenu: bool,
}

impl LayoutPreviewCard {
    pub fn new(frame: CGRect, is_submenu: bool, mtm: MainThreadMarker) -> Self {
        let w = frame.size.width;
        let h = frame.size.height;
        let card = MenoCardView::new(
            frame,
            CardStyle::SelectableCard { selected: false },
            false,
            mtm,
        );

        let stage_w = w - 20.0;
        let stage_h = 92.0;
        let stage = MenoCardView::new(
            CGRect::new(CGPoint::new(10.0, 10.0), CGSize::new(stage_w, stage_h)),
            CardStyle::PreviewStage,
            false,
            mtm,
        );
        card.addSubview(&stage);

        let mut icons_vec = Vec::with_capacity(3);
        let mut labels_vec = Vec::with_capacity(3);

        if is_submenu {
            let m1_w = 88.0;
            let m2_w = 100.0;
            let total_w = m1_w + 4.0 + m2_w;
            let start_x = ((stage_w - total_w) * 0.5).max(6.0);

            let m1 = MenoCardView::new(
                CGRect::new(CGPoint::new(start_x, 11.0), CGSize::new(m1_w, 68.0)),
                CardStyle::MiniMenuBox,
                false,
                mtm,
            );
            stage.addSubview(&m1);
            m1.addSubview(&MenoCardView::new(
                CGRect::new(CGPoint::new(9.0, 11.0), CGSize::new(48.0, 4.5)),
                CardStyle::MiniPlaceholderBar,
                false,
                mtm,
            ));
            m1.addSubview(&MenoCardView::new(
                CGRect::new(CGPoint::new(9.0, 23.0), CGSize::new(36.0, 4.5)),
                CardStyle::MiniPlaceholderBar,
                false,
                mtm,
            ));

            let hl = MenoCardView::new(
                CGRect::new(CGPoint::new(4.0, 39.0), CGSize::new(m1_w - 8.0, 19.0)),
                CardStyle::MiniHighlight,
                false,
                mtm,
            );
            let hl_lbl = make_label("新建文件  ›", 9.0, true, false, mtm);
            hl_lbl.setTextColor(Some(&NSColor::whiteColor()));
            hl_lbl.setFrame(CGRect::new(
                CGPoint::new(7.0, 2.5),
                CGSize::new(m1_w - 18.0, 14.0),
            ));
            hl.addSubview(&hl_lbl);
            m1.addSubview(&hl);

            let m2 = MenoCardView::new(
                CGRect::new(
                    CGPoint::new(start_x + m1_w + 4.0, 21.0),
                    CGSize::new(m2_w, 60.0),
                ),
                CardStyle::MiniMenuBox,
                false,
                mtm,
            );
            stage.addSubview(&m2);
            for i in 0..3 {
                let ry = 6.0 + (i as f64) * 16.5;
                let iv = NSImageView::initWithFrame(
                    NSImageView::alloc(mtm),
                    CGRect::new(CGPoint::new(7.0, ry + 1.0), CGSize::new(12.0, 12.0)),
                );
                iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
                m2.addSubview(&iv);
                icons_vec.push(iv);

                let rl = make_label("", 9.0, false, false, mtm);
                rl.setFrame(CGRect::new(
                    CGPoint::new(22.0, ry),
                    CGSize::new(m2_w - 26.0, 14.0),
                ));
                m2.addSubview(&rl);
                labels_vec.push(rl);
            }
        } else {
            let m1_w = (stage_w - 36.0).clamp(140.0, 166.0);
            let start_x = (stage_w - m1_w) * 0.5;
            let m1 = MenoCardView::new(
                CGRect::new(CGPoint::new(start_x, 6.0), CGSize::new(m1_w, 80.0)),
                CardStyle::MiniMenuBox,
                false,
                mtm,
            );
            stage.addSubview(&m1);
            m1.addSubview(&MenoCardView::new(
                CGRect::new(CGPoint::new(10.0, 8.5), CGSize::new(56.0, 4.5)),
                CardStyle::MiniPlaceholderBar,
                false,
                mtm,
            ));
            m1.addSubview(&make_inset_separator(19.0, m1_w, mtm));

            for i in 0..3 {
                let ry = 24.0 + (i as f64) * 17.5;
                let iv = NSImageView::initWithFrame(
                    NSImageView::alloc(mtm),
                    CGRect::new(CGPoint::new(9.0, ry + 1.0), CGSize::new(12.0, 12.0)),
                );
                iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
                m1.addSubview(&iv);
                icons_vec.push(iv);

                let rl = make_label("", 9.0, false, false, mtm);
                rl.setFrame(CGRect::new(
                    CGPoint::new(24.0, ry),
                    CGSize::new(m1_w - 30.0, 14.0),
                ));
                m1.addSubview(&rl);
                labels_vec.push(rl);
            }
        }

        let title_str = if is_submenu {
            "折叠到二级菜单"
        } else {
            "一级菜单平铺"
        };
        let sub_str = if is_submenu {
            "收起为「新建文件 ▶」"
        } else {
            "直接展示在右键首页"
        };

        let title_lbl = make_label(title_str, 12.5, true, false, mtm);
        title_lbl.setFrame(CGRect::new(
            CGPoint::new(12.0, 111.0),
            CGSize::new(w - 40.0, 17.0),
        ));
        card.addSubview(&title_lbl);

        let sub_lbl = make_label(sub_str, 11.0, false, true, mtm);
        sub_lbl.setFrame(CGRect::new(
            CGPoint::new(12.0, 130.0),
            CGSize::new(w - 24.0, 15.0),
        ));
        card.addSubview(&sub_lbl);

        let check_iv = NSImageView::initWithFrame(
            NSImageView::alloc(mtm),
            CGRect::new(CGPoint::new(w - 27.0, 110.0), CGSize::new(16.0, 16.0)),
        );
        check_iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        if let Some(img) = sf_symbol("checkmark.circle.fill", 14.5, true) {
            check_iv.setImage(Some(&img));
            check_iv.setContentTintColor(Some(&NSColor::controlAccentColor()));
        }
        card.addSubview(&check_iv);

        let hit = make_transparent_hit_button(
            CGRect::new(CGPoint::ZERO, CGSize::new(w, h)),
            0,
            mtm,
        );
        hit.setToolTip(Some(&NSString::from_str(if is_submenu {
            "将所有新建类型收起为「新建文件 ▶」二级菜单"
        } else {
            "将启用的新建类型直接平铺展示在访达右键一级菜单"
        })));
        card.addSubview(&hit);

        let row_icons: [Retained<NSImageView>; 3] = icons_vec.try_into().ok().unwrap();
        let row_labels: [Retained<NSTextField>; 3] = labels_vec.try_into().ok().unwrap();
        Self {
            card,
            check_iv,
            hit,
            row_icons,
            row_labels,
            is_submenu,
        }
    }

    pub fn set_selected(&self, selected: bool) {
        self.check_iv.setHidden(!selected);
        self.card.set_style(CardStyle::SelectableCard { selected });
    }

    /// Updates miniature menu rows with the user's real top enabled `(display_name, extension)` pairs.
    pub fn update_sample_items(&self, enabled_items: &[(String, String)]) {
        let fallback = [
            ("纯文本文档", "txt"),
            ("Word 文档", "docx"),
            ("Excel 工作簿", "xlsx"),
        ];
        for (i, &(fb_name, fb_ext)) in fallback.iter().enumerate() {
            let (name, ext) = enabled_items
                .get(i)
                .map(|(n, e)| (n.as_str(), e.as_str()))
                .unwrap_or((fb_name, fb_ext));
            let text = if self.is_submenu {
                name.to_string()
            } else {
                format!("新建 {name}")
            };
            self.row_labels[i].setStringValue(&NSString::from_str(&text));
            let icon = icon_for_extension(ext, 12.0);
            self.row_icons[i].setImage(Some(&icon));
        }
    }
}
