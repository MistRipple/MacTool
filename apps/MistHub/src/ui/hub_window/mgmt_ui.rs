//! Shared management-pane UI helpers used by both Homebrew and App Uninstaller
//! so top spinners, sizing, path formatting, and bound `~/Library` residual checklists
//! stay 100% visually and behaviorally consistent.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Sel};
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSButton, NSButtonType, NSColor, NSControlSize,
    NSControlStateValueOff, NSControlStateValueOn, NSLineBreakMode, NSProgressIndicator,
    NSProgressIndicatorStyle, NSScrollView, NSTextAlignment,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSNotificationCenter, NSString};

use mistkit::app_inventory::InstalledAppEntry;

use super::*;

pub(super) fn split_card_widths(card_w: f64) -> (f64, f64, f64) {
    let gap = 14.0;
    let left_w = ((card_w - gap) * 0.38).clamp(250.0, 360.0).floor();
    let right_w = (card_w - gap - left_w).max(280.0);
    (left_w, right_w, gap)
}

/// Live-resizable split-pane container handles for Homebrew & App Uninstaller.
/// Updating `left_card` / `right_card` frames lets AppKit's native `NSAutoresizingMaskOptions`
/// smoothly resize scroll views, detail tables, residual checklists, and pinned bottom bars at 120Hz.
pub(super) struct SplitLayoutRefs {
    pub left_card: Retained<MistCardView>,
    pub right_card: Retained<MistCardView>,
    pub detail_scroll: Option<Retained<NSScrollView>>,
    pub detail_doc: Option<Retained<MistFlippedView>>,
    pub detail_doc_min_h: f64,
}

impl SplitLayoutRefs {
    pub fn relayout(&self, pad_x: f64, card_w: f64, body_h: f64) -> (f64, f64) {
        let (left_w, right_w, gap) = split_card_widths(card_w);
        self.left_card.setFrame(CGRect::new(
            CGPoint::new(pad_x, 0.0),
            CGSize::new(left_w, body_h),
        ));
        self.right_card.setFrame(CGRect::new(
            CGPoint::new(pad_x + left_w + gap, 0.0),
            CGSize::new(right_w, body_h),
        ));
        let scroll_h = (body_h - 56.0).max(160.0);
        if let Some(ref scroll) = self.detail_scroll {
            scroll.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(right_w, scroll_h)));
        }
        if let Some(ref doc) = self.detail_doc {
            let total_h = self.detail_doc_min_h.max(scroll_h);
            doc.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(right_w, total_h)));
        }
        (left_w, (body_h - 12.0).max(100.0))
    }
}

/// Viewport-virtualized list for management master-detail panes (Homebrew & App Uninstaller).
/// Mounts only the ~12–18 visible rows inside the scroll clip rect instead of 100+ eager AppKit rows.
pub(super) struct VirtualList<T> {
    pub scroll: Retained<NSScrollView>,
    pub doc: Retained<MistFlippedView>,
    items: Vec<(f64, f64, T)>,
    mounted: HashMap<usize, Retained<MistFlippedView>>,
    doc_h: f64,
    width: f64,
}

impl<T> VirtualList<T> {
    pub fn attach(
        scroll: Retained<NSScrollView>,
        doc: Retained<MistFlippedView>,
        items: Vec<(f64, f64, T)>,
        doc_h: f64,
        width: f64,
        observer: &AnyObject,
        selector: Sel,
    ) -> Self {
        let clip = scroll.contentView();
        clip.setPostsBoundsChangedNotifications(true);
        unsafe {
            NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
                observer,
                selector,
                Some(objc2_app_kit::NSViewBoundsDidChangeNotification),
                Some(&clip),
            );
        }
        Self {
            scroll,
            doc,
            items,
            mounted: HashMap::new(),
            doc_h,
            width,
        }
    }

    pub fn detach(&mut self, observer: &AnyObject) {
        let clip = self.scroll.contentView();
        unsafe {
            NSNotificationCenter::defaultCenter().removeObserver_name_object(
                observer,
                Some(objc2_app_kit::NSViewBoundsDidChangeNotification),
                Some(&clip),
            );
        }
        for (_, row) in self.mounted.drain() {
            row.removeFromSuperview();
        }
    }

    fn visible_range(&self) -> Range<usize> {
        let bounds = self.scroll.contentView().bounds();
        let pad = 160.0;
        let min_y = bounds.origin.y - pad;
        let max_y = bounds.origin.y + bounds.size.height + pad;
        let start = self.items.partition_point(|(y, h, _)| y + h <= min_y);
        let end = self.items.partition_point(|(y, _, _)| *y < max_y);
        start..end
    }

    pub fn sync_visible(
        &mut self,
        mut build_row: impl FnMut(&T, f64, f64, f64) -> Retained<MistFlippedView>,
    ) {
        let range = self.visible_range();
        self.mounted.retain(|pos, row| {
            if range.contains(pos) {
                true
            } else {
                row.removeFromSuperview();
                false
            }
        });
        let w = self.width;
        for pos in range {
            if self.mounted.contains_key(&pos) {
                continue;
            }
            let (y, h, item) = &self.items[pos];
            let row = build_row(item, *y, *h, w);
            self.doc.addSubview(&row);
            self.mounted.insert(pos, row);
        }
    }

    pub fn relayout(
        &mut self,
        new_w: f64,
        new_scroll_h: f64,
        build_row: impl FnMut(&T, f64, f64, f64) -> Retained<MistFlippedView>,
    ) {
        self.width = new_w;
        let total_h = self.doc_h.max(new_scroll_h);
        self.doc
            .setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(new_w, total_h)));
        self.sync_visible(build_row);
    }
}

