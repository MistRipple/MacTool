//! Virtualized result viewport (`Zipo`-style overscan mounting) and MistRipple Sequoia
//! search header, context caption, and quiet footer.

use std::ops::Range;

use objc2::rc::Retained;
use objc2::{MainThreadMarker, sel};
use objc2_app_kit::{NSColor, NSLineBreakMode, NSTextAlignment};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};

use crate::core::i18n::{Lang, format_bytes, format_relative_timestamp};
use crate::core::query::DisplayRowData;
use crate::ui::widgets::*;

pub const ROW_HEIGHT: f64 = 48.0;
const OVERSCAN: usize = 4;

/// Computes the exact range of rows to mount in the AppKit viewport (always ~20–26 views even for
/// 200,000 hits!).
pub fn visible_row_range(scroll_y: f64, viewport_h: f64, total_rows: usize) -> Range<usize> {
    if total_rows == 0 || viewport_h <= 0.0 {
        return 0..0;
    }
    let y = scroll_y.max(0.0);
    let start = (y / ROW_HEIGHT).floor() as usize;
    let stop = ((y + viewport_h) / ROW_HEIGHT).ceil() as usize;
    start.saturating_sub(OVERSCAN).min(total_rows)..stop.saturating_add(OVERSCAN).min(total_rows)
}

/// Resolve hover from the current pointer and viewport, including the gaps
/// around rows. Scrolling changes this mapping without changing selection.
pub fn hovered_row_at(point: CGPoint, viewport: CGRect, width: f64, total: usize) -> Option<usize> {
    if point.x < 6.0
        || point.x >= width - 6.0
        || point.y < viewport.origin.y
        || point.y >= viewport.origin.y + viewport.size.height
        || point.x < viewport.origin.x
        || point.x >= viewport.origin.x + viewport.size.width
        || point.y < 4.0
    {
        return None;
    }
    let offset = point.y - 4.0;
    let idx = (offset / ROW_HEIGHT).floor() as usize;
    (idx < total && offset % ROW_HEIGHT < ROW_HEIGHT - 1.0).then_some(idx)
}

/// Header and rows share one coordinate system. In compact windows
/// details remain in the inspector and actions are available by context menu.
#[derive(Clone, Copy)]
struct Columns {
    name: f64,
    size: Option<f64>,
    date: Option<f64>,
    actions: Option<f64>,
}
impl Columns {
    const SIZE: f64 = 74.0;
    const DATE: f64 = 96.0;
    const ACTIONS: f64 = 78.0;
    fn for_width(width: f64) -> Self {
        let mut edge = width - 14.0;
        let mut reserve = |show: bool, w: f64| {
            show.then(|| {
                edge -= w;
                let x = edge;
                edge -= 8.0;
                x
            })
        };
        let actions = reserve(width >= 512.0, Self::ACTIONS);
        let date = reserve(width >= 488.0, Self::DATE);
        let size = reserve(width >= 300.0, Self::SIZE);
        Self {
            name: (edge - 52.0).max(1.0),
            size,
            date,
            actions,
        }
    }
}

