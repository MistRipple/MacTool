//! Collapsible right inspector card (`SurfaceStyle::ElevatedCard`) with bounded ImageIO
//! thumbnails (`mistkit::thumbnail`), monospaced metadata, and `MistCapsuleButton` actions.

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly, sel};
use objc2_app_kit::{
    NSColor, NSImageAlignment, NSImageScaling, NSImageView, NSLineBreakMode, NSTextAlignment,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::NSString;

use crate::core::i18n::{Lang, format_bytes, format_full_timestamp};
use crate::core::query::DisplayRowData;
use crate::ui::widgets::*;

pub const INSPECTOR_W: f64 = 262.0;
const INSPECTOR_PADDING: f64 = 14.0;
// Bound decoding while covering the inspector at normal 1x and 2x scales. The
// image cache also accounts for the decoded row stride and has its own budget.
const MAX_THUMBNAIL_PX: f64 = 512.0;

pub fn preview_stage_size(card_size: CGSize) -> CGSize {
    CGSize::new(
        (card_size.width - INSPECTOR_PADDING * 2.0).max(100.0),
        (card_size.height - 309.0).clamp(96.0, 176.0),
    )
}

pub fn thumbnail_pixel_size(card_size: CGSize, backing_scale: f64) -> u32 {
    let stage = preview_stage_size(card_size);
    let scale = if backing_scale.is_finite() && backing_scale > 0.0 {
        backing_scale
    } else {
        1.0
    };
    (stage.width.max(stage.height) * scale)
        .ceil()
        .clamp(1.0, MAX_THUMBNAIL_PX) as u32
}

pub fn build_inspector_card(
    frame: CGRect,
    selected: Option<&DisplayRowData>,
    cached_thumb: Option<&Retained<objc2_app_kit::NSImage>>,
    lang: Lang,
    target: &AnyObject,
    mtm: MainThreadMarker,
) -> Retained<MistCardView> {
    let card = MistCardView::new(frame, SurfaceStyle::ElevatedCard, false, mtm);
    let w = frame.size.width;
    let h = frame.size.height;
    let pad = INSPECTOR_PADDING;
    let inner_w = (w - pad * 2.0).max(100.0);

    let Some(row) = selected else {
        let empty_iv = make_symbol_icon_view(
            "doc.text.magnifyingglass",
            CGRect::new(
                CGPoint::new((w - 36.0) * 0.5, (h - 60.0) * 0.5 - 10.0),
                CGSize::new(36.0, 36.0),
            ),
            26.0,
            false,
            &NSColor::tertiaryLabelColor(),
            mtm,
        );
        card.addSubview(&empty_iv);

        let empty_lbl = make_colored_label(
            lang.pick("选择一项查看详情", "Select an item to inspect"),
            12.0,
            false,
            &NSColor::tertiaryLabelColor(),
            mtm,
        );
        empty_lbl.setAlignment(NSTextAlignment::Center);
        empty_lbl.setFrame(CGRect::new(
            CGPoint::new(pad, (h - 60.0) * 0.5 + 32.0),
            CGSize::new(inner_w, 18.0),
        ));
        card.addSubview(&empty_lbl);
        return card;
    };

    // 1. Preview Stage (`SurfaceStyle::CardFooterInset`)
    let stage_size = preview_stage_size(frame.size);
    let stage_h = stage_size.height;
    let stage = MistCardView::new(
        CGRect::new(CGPoint::new(pad, pad), stage_size),
        SurfaceStyle::CardFooterInset,
        false,
        mtm,
    );

    let thumb_iv = NSImageView::initWithFrame(
        NSImageView::alloc(mtm),
        CGRect::new(CGPoint::ZERO, stage_size),
    );
    thumb_iv.setImageAlignment(NSImageAlignment::AlignCenter);
    thumb_iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
    if let Some(img) = cached_thumb {
        thumb_iv.setImage(Some(img));
        thumb_iv.setToolTip(Some(&NSString::from_str(
            lang.pick("Space 快速预览", "Space Quick Look"),
        )));
    } else if let Some(sym) = sf_symbol(row.category.sf_symbol(), 42.0, false) {
        thumb_iv.setImageScaling(NSImageScaling::ScaleNone);
        thumb_iv.setImage(Some(&sym));
        let tint = if row.online {
            NSColor::secondaryLabelColor()
        } else {
            NSColor::tertiaryLabelColor()
        };
        thumb_iv.setContentTintColor(Some(&tint));
    }
    stage.addSubview(&thumb_iv);

    let actionable = row.online && !row.target.symlink && !row.is_dataless;
    // The window footer also explains Quick Look. Keep the thumbnail unobscured
    // and reserve the status chip for placeholders and unavailable files.
    if cached_thumb.is_none() {
        let hint_text = if row.is_dataless {
            lang.pick("尚未下载", "Not downloaded")
        } else if row.target.symlink {
            lang.pick("符号链接", "Symbolic link")
        } else if row.online {
            lang.pick("Space 快速预览", "Space Quick Look")
        } else {
            lang.pick("离线快照", "Offline Snapshot")
        };
        let hint_lbl =
            make_colored_label(hint_text, 10.0, false, &NSColor::secondaryLabelColor(), mtm);
        hint_lbl.sizeToFit();
        let hw = hint_lbl.frame().size.width.ceil() + 14.0;
        let hint_pill = MistCardView::new(
            CGRect::new(
                CGPoint::new(inner_w - hw - 8.0, stage_h - 24.0),
                CGSize::new(hw, 18.0),
            ),
            SurfaceStyle::ElevatedCard,
            false,
            mtm,
        );
        hint_lbl.setFrame(CGRect::new(
            CGPoint::new(7.0, 2.0),
            CGSize::new(hw - 12.0, 14.0),
        ));
        hint_pill.addSubview(&hint_lbl);
        stage.addSubview(&hint_pill);
    }
    card.addSubview(&stage);

    // 2. Title & Path
    let mut y = pad + stage_h + 12.0;
    let title = make_label(&row.name, 13.5, true, false, mtm);
    title.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
    title.setFrame(CGRect::new(
        CGPoint::new(pad, y),
        CGSize::new(inner_w, 19.0),
    ));
    title.setToolTip(Some(&NSString::from_str(&row.name)));
    card.addSubview(&title);
    y += 22.0;

    let path_str = row.full_path.parent().map_or_else(
        || row.parent_display.clone(),
        |p| p.to_string_lossy().into_owned(),
    );
    let path_lbl = make_label(&path_str, 11.0, false, true, mtm);
    path_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingHead);
    path_lbl.setFrame(CGRect::new(
        CGPoint::new(pad, y),
        CGSize::new(inner_w, 16.0),
    ));
    path_lbl.setToolTip(Some(&NSString::from_str(&path_str)));
    card.addSubview(&path_lbl);
    y += 24.0;

    // Divider
    let sep = MistCardView::new(
        CGRect::new(CGPoint::new(pad, y), CGSize::new(inner_w, 0.5)),
        SurfaceStyle::Hairline,
        false,
        mtm,
    );
    card.addSubview(&sep);
    y += 12.0;

    // 3. Metadata Key-Value Rows
    let kind_val = match &row.ext {
        Some(ext) if !row.is_dir => format!(
            "{} {}",
            ext.to_ascii_uppercase(),
            row.category.localized_kind(lang)
        ),
        _ => row.category.localized_kind(lang).to_string(),
    };
    let size_val = if row.is_dir {
        "—".to_string()
    } else {
        format_bytes(row.size)
    };
    let mtime_val = format_full_timestamp(row.mtime);
    let vol_val = if row.online {
        row.volume_name.clone()
    } else {
        format!("{} ({})", row.volume_name, lang.pick("未挂载", "Offline"))
    };

    let rows_kv = [
        (lang.pick("种类", "Kind"), kind_val),
        (lang.pick("大小", "Size"), size_val),
        (lang.pick("修改时间", "Modified"), mtime_val),
        (lang.pick("存储卷", "Volume"), vol_val),
    ];
    for (k, v) in rows_kv {
        let kl = make_label(k, 11.5, false, true, mtm);
        kl.setFrame(CGRect::new(CGPoint::new(pad, y), CGSize::new(68.0, 16.0)));
        card.addSubview(&kl);

        let vl = make_mono_digit_label(&v, 11.5, false, false, mtm);
        vl.setAlignment(NSTextAlignment::Right);
        vl.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
        vl.setFrame(CGRect::new(
            CGPoint::new(pad + 70.0, y),
            CGSize::new((inner_w - 70.0).max(60.0), 16.0),
        ));
        card.addSubview(&vl);
        y += 23.0;
    }

    // 4. Bottom MistCapsuleButton Actions
    let grid_h = 29.0;
    let gap = 7.0;
    let primary_h = 32.0;
    let actions_total_h = primary_h + gap + grid_h + gap + grid_h;
    let ay = (h - pad - actions_total_h).max(y + 10.0);

    let open_btn = MistCapsuleButton::new(
        lang.pick("打开文件", "Open"),
        CGRect::new(CGPoint::new(pad, ay), CGSize::new(inner_w, primary_h)),
        CapsuleTone::PrimaryAccent,
        12.5,
        0,
        target,
        sel!(siftoCtxOpen:),
        mtm,
    );
    open_btn.set_enabled(actionable);
    card.addSubview(&open_btn);

    let half_w = ((inner_w - gap) * 0.5).floor();
    let r1_y = ay + primary_h + gap;
    let r2_y = r1_y + grid_h + gap;

    let reveal_btn = MistCapsuleButton::new(
        lang.pick("在访达显示", "Finder"),
        CGRect::new(CGPoint::new(pad, r1_y), CGSize::new(half_w, grid_h)),
        CapsuleTone::SoftNeutral,
        11.5,
        1,
        target,
        sel!(siftoCtxReveal:),
        mtm,
    );
    reveal_btn.set_enabled(actionable);
    card.addSubview(&reveal_btn);

    let copy_btn = MistCapsuleButton::new(
        lang.pick("复制路径", "Copy Path"),
        CGRect::new(
            CGPoint::new(pad + half_w + gap, r1_y),
            CGSize::new(half_w, grid_h),
        ),
        CapsuleTone::SoftNeutral,
        11.5,
        2,
        target,
        sel!(siftoCtxCopyPath:),
        mtm,
    );
    card.addSubview(&copy_btn);

    let term_btn = MistCapsuleButton::new(
        lang.pick("终端打开", "Terminal"),
        CGRect::new(CGPoint::new(pad, r2_y), CGSize::new(half_w, grid_h)),
        CapsuleTone::SoftNeutral,
        11.5,
        3,
        target,
        sel!(siftoCtxTerminal:),
        mtm,
    );
    term_btn.set_enabled(actionable);
    card.addSubview(&term_btn);

    let trash_btn = MistCapsuleButton::new(
        lang.pick("移到废纸篓", "Trash"),
        CGRect::new(
            CGPoint::new(pad + half_w + gap, r2_y),
            CGSize::new(half_w, grid_h),
        ),
        CapsuleTone::SoftNeutral,
        11.5,
        4,
        target,
        sel!(siftoCtxTrash:),
        mtm,
    );
    trash_btn.set_enabled(actionable);
    card.addSubview(&trash_btn);

    card
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_stage_and_thumbnail_match_the_available_space_and_backing_scale() {
        let card = CGSize::new(INSPECTOR_W, 600.0);
        let stage = preview_stage_size(card);
        assert_eq!((stage.width, stage.height), (234.0, 176.0));
        assert_eq!(thumbnail_pixel_size(card, 1.0), 234);
        assert_eq!(thumbnail_pixel_size(card, 2.0), 468);
        assert_eq!(thumbnail_pixel_size(card, 3.0), 512);
        assert_eq!(thumbnail_pixel_size(card, 0.0), 234);
        assert_eq!(thumbnail_pixel_size(card, f64::NAN), 234);

        let short = preview_stage_size(CGSize::new(INSPECTOR_W, 380.0));
        assert_eq!((short.width, short.height), (234.0, 96.0));
    }
}