pub(super) fn make_small_spinner(
    frame: CGRect,
    mtm: MainThreadMarker,
) -> Retained<NSProgressIndicator> {
    let spin = NSProgressIndicator::initWithFrame(NSProgressIndicator::alloc(mtm), frame);
    spin.setStyle(NSProgressIndicatorStyle::Spinning);
    spin.setControlSize(NSControlSize::Small);
    spin.setIndeterminate(true);
    unsafe { spin.startAnimation(None) };
    spin
}

pub(super) fn user_home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/Users"))
}

pub(super) fn compact_home_path(path: &Path, home: &Path) -> String {
    if let Ok(rel) = path.strip_prefix(home) {
        format!("~/{}", rel.display())
    } else {
        path.display().to_string()
    }
}

pub(super) fn measure_btn_w(title: &str, font_size: f64, mtm: MainThreadMarker) -> f64 {
    let l = make_label(title, font_size, true, false, mtm);
    l.sizeToFit();
    (l.frame().size.width.ceil() + 26.0).max(64.0)
}

pub(super) struct ResidualSectionOutcome {
    pub next_y: f64,
    pub selected_count: usize,
    pub selected_bytes: u64,
    pub paths_in_view: Vec<PathBuf>,
}

#[derive(Clone, Copy)]
pub(super) struct ResidualSectionSelectors {
    pub toggle_all: Sel,
    pub toggle_one: Sel,
    pub reveal_one: Sel,
}