/// Builds a single virtualized `SiftoResultRow` with restrained Apple Accent selection,
/// accent-highlighted matched filename, monospaced size/date, and inline quick-action SF Symbols.
#[allow(clippy::too_many_arguments)]
pub fn build_result_row(
    idx: usize,
    row: &DisplayRowData,
    list_w: f64,
    selected: bool,
    now_secs: i64,
    lang: Lang,
    mtm: MainThreadMarker,
) -> Retained<SiftoResultRow> {
    let y = 4.0 + (idx as f64) * ROW_HEIGHT;
    let row_w = (list_w - 12.0).max(1.0);
    let view = SiftoResultRow::new(
        CGRect::new(CGPoint::new(6.0, y), CGSize::new(row_w, ROW_HEIGHT - 1.0)),
        idx,
        row.clone(),
        row.online && !row.is_dataless && !row.target.symlink,
        selected,
        mtm,
    );

    // Subtle hairline separator between non-selected rows
    if idx > 0 && !selected {
        let sep = MistCardView::new(
            CGRect::new(
                CGPoint::new(44.0, 0.0),
                CGSize::new((row_w - 54.0).max(100.0), 0.5),
            ),
            SurfaceStyle::Hairline,
            false,
            mtm,
        );
        view.addSubview(&sep);
    }

    // Column geometry matching the table header
    let cols = Columns::for_width(list_w);
    let text_x = 44.0;
    let text_w = cols.name;

    // 1. Crisp Zero-IPC Native SF Symbol Category Icon (matching MistRipple mockups & Tido/Zipo).
    // Avoids per-row `NSWorkspace::iconForFile` IPC which pulls LaunchServices/IconServices
    // caches (~30–80 MB) into process memory and spikes CPU during fast scrolling.
    let glyph_bg = MistCardView::new(
        CGRect::new(CGPoint::new(9.0, 10.5), CGSize::new(26.0, 26.0)),
        if selected {
            SurfaceStyle::Pill {
                r: 0.0,
                g: 0.478,
                b: 1.0,
                alpha: 0.12,
            }
        } else {
            SurfaceStyle::CardFooterInset
        },
        false,
        mtm,
    );
    let tint = if selected {
        NSColor::controlAccentColor()
    } else if !row.online {
        NSColor::tertiaryLabelColor()
    } else {
        NSColor::secondaryLabelColor()
    };
    let iv = make_symbol_icon_view(
        row.category.sf_symbol(),
        CGRect::new(CGPoint::ZERO, CGSize::new(26.0, 26.0)),
        13.0,
        selected,
        &tint,
        mtm,
    );
    glyph_bg.addSubview(&iv);
    view.addSubview(&glyph_bg);

    // 2. Highlighted Filename + optional Offline / iCloud tag
    let badge_text = if text_w < 150.0 {
        None
    } else if !row.online {
        Some(lang.pick("未挂载", "Offline"))
    } else if row.is_dataless {
        Some("iCloud")
    } else {
        None
    };
    let name_w = if badge_text.is_some() {
        text_w - 68.0
    } else {
        text_w
    };

    let name_lbl = make_label(&row.name, 13.0, selected, !row.online, mtm);
    let attr = make_highlighted_filename(&row.name, &row.highlight_ranges, selected, !row.online);
    name_lbl.setAttributedStringValue(&attr);
    name_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
    name_lbl.setFrame(CGRect::new(
        CGPoint::new(text_x, 6.5),
        CGSize::new(name_w, 18.0),
    ));
    view.addSubview(&name_lbl);

    if let Some(tag) = badge_text {
        let tag_lbl = make_colored_label(tag, 9.5, true, &NSColor::secondaryLabelColor(), mtm);
        tag_lbl.sizeToFit();
        let tw = tag_lbl.frame().size.width.ceil() + 12.0;
        let pill = MistCardView::new(
            CGRect::new(
                CGPoint::new(text_x + name_w + 6.0, 7.5),
                CGSize::new(tw, 16.0),
            ),
            SurfaceStyle::Pill {
                r: 0.5,
                g: 0.53,
                b: 0.58,
                alpha: 0.14,
            },
            false,
            mtm,
        );
        tag_lbl.setFrame(CGRect::new(
            CGPoint::new(6.0, 1.5),
            CGSize::new(tw - 10.0, 13.0),
        ));
        pill.addSubview(&tag_lbl);
        view.addSubview(&pill);
    }

    // 3. Muted Parent Path
    let path_lbl = make_label(&row.parent_display, 11.0, false, true, mtm);
    path_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
    path_lbl.setFrame(CGRect::new(
        CGPoint::new(text_x, 26.0),
        CGSize::new(text_w, 15.0),
    ));
    view.addSubview(&path_lbl);

    // 4. Size Column (monospaced digits)
    if let Some(x) = cols.size {
        let size_x = x - 6.0;
        let size_w = Columns::SIZE;
        let size_text = if row.is_dir {
            "—".to_string()
        } else {
            format_bytes(row.size)
        };
        let size_lbl = make_mono_digit_label(&size_text, 12.0, false, !selected, mtm);
        size_lbl.setAlignment(NSTextAlignment::Right);
        size_lbl.setFrame(CGRect::new(
            CGPoint::new(size_x, 15.5),
            CGSize::new(size_w, 16.0),
        ));
        view.addSubview(&size_lbl);
    }

    // 5. Modified Time Column (monospaced digits)
    if let Some(x) = cols.date {
        let date_x = x - 6.0;
        let date_w = Columns::DATE;
        let date_text = format_relative_timestamp(row.mtime, now_secs, lang);
        let date_lbl = make_mono_digit_label(&date_text, 12.0, false, !selected, mtm);
        date_lbl.setAlignment(NSTextAlignment::Right);
        date_lbl.setFrame(CGRect::new(
            CGPoint::new(date_x, 15.5),
            CGSize::new(date_w, 16.0),
        ));
        view.addSubview(&date_lbl);
    }

    // 6. Quiet Inline Monochrome Row Actions (`info.circle`, `folder`, `terminal`) with native
    // hover pill & press feedback.
    let Some(actions_x) = cols.actions.map(|x| x - 6.0) else {
        return view;
    };
    let icon_btns: [(&str, &str, objc2::runtime::Sel, bool); 3] = [
        (
            "info.circle",
            lang.pick("快速预览 (Space)", "Quick Look (Space)"),
            sel!(siftoRowQuickLook:),
            row.online && !row.is_dataless && !row.target.symlink,
        ),
        (
            "folder",
            lang.pick("在访达中显示 (⌘↩)", "Reveal in Finder (⌘↩)"),
            sel!(siftoRowReveal:),
            row.online && !row.is_dataless && !row.target.symlink,
        ),
        (
            "terminal",
            lang.pick("在终端中打开目录", "Open Folder in Terminal"),
            sel!(siftoRowTerminal:),
            row.online && !row.is_dataless && !row.target.symlink,
        ),
    ];

    for (bi, (sym, tip, action, enabled)) in icon_btns.into_iter().enumerate() {
        if !enabled {
            continue;
        }
        let bx = actions_x + (bi as f64) * 26.0;
        let slot = CGRect::new(CGPoint::new(bx, 11.5), CGSize::new(24.0, 24.0));
        let btn = SiftoIconButton::new(slot, sym, 13.0, false, !selected, tip, 0, action, mtm);
        btn.setHidden(!selected);
        view.addSubview(&btn);
    }

    view
}