/// Renders the shared `绑定关联数据与残留` header, toggle-all button, multi-copy lock notice,
/// empty notice, and checkbox list inside either App Uninstaller or Homebrew Cask detail views.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_residual_section(
    doc: &MistFlippedView,
    entry: &InstalledAppEntry,
    selected_set: &HashSet<PathBuf>,
    home: &Path,
    pad: f64,
    right_w: f64,
    start_y: f64,
    busy: bool,
    lang: Lang,
    target: &AnyObject,
    sels: ResidualSectionSelectors,
    mtm: MainThreadMarker,
) -> ResidualSectionOutcome {
    let inner_w = right_w - pad * 2.0;
    let mut y = start_y;

    let sec_txt = match lang {
        Lang::Zh => format!(
            "绑定关联数据与残留（{} 项 · {}）",
            entry.residuals.len(),
            format_file_size(entry.residual_bytes())
        ),
        Lang::En => format!(
            "BOUND DATA & LEFTOVERS ({} · {})",
            entry.residuals.len(),
            format_file_size(entry.residual_bytes())
        ),
    };
    let sec = make_colored_label(&sec_txt, 11.0, true, &NSColor::secondaryLabelColor(), mtm);
    sec.setFrame(CGRect::new(
        CGPoint::new(pad, y + 2.0),
        CGSize::new(inner_w - 100.0, 15.0),
    ));
    sec.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
    doc.addSubview(&sec);

    if !entry.residuals.is_empty() {
        let all_on = entry
            .residuals
            .iter()
            .all(|r| selected_set.contains(&r.path));
        let tog_lbl = if all_on {
            lang.pick("取消全选", "Deselect All")
        } else {
            lang.pick("全选残留", "Select All")
        };
        let tog_w = measure_btn_w(tog_lbl, 11.0, mtm) - 8.0;
        let tog_btn = MistCapsuleButton::new(
            tog_lbl,
            CGRect::new(
                CGPoint::new(right_w - pad - tog_w, y - 3.0),
                CGSize::new(tog_w, 22.0),
            ),
            CapsuleTone::SoftNeutral,
            11.0,
            0,
            target,
            sels.toggle_all,
            mtm,
        );
        tog_btn.set_enabled(!busy);
        tog_btn.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
        doc.addSubview(&tog_btn);
    }
    y += 24.0;

    let mut paths_in_view = Vec::with_capacity(entry.residuals.len());
    let mut selected_count = 0usize;
    let mut selected_bytes = 0u64;

    if !entry.sole_owner {
        let warn = make_wrapped_label(
            lang.pick(
                "检测到本机存在多个同 Bundle ID 的应用副本（或扫描未完整）。为防止误删共享配置，已自动锁定关联数据，仅允许卸载当前应用本体。",
                "Multiple copies share this Bundle ID (or scan was incomplete). Bound data is locked to prevent removing shared settings.",
            ),
            12.0,
            true,
            CGRect::new(CGPoint::new(pad, y), CGSize::new(inner_w, 44.0)),
            mtm,
        );
        warn.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        doc.addSubview(&warn);
        y += 50.0;
    } else if entry.residuals.is_empty() {
        let none_lbl = make_colored_label(
            lang.pick(
                "未检测到绑定在 ~/Library 下的关联配置、缓存或容器残留（社交聊天目录已自动保护）。",
                "No bound ~/Library preferences, caches, or containers found (messaging histories protected).",
            ),
            12.0,
            false,
            &NSColor::tertiaryLabelColor(),
            mtm,
        );
        none_lbl.setFrame(CGRect::new(
            CGPoint::new(pad, y + 4.0),
            CGSize::new(inner_w, 18.0),
        ));
        none_lbl.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        doc.addSubview(&none_lbl);
        y += 30.0;
    } else {
        let r_row_h = 42.0;
        let list_h = (entry.residuals.len() as f64) * r_row_h + 4.0;
        let r_box = MistCardView::new(
            CGRect::new(CGPoint::new(pad, y), CGSize::new(inner_w, list_h)),
            SurfaceStyle::CardFooterInset,
            false,
            mtm,
        );
        r_box.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        for (i, res) in entry.residuals.iter().enumerate() {
            let ry = 2.0 + (i as f64) * r_row_h;
            let checked = selected_set.contains(&res.path);
            if checked {
                selected_count += 1;
                selected_bytes = selected_bytes.saturating_add(res.bytes);
            }
            paths_in_view.push(res.path.clone());

            let cb = NSButton::initWithFrame(
                NSButton::alloc(mtm),
                CGRect::new(CGPoint::new(12.0, ry + 11.0), CGSize::new(20.0, 20.0)),
            );
            cb.setButtonType(NSButtonType::Switch);
            cb.setTitle(&NSString::from_str(""));
            cb.setTag(i as isize);
            cb.setState(if checked {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
            cb.setEnabled(!busy);
            unsafe {
                cb.setTarget(Some(target));
                cb.setAction(Some(sels.toggle_one));
            }
            r_box.addSubview(&cb);

            let rev = make_symbol_button(
                "folder",
                lang.pick("在访达中查看", "Reveal in Finder"),
                CGRect::new(
                    CGPoint::new(inner_w - 30.0, ry + 10.0),
                    CGSize::new(22.0, 22.0),
                ),
                i as isize,
                None,
                target,
                sels.reveal_one,
                mtm,
            );
            rev.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
            r_box.addSubview(&rev);

            let sz = make_colored_label(
                &format_file_size(res.bytes),
                11.5,
                true,
                &NSColor::secondaryLabelColor(),
                mtm,
            );
            sz.setAlignment(NSTextAlignment::Right);
            sz.setFrame(CGRect::new(
                CGPoint::new(inner_w - 102.0, ry + 13.0),
                CGSize::new(66.0, 16.0),
            ));
            sz.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
            r_box.addSubview(&sz);

            let kind_lbl = res.kind.label(lang == Lang::Zh);
            let (kp, kw) = make_pill(
                kind_lbl,
                SurfaceStyle::Pill {
                    r: 0.5,
                    g: 0.5,
                    b: 0.55,
                    alpha: 0.14,
                },
                &NSColor::secondaryLabelColor(),
                CGPoint::new(36.0, ry + 11.5),
                mtm,
            );
            r_box.addSubview(&kp);

            let p_short = compact_home_path(&res.path, home);
            let pl = make_colored_label(&p_short, 11.5, false, &NSColor::labelColor(), mtm);
            pl.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
            pl.setFrame(CGRect::new(
                CGPoint::new(36.0 + kw + 8.0, ry + 13.0),
                CGSize::new((inner_w - 110.0 - 36.0 - kw - 8.0).max(80.0), 16.0),
            ));
            pl.setToolTip(Some(&NSString::from_str(&res.path.to_string_lossy())));
            pl.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
            r_box.addSubview(&pl);

            if i + 1 < entry.residuals.len() {
                let sep = MistCardView::new(
                    CGRect::new(
                        CGPoint::new(12.0, ry + r_row_h - 1.0),
                        CGSize::new(inner_w - 24.0, 1.0),
                    ),
                    SurfaceStyle::Hairline,
                    false,
                    mtm,
                );
                sep.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
                r_box.addSubview(&sep);
            }
        }
        doc.addSubview(&r_box);
        y += list_h + 16.0;
    }

    ResidualSectionOutcome {
        next_y: y,
        selected_count,
        selected_bytes,
        paths_in_view,
    }
}