/// Renders the table header row inside the top of the `ElevatedCard` results box.
pub fn build_table_header(
    width: f64,
    lang: Lang,
    mtm: MainThreadMarker,
) -> Retained<MistFlippedView> {
    let hdr = MistFlippedView::new(CGRect::new(CGPoint::ZERO, CGSize::new(width, 32.0)), mtm);

    let cols = Columns::for_width(width);
    let name_h = make_label(
        lang.pick("名称与位置", "Name & Path"),
        11.5,
        false,
        true,
        mtm,
    );
    name_h.setFrame(CGRect::new(
        CGPoint::new(16.0, 8.0),
        CGSize::new(cols.name + 30.0, 16.0),
    ));
    hdr.addSubview(&name_h);
    for (x, w, text) in [
        (cols.size, Columns::SIZE, lang.pick("大小", "Size")),
        (cols.date, Columns::DATE, lang.pick("修改时间", "Modified")),
        (cols.actions, Columns::ACTIONS, lang.pick("操作", "Actions")),
    ] {
        if let Some(x) = x {
            let label = make_label(text, 11.5, false, true, mtm);
            label.setAlignment(NSTextAlignment::Right);
            label.setFrame(CGRect::new(CGPoint::new(x, 8.0), CGSize::new(w, 16.0)));
            hdr.addSubview(&label);
        }
    }
    let line = MistCardView::new(
        CGRect::new(CGPoint::new(0.0, 31.5), CGSize::new(width, 0.5)),
        SurfaceStyle::Hairline,
        false,
        mtm,
    );
    hdr.addSubview(&line);
    hdr
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_columns_preserve_the_filename_and_badge() {
        for w in 319..1400 {
            let c = Columns::for_width(w as f64);
            assert!(c.name >= 150.0);
            assert!(c.size.is_none_or(|x| x >= c.name + 52.0));
        }
    }
    #[test]
    fn two_hundred_thousand_rows_only_mount_viewport() {
        assert!(visible_row_range(0.0, 600.0, 0).is_empty());
        assert_eq!(visible_row_range(0.0, 576.0, 200_000), 0..16);
        let mid = visible_row_range(48_000.0, 576.0, 200_000);
        assert!(mid.len() <= 22);
        assert_eq!(mid.start, 996);
    }

    #[test]
    fn hover_tracks_the_viewport_without_selecting_rows() {
        let bounds = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(500.0, 96.0));
        assert_eq!(
            hovered_row_at(CGPoint::new(20.0, 10.0), bounds, 500.0, 100),
            Some(0)
        );
        let scrolled = CGRect::new(CGPoint::new(0.0, 96.0), bounds.size);
        assert_eq!(
            hovered_row_at(CGPoint::new(20.0, 106.0), scrolled, 500.0, 100),
            Some(2)
        );
        assert_eq!(
            hovered_row_at(CGPoint::new(20.0, 96.0), bounds, 500.0, 100),
            None
        );
        assert_eq!(
            hovered_row_at(CGPoint::new(2.0, 106.0), scrolled, 500.0, 100),
            None
        );
        assert_eq!(
            hovered_row_at(CGPoint::new(20.0, 99.0), scrolled, 500.0, 100),
            None
        );
        assert_eq!(
            hovered_row_at(CGPoint::new(20.0, 106.0), scrolled, 500.0, 2),
            None
        );
    }
}
