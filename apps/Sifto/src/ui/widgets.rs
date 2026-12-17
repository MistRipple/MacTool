//! Shared native AppKit controls for Sifto, extending `mistkit::ui::controls` with
//! hover/selection result rows, native `NSURL` drag-out, Sequoia scope tabs, and accent match
//! highlighting.

pub use mistkit::ui::controls::*;
pub use mistkit::ui::*;

use crate::core::query::DisplayRowData;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{
    AnyThread, DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel,
};
use objc2_app_kit::{
    NSColor, NSControlSize, NSDragOperation, NSDraggingItem, NSDraggingSource, NSEvent, NSFont,
    NSFontAttributeName, NSForegroundColorAttributeName, NSImage, NSImageScaling, NSImageView,
    NSLineBreakMode, NSMenu, NSMenuItem, NSPasteboardItem, NSPasteboardTypeFileURL,
    NSPasteboardTypeString, NSProgressIndicator, NSTextAlignment, NSTextField, NSTrackingArea,
    NSTrackingAreaOptions, NSView,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSArray, NSAttributedString, NSDictionary, NSMutableAttributedString, NSObjectProtocol,
    NSRange, NSString, NSURL,
};

use crate::core::i18n::current_lang;
use crate::platform::actions::detect_preferred_terminal;

// ---------------------------------------------------------------------------
// Interactive File Row (`SiftoResultRow`) with Native `NSURL` Drag-Out
// ---------------------------------------------------------------------------

pub struct ResultRowIvars {
    row_index: Cell<usize>,
    data: DisplayRowData,
    online: Cell<bool>,
    selected: Cell<bool>,
    hovered: Cell<bool>,
    mouse_down_pt: Cell<Option<CGPoint>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ResultRowIvars]
    pub struct SiftoResultRow;

    unsafe impl NSObjectProtocol for SiftoResultRow {}

    unsafe impl NSDraggingSource for SiftoResultRow {
        #[unsafe(method(draggingSession:sourceOperationMaskForDraggingContext:))]
        fn dragging_source_mask(
            &self,
            _session: &objc2_app_kit::NSDraggingSession,
            _context: objc2_app_kit::NSDraggingContext,
        ) -> NSDragOperation {
            NSDragOperation::Copy | NSDragOperation::Generic | NSDragOperation::Link
        }
    }

    impl SiftoResultRow {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(wantsUpdateLayer))]
        fn wants_update_layer(&self) -> bool {
            true
        }

        #[unsafe(method(updateLayer))]
        fn update_layer(&self) {
            self.apply_row_style();
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn appearance_changed(&self) {
            self.apply_row_style();
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            self.ivars()
                .mouse_down_pt
                .set(Some(event.locationInWindow()));
            let idx = self.ivars().row_index.get();
            let clicks = event.clickCount();
            crate::ui::app::with_active_controller(|ctrl| {
                ctrl.handle_row_click(idx, clicks, &self.ivars().data);
            });
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            if !self.ivars().online.get() {
                return;
            }
            let Some(start) = self.ivars().mouse_down_pt.get() else {
                return;
            };
            let cur = event.locationInWindow();
            if (cur.x - start.x).hypot(cur.y - start.y) < 5.0 {
                return;
            }
            self.ivars().mouse_down_pt.set(None);
            let row = &self.ivars().data;
            let path = &row.target.path;
            if !crate::ui::app::with_active_controller(|ctrl| ctrl.can_drag(row)).unwrap_or(false) {
                return;
            }
            let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
            let pb_item = NSPasteboardItem::new();
            if let Some(abs) = url.absoluteString() {
                pb_item.setString_forType(&abs, unsafe { NSPasteboardTypeFileURL });
            }
            pb_item.setString_forType(&NSString::from_str(&path.to_string_lossy()), unsafe {
                NSPasteboardTypeString
            });
            let writer = ProtocolObject::from_retained(pb_item);
            let drag_item = NSDraggingItem::initWithPasteboardWriter(NSDraggingItem::alloc(), &writer);
            let sym = if row.is_dir {
                "folder.fill"
            } else {
                "doc.fill"
            };
            let local = self.convertPoint_fromView(cur, None);
            let drag_rect = CGRect::new(
                CGPoint::new(local.x - 16.0, local.y - 16.0),
                CGSize::new(32.0, 32.0),
            );
            if let Some(icon) = sf_symbol(sym, 28.0, false) {
                unsafe {
                    drag_item.setDraggingFrame_contents(drag_rect, Some(&icon));
                }
            } else {
                unsafe {
                    drag_item.setDraggingFrame_contents(drag_rect, None);
                }
            }
            let items = NSArray::from_retained_slice(&[drag_item]);
            let source = ProtocolObject::from_ref(self);
            let _ = self.beginDraggingSessionWithItems_event_source(&items, event, source);
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, event: &NSEvent) {
            let idx = self.ivars().row_index.get();
            crate::ui::app::with_active_controller(|ctrl| {
                if !ctrl.begin_context(idx, &self.ivars().data) {
                    return;
                }
                let menu = build_row_context_menu(self.ivars().online.get(), self.mtm());
                NSMenu::popUpContextMenu_withEvent_forView(&menu, event, self);
                ctrl.end_context();
            });
        }
    }
);

impl SiftoResultRow {
    pub fn new(
        frame: CGRect,
        row_index: usize,
        data: DisplayRowData,
        online: bool,
        selected: bool,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(ResultRowIvars {
            row_index: Cell::new(row_index),
            data,
            online: Cell::new(online),
            selected: Cell::new(selected),
            hovered: Cell::new(false),
            mouse_down_pt: Cell::new(None),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);
        view.apply_row_style();
        view
    }

    pub fn set_selected(&self, selected: bool) {
        if self.ivars().selected.get() != selected {
            self.ivars().selected.set(selected);
            self.apply_row_style();
        }
    }

    fn set_hovered(&self, hovered: bool) {
        if self.ivars().hovered.replace(hovered) != hovered {
            self.apply_row_style();
        }
    }

    pub fn hit(&self) -> crate::core::query::HitRef {
        self.ivars().data.hit
    }

    pub fn position(&self) -> usize {
        self.ivars().row_index.get()
    }

    pub fn relocate(&self, idx: usize) {
        if self.ivars().row_index.replace(idx) != idx {
            self.setFrameOrigin(CGPoint::new(
                6.0,
                4.0 + idx as f64 * crate::ui::results::ROW_HEIGHT,
            ));
        }
    }

    pub fn displays(&self, data: &DisplayRowData) -> bool {
        &self.ivars().data == data
    }

    pub fn matches(&self, data: &DisplayRowData) -> bool {
        self.ivars().data.hit == data.hit && self.ivars().data.target == data.target
    }

    fn apply_row_style(&self) {
        let hide = !(self.ivars().selected.get() || self.ivars().hovered.get());
        for v in self.subviews().to_vec() {
            if let Some(button) = v.downcast_ref::<SiftoIconButton>() {
                button.setHidden(hide);
            }
        }
        let Some(layer) = self.layer() else {
            return;
        };
        let dark = is_dark_appearance(self);
        let selected = self.ivars().selected.get();
        let hovered = self.ivars().hovered.get();
        layer.setCornerRadius(7.0);

        if selected {
            layer.setBorderWidth(0.5);
            let bg = NSColor::controlAccentColor().colorWithAlphaComponent(if dark {
                if hovered { 0.20 } else { 0.16 }
            } else if hovered {
                0.12
            } else {
                0.09
            });
            let border = NSColor::controlAccentColor().colorWithAlphaComponent(if dark {
                0.34
            } else {
                0.22
            });
            layer.setBackgroundColor(Some(&bg.CGColor()));
            layer.setBorderColor(Some(&border.CGColor()));
        } else if hovered {
            layer.setBorderWidth(0.0);
            let bg = if dark {
                NSColor::whiteColor().colorWithAlphaComponent(0.045)
            } else {
                NSColor::blackColor().colorWithAlphaComponent(0.030)
            };
            layer.setBackgroundColor(Some(&bg.CGColor()));
        } else {
            layer.setBorderWidth(0.0);
            layer.setBackgroundColor(Some(&NSColor::clearColor().CGColor()));
        }
    }
}

fn build_row_context_menu(online: bool, mtm: MainThreadMarker) -> Retained<NSMenu> {
    let lang = current_lang();
    let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("RowActions"));
    menu.setAutoenablesItems(false);

    let add = |title: &str, action: objc2::runtime::Sel, enabled: bool| {
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(title),
                Some(action),
                &NSString::from_str(""),
            )
        };
        item.setEnabled(enabled);
        menu.addItem(&item);
    };

    let term = detect_preferred_terminal();
    let open_term_title = if lang == crate::core::i18n::Lang::Zh {
        format!("在 {} 中打开目录", term.name)
    } else {
        format!("Open Folder in {}", term.name)
    };

    add(lang.pick("打开文件", "Open"), sel!(siftoCtxOpen:), online);
    add(
        lang.pick("快速预览", "Quick Look"),
        sel!(siftoCtxQuickLook:),
        online,
    );
    add(
        lang.pick("在访达中显示", "Reveal in Finder"),
        sel!(siftoCtxReveal:),
        online,
    );
    add(&open_term_title, sel!(siftoCtxTerminal:), online);
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    add(
        lang.pick("拷贝路径", "Copy Path"),
        sel!(siftoCtxCopyPath:),
        true,
    );
    add(
        lang.pick("拷贝文件", "Copy File"),
        sel!(siftoCtxCopyFile:),
        online,
    );
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    add(
        lang.pick("移到废纸篓", "Move to Trash"),
        sel!(siftoCtxTrash:),
        online,
    );
    menu
}

// AppKit maintains InVisibleRect areas as the view scrolls or changes size.
fn track_hover(view: &NSView, extra: NSTrackingAreaOptions) {
    let options = NSTrackingAreaOptions::MouseEnteredAndExited
        | NSTrackingAreaOptions::ActiveInKeyWindow
        | NSTrackingAreaOptions::InVisibleRect
        | extra;
    let area = unsafe {
        NSTrackingArea::initWithRect_options_owner_userInfo(
            NSTrackingArea::alloc(),
            CGRect::ZERO,
            options,
            Some(view),
            None,
        )
    };
    view.addTrackingArea(&area);
}

// Keep at most one hovered view, even when the same index is remounted.
#[derive(Default)]
pub struct ResultListIvars {
    hovered: RefCell<Option<Retained<SiftoResultRow>>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ResultListIvars]
    pub struct SiftoResultList;

    unsafe impl NSObjectProtocol for SiftoResultList {}

    impl SiftoResultList {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool { true }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: &NSEvent) {
            crate::ui::app::with_active_controller(|ctrl| ctrl.update_result_hover());
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            crate::ui::app::with_active_controller(|ctrl| ctrl.update_result_hover());
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, _event: &NSEvent) {
            crate::ui::app::with_active_controller(|ctrl| ctrl.update_result_hover());
        }
    }
);

impl SiftoResultList {
    pub fn new(frame: CGRect, mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(ResultListIvars::default());
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        track_hover(&view, NSTrackingAreaOptions::MouseMoved);
        view
    }

    pub fn set_hovered_row(&self, row: Option<Retained<SiftoResultRow>>) {
        let unchanged = match (self.ivars().hovered.borrow().as_deref(), row.as_deref()) {
            (Some(a), Some(b)) => std::ptr::eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if unchanged {
            return;
        }
        let previous = self.ivars().hovered.replace(row.clone());
        if let Some(previous) = previous {
            previous.set_hovered(false);
        }
        if let Some(row) = row {
            row.set_hovered(true);
        }
    }
}

// ---------------------------------------------------------------------------
// Hover Sidebar Nav Row (`SiftoNavRow`)
// ---------------------------------------------------------------------------

pub struct NavRowIvars {
    selected: bool,
    hovered: Cell<bool>,
    count: Option<Retained<NSTextField>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = NavRowIvars]
    pub struct SiftoNavRow;

    unsafe impl NSObjectProtocol for SiftoNavRow {}

    impl SiftoNavRow {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(wantsUpdateLayer))]
        fn wants_update_layer(&self) -> bool {
            true
        }

        #[unsafe(method(updateLayer))]
        fn update_layer(&self) {
            self.apply_style();
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn appearance_changed(&self) {
            self.apply_style();
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: &NSEvent) {
            self.set_hovered(true);
            if self.ivars().count.is_some() && !self.ivars().selected {
                crate::ui::app::with_active_controller(|ctrl| ctrl.refresh_scope_counts());
            }
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.set_hovered(false);
            // AppKit may deliver entry to the next area before this exit.
            if self.ivars().count.is_some() && !self.ivars().selected {
                crate::ui::app::with_active_controller(|ctrl| ctrl.refresh_scope_counts());
            }
        }
    }
);

impl SiftoNavRow {
    pub fn new(
        frame: CGRect,
        selected: bool,
        count: Option<Retained<NSTextField>>,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(NavRowIvars {
            selected,
            hovered: Cell::new(false),
            count,
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);
        if let Some(label) = &view.ivars().count {
            view.addSubview(label);
        }
        track_hover(&view, NSTrackingAreaOptions::empty());
        view.apply_style();
        view
    }

    pub fn is_hovered(&self) -> bool {
        self.ivars().hovered.get()
    }

    fn set_hovered(&self, hovered: bool) {
        if self.ivars().hovered.replace(hovered) != hovered {
            self.apply_style();
        }
    }

    pub fn sync_hover(&self, window_point: Option<CGPoint>) {
        self.set_hovered(window_point.is_some_and(|p| {
            point_in_rect(self.convertPoint_fromView(p, None), self.visibleRect())
        }));
    }

    pub fn set_count(&self, total: Option<usize>) {
        if let Some(label) = &self.ivars().count {
            let value = total.map_or_else(|| "…".into(), crate::ui::sidebar::match_text);
            let text = NSString::from_str(&value);
            if label.stringValue() != text {
                label.setStringValue(&text);
            }
        }
    }

    fn apply_style(&self) {
        if let Some(label) = &self.ivars().count {
            label.setHidden(!(self.ivars().selected || self.is_hovered()));
        }
        let Some(layer) = self.layer() else {
            return;
        };
        let dark = is_dark_appearance(self);
        layer.setCornerRadius(8.0);
        layer.setBorderWidth(0.0);
        let bg = if self.ivars().selected {
            if dark {
                NSColor::whiteColor().colorWithAlphaComponent(0.115)
            } else {
                NSColor::blackColor().colorWithAlphaComponent(0.075)
            }
        } else if self.ivars().hovered.get() {
            if dark {
                NSColor::whiteColor().colorWithAlphaComponent(0.055)
            } else {
                NSColor::blackColor().colorWithAlphaComponent(0.04)
            }
        } else {
            NSColor::clearColor()
        };
        layer.setBackgroundColor(Some(&bg.CGColor()));
    }
}

// ---------------------------------------------------------------------------
// Native Typography, Accent Highlight, Sequoia Scope Tabs & Toast
// ---------------------------------------------------------------------------

pub fn make_mono_digit_label(
    text: &str,
    size: f64,
    semibold: bool,
    secondary: bool,
    mtm: MainThreadMarker,
) -> Retained<NSTextField> {
    let lbl = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    let weight = unsafe {
        if semibold {
            objc2_app_kit::NSFontWeightSemibold
        } else {
            objc2_app_kit::NSFontWeightRegular
        }
    };
    let font = NSFont::monospacedDigitSystemFontOfSize_weight(size, weight);
    lbl.setFont(Some(&font));
    lbl.setAlignment(NSTextAlignment::Left);
    let color = if secondary {
        NSColor::secondaryLabelColor()
    } else {
        NSColor::labelColor()
    };
    lbl.setTextColor(Some(&color));
    lbl
}

/// Builds an `NSAttributedString` for a filename with restrained macOS accent color highlighting
/// on matched UTF-8 character ranges (zero neon yellow marker boxes!).
pub fn make_highlighted_filename(
    name: &str,
    ranges: &[(usize, usize)],
    selected: bool,
    muted: bool,
) -> Retained<NSAttributedString> {
    let base_weight = unsafe {
        if selected {
            objc2_app_kit::NSFontWeightSemibold
        } else {
            objc2_app_kit::NSFontWeightMedium
        }
    };
    let base_font = NSFont::systemFontOfSize_weight(13.0, base_weight);
    let base_color = if muted {
        NSColor::secondaryLabelColor()
    } else {
        NSColor::labelColor()
    };

    let base_attrs = unsafe {
        let keys: [&NSString; 2] = [NSFontAttributeName, NSForegroundColorAttributeName];
        let f_obj: &AnyObject = &base_font;
        let c_obj: &AnyObject = &base_color;
        let vals: [&AnyObject; 2] = [f_obj, c_obj];
        NSDictionary::from_slices(&keys, &vals)
    };

    let attr = unsafe {
        NSMutableAttributedString::initWithString_attributes(
            NSMutableAttributedString::alloc(),
            &NSString::from_str(name),
            Some(&base_attrs),
        )
    };

    if !ranges.is_empty() {
        let hi_font =
            NSFont::systemFontOfSize_weight(13.0, unsafe { objc2_app_kit::NSFontWeightSemibold });
        let hi_color = NSColor::controlAccentColor();
        let hi_attrs = unsafe {
            let keys: [&NSString; 2] = [NSFontAttributeName, NSForegroundColorAttributeName];
            let f_obj: &AnyObject = &hi_font;
            let c_obj: &AnyObject = &hi_color;
            let vals: [&AnyObject; 2] = [f_obj, c_obj];
            NSDictionary::from_slices(&keys, &vals)
        };

        for &(byte_start, byte_end) in ranges {
            if byte_start >= byte_end || byte_end > name.len() {
                continue;
            }
            if !name.is_char_boundary(byte_start) || !name.is_char_boundary(byte_end) {
                continue;
            }
            let utf16_start = name[..byte_start].encode_utf16().count();
            let utf16_len = name[byte_start..byte_end].encode_utf16().count();
            if utf16_len > 0 {
                unsafe {
                    attr.addAttributes_range(&hi_attrs, NSRange::new(utf16_start, utf16_len));
                }
            }
        }
    }

    attr.into_super()
}

/// Compact macOS Sequoia segmented control matching `Tido`'s sort/mode switcher.
#[allow(clippy::too_many_arguments)]
pub fn make_apple_scope_tabs(
    items: &[&str],
    selected_idx: usize,
    origin: CGPoint,
    height: f64,
    target: &AnyObject,
    action: objc2::runtime::Sel,
    mtm: MainThreadMarker,
) -> (Retained<MistCardView>, f64) {
    let pad = 2.0;
    let seg_h = (height - pad * 2.0).max(1.0);
    let mut widths: Vec<f64> = Vec::with_capacity(items.len());

    for (idx, text) in items.iter().enumerate() {
        let active = idx == selected_idx;
        let lbl = NSTextField::labelWithString(&NSString::from_str(text), mtm);
        let weight = unsafe {
            if active {
                objc2_app_kit::NSFontWeightSemibold
            } else {
                objc2_app_kit::NSFontWeightMedium
            }
        };
        lbl.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(
            11.5, weight,
        )));
        lbl.sizeToFit();
        widths.push((lbl.frame().size.width + 20.0).ceil().max(48.0));
    }

    let total_w: f64 = widths.iter().sum::<f64>() + pad * 2.0;
    let track = MistCardView::new(
        CGRect::new(origin, CGSize::new(total_w, height)),
        SurfaceStyle::SegmentedTrack,
        false,
        mtm,
    );

    let mut sx = pad;
    for (idx, (text, seg_w)) in items.iter().zip(widths.iter().copied()).enumerate() {
        let active = idx == selected_idx;
        if active {
            let thumb = MistCardView::new(
                CGRect::new(CGPoint::new(sx, pad), CGSize::new(seg_w, seg_h)),
                SurfaceStyle::SegmentedThumb,
                false,
                mtm,
            );
            track.addSubview(&thumb);
        }

        let lbl = NSTextField::labelWithString(&NSString::from_str(text), mtm);
        let weight = unsafe {
            if active {
                objc2_app_kit::NSFontWeightSemibold
            } else {
                objc2_app_kit::NSFontWeightMedium
            }
        };
        lbl.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(
            11.5, weight,
        )));
        lbl.setAlignment(NSTextAlignment::Center);
        lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        let fg = if active {
            NSColor::labelColor()
        } else {
            NSColor::secondaryLabelColor()
        };
        lbl.setTextColor(Some(&fg));
        lbl.setFrame(CGRect::new(
            CGPoint::new(sx + 3.0, pad + ((seg_h - 15.0) * 0.5).floor()),
            CGSize::new((seg_w - 6.0).max(12.0), 15.0),
        ));
        track.addSubview(&lbl);

        let hit = make_transparent_hit_button(
            CGRect::new(CGPoint::new(sx, pad), CGSize::new(seg_w, seg_h)),
            idx as isize,
            mtm,
        );
        unsafe {
            hit.setTitle(&NSString::from_str(text));
            hit.setTarget(Some(target));
            hit.setAction(Some(action));
        }
        track.addSubview(&hit);
        sx += seg_w;
    }

    (track, total_w)
}

thread_local! {
    static SYMBOL_CACHE: RefCell<HashMap<(String, u16, bool), Retained<NSImage>>> =
        RefCell::new(HashMap::new());
}

/// Clears cached SF Symbol `NSImage` templates on window teardown or system memory pressure.
pub fn clear_symbol_cache() {
    SYMBOL_CACHE.with(|c| c.borrow_mut().clear());
}

fn cached_sf_symbol(name: &str, point_size: f64, semibold: bool) -> Option<Retained<NSImage>> {
    let size_key = (point_size * 10.0).round() as u16;
    SYMBOL_CACHE.with(|cell| {
        let mut map = cell.borrow_mut();
        if let Some(img) = map
            .iter()
            .find(|((k, s, b), _)| k == name && *s == size_key && *b == semibold)
            .map(|(_, v)| v.clone())
        {
            return Some(img);
        }
        let img = sf_symbol(name, point_size, semibold)?;
        if map.len() >= 64 {
            map.clear();
        }
        map.insert((name.to_string(), size_key, semibold), img.clone());
        Some(img)
    })
}

pub fn make_symbol_icon_view(
    name: &str,
    frame: CGRect,
    point_size: f64,
    semibold: bool,
    tint: &NSColor,
    mtm: MainThreadMarker,
) -> Retained<NSImageView> {
    let iv = NSImageView::initWithFrame(NSImageView::alloc(mtm), frame);
    iv.setImageScaling(NSImageScaling::ScaleNone);
    if let Some(img) = cached_sf_symbol(name, point_size, semibold) {
        iv.setImage(Some(&img));
    }
    iv.setContentTintColor(Some(tint));
    iv
}

// ---------------------------------------------------------------------------
// Interactive Native SF Symbol Icon Button (`SiftoIconButton`) &
// Zero-Rebuild 3-State Toolbar Refresh Slot (`SiftoToolbarRefreshSlot`)
// ---------------------------------------------------------------------------

pub struct IconButtonIvars {
    icon_view: Retained<NSImageView>,
    active: Cell<bool>,
    hovered: Cell<bool>,
    pressed: Cell<bool>,
    subtle_tint: bool,
    tag: isize,
    action: Sel,
    tracking_area: RefCell<Option<Retained<NSTrackingArea>>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = IconButtonIvars]
    pub struct SiftoIconButton;

    unsafe impl NSObjectProtocol for SiftoIconButton {}

    impl SiftoIconButton {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(wantsUpdateLayer))]
        fn wants_update_layer(&self) -> bool {
            true
        }

        #[unsafe(method(tag))]
        fn tag(&self) -> isize {
            self.ivars().tag
        }

        #[unsafe(method(updateLayer))]
        fn update_layer(&self) {
            self.apply_style();
        }

        #[unsafe(method(viewDidMoveToWindow))]
        fn moved_to_window(&self) {
            if self.window().is_none()
                && let Some(old) = self.ivars().tracking_area.borrow_mut().take()
            {
                self.removeTrackingArea(&old);
            }
            self.apply_style();
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn appearance_changed(&self) {
            self.apply_style();
        }

        #[unsafe(method(updateTrackingAreas))]
        fn update_tracking_areas(&self) {
            let _: () = unsafe { msg_send![super(self), updateTrackingAreas] };
            if let Some(old) = self.ivars().tracking_area.borrow_mut().take() {
                self.removeTrackingArea(&old);
            }
            let opts = NSTrackingAreaOptions::MouseEnteredAndExited
                | NSTrackingAreaOptions::ActiveInKeyWindow
                | NSTrackingAreaOptions::InVisibleRect;
            let owner: &AnyObject = self;
            let area = unsafe {
                NSTrackingArea::initWithRect_options_owner_userInfo(
                    NSTrackingArea::alloc(),
                    self.bounds(),
                    opts,
                    Some(owner),
                    None,
                )
            };
            self.addTrackingArea(&area);
            *self.ivars().tracking_area.borrow_mut() = Some(area);
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: &NSEvent) {
            self.ivars().hovered.set(true);
            self.apply_style();
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.ivars().hovered.set(false);
            self.ivars().pressed.set(false);
            self.apply_style();
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {
            self.ivars().pressed.set(true);
            self.apply_style();
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            let local = self.convertPoint_fromView(event.locationInWindow(), None);
            let inside = point_in_rect(local, self.bounds());
            if self.ivars().pressed.get() != inside {
                self.ivars().pressed.set(inside);
                self.apply_style();
            }
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            let was_pressed = self.ivars().pressed.replace(false);
            let local = self.convertPoint_fromView(event.locationInWindow(), None);
            let inside = point_in_rect(local, self.bounds());
            self.ivars().hovered.set(inside);
            self.apply_style();
            if was_pressed && inside {
                crate::ui::app::dispatch_controller_action(self.ivars().action, self);
            }
        }
    }
);

impl SiftoIconButton {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        frame: CGRect,
        symbol: &str,
        point_size: f64,
        active: bool,
        subtle_tint: bool,
        tooltip: &str,
        tag: isize,
        action: Sel,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let tint = if active {
            NSColor::controlAccentColor()
        } else if subtle_tint {
            NSColor::tertiaryLabelColor()
        } else {
            NSColor::secondaryLabelColor()
        };
        let icon_view = make_symbol_icon_view(
            symbol,
            CGRect::new(CGPoint::ZERO, frame.size),
            point_size,
            active,
            &tint,
            mtm,
        );
        let this = mtm.alloc::<Self>().set_ivars(IconButtonIvars {
            icon_view: icon_view.clone(),
            active: Cell::new(active),
            hovered: Cell::new(false),
            pressed: Cell::new(false),
            subtle_tint,
            tag,
            action,
            tracking_area: RefCell::new(None),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);
        view.setToolTip(Some(&NSString::from_str(tooltip)));
        view.addSubview(&icon_view);
        view.apply_style();
        view
    }

    fn apply_style(&self) {
        let Some(layer) = self.layer() else {
            return;
        };
        let dark = is_dark_appearance(self);
        let active = self.ivars().active.get();
        let hovered = self.ivars().hovered.get();
        let pressed = self.ivars().pressed.get();
        layer.setCornerRadius(7.0);
        layer.setBorderWidth(0.0);

        let bg = if active {
            NSColor::controlAccentColor().colorWithAlphaComponent(if pressed {
                if dark { 0.30 } else { 0.24 }
            } else if hovered {
                if dark { 0.24 } else { 0.18 }
            } else if dark {
                0.18
            } else {
                0.13
            })
        } else if pressed {
            if dark {
                NSColor::whiteColor().colorWithAlphaComponent(0.16)
            } else {
                NSColor::blackColor().colorWithAlphaComponent(0.12)
            }
        } else if hovered {
            if dark {
                NSColor::whiteColor().colorWithAlphaComponent(0.085)
            } else {
                NSColor::blackColor().colorWithAlphaComponent(0.06)
            }
        } else {
            NSColor::clearColor()
        };
        layer.setBackgroundColor(Some(&bg.CGColor()));

        let tint = if active {
            NSColor::controlAccentColor()
        } else if hovered || pressed {
            NSColor::labelColor()
        } else if self.ivars().subtle_tint {
            NSColor::tertiaryLabelColor()
        } else {
            NSColor::secondaryLabelColor()
        };
        self.ivars().icon_view.setContentTintColor(Some(&tint));
        self.ivars()
            .icon_view
            .setAlphaValue(if pressed { 0.62 } else { 1.0 });
    }
}

fn point_in_rect(pt: CGPoint, rect: CGRect) -> bool {
    pt.x >= rect.origin.x
        && pt.x <= rect.origin.x + rect.size.width
        && pt.y >= rect.origin.y
        && pt.y <= rect.origin.y + rect.size.height
}

pub struct ToolbarRefreshSlotIvars {
    idle_btn: Retained<SiftoIconButton>,
    loading_bg: Retained<MistCardView>,
    spinner: Retained<NSProgressIndicator>,
    confirmed_bg: Retained<MistCardView>,
    confirmed_icon: Retained<NSImageView>,
    spinner_running: Cell<bool>,
    action: Sel,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ToolbarRefreshSlotIvars]
    pub struct SiftoToolbarRefreshSlot;

    unsafe impl NSObjectProtocol for SiftoToolbarRefreshSlot {}

    impl SiftoToolbarRefreshSlot {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(viewDidMoveToWindow))]
        fn moved_to_window(&self) {
            if self.window().is_none() && self.ivars().spinner_running.get() {
                unsafe { self.ivars().spinner.stopAnimation(None) };
                self.ivars().spinner_running.set(false);
            }
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {
            // Clicking while spinning still notifies the controller so the user gets immediate
            // acknowledgment ("正在重建索引中，请稍候…") instead of a silent dead click.
            if self.ivars().idle_btn.isHidden() {
                crate::ui::app::dispatch_controller_action(self.ivars().action, self);
            }
        }
    }
);

impl SiftoToolbarRefreshSlot {
    pub fn new(
        frame: CGRect,
        tooltip: &str,
        initial_state: &InlineFeedbackState,
        action: Sel,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let local = CGRect::new(CGPoint::ZERO, frame.size);
        let idle_btn = SiftoIconButton::new(
            local,
            "arrow.clockwise",
            14.5,
            false,
            false,
            tooltip,
            0,
            action,
            mtm,
        );
        let loading_bg = MistCardView::new(
            local,
            SurfaceStyle::Pill {
                r: 0.0,
                g: 0.478,
                b: 1.0,
                alpha: 0.13,
            },
            false,
            mtm,
        );
        loading_bg.setHidden(true);
        let spinner = make_native_spinner(local, NSControlSize::Small, false, mtm);
        let confirmed_bg = MistCardView::new(
            local,
            SurfaceStyle::Pill {
                r: 0.16,
                g: 0.72,
                b: 0.36,
                alpha: 0.15,
            },
            false,
            mtm,
        );
        confirmed_bg.setHidden(true);
        let confirmed_icon = make_confirmed_check_icon(local, 15.5, mtm);
        confirmed_icon.setHidden(true);

        let this = mtm.alloc::<Self>().set_ivars(ToolbarRefreshSlotIvars {
            idle_btn: idle_btn.clone(),
            loading_bg: loading_bg.clone(),
            spinner: spinner.clone(),
            confirmed_bg: confirmed_bg.clone(),
            confirmed_icon: confirmed_icon.clone(),
            spinner_running: Cell::new(false),
            action,
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setToolTip(Some(&NSString::from_str(tooltip)));
        view.addSubview(&idle_btn);
        view.addSubview(&loading_bg);
        view.addSubview(&spinner);
        view.addSubview(&confirmed_bg);
        view.addSubview(&confirmed_icon);
        view.apply_state(initial_state);
        view
    }

    pub fn apply_state(&self, state: &InlineFeedbackState) {
        let iv = self.ivars();
        match state {
            InlineFeedbackState::Idle => {
                iv.idle_btn.setHidden(false);
                iv.loading_bg.setHidden(true);
                iv.confirmed_bg.setHidden(true);
                iv.confirmed_icon.setHidden(true);
                if iv.spinner_running.get() {
                    unsafe { iv.spinner.stopAnimation(None) };
                    iv.spinner_running.set(false);
                }
            }
            InlineFeedbackState::Loading => {
                iv.idle_btn.setHidden(true);
                iv.loading_bg.setHidden(false);
                iv.confirmed_bg.setHidden(true);
                iv.confirmed_icon.setHidden(true);
                if !iv.spinner_running.get() {
                    unsafe { iv.spinner.startAnimation(None) };
                    iv.spinner_running.set(true);
                }
            }
            InlineFeedbackState::Confirmed { .. } => {
                iv.idle_btn.setHidden(true);
                iv.loading_bg.setHidden(true);
                iv.confirmed_bg.setHidden(false);
                iv.confirmed_icon.setHidden(false);
                if iv.spinner_running.get() {
                    unsafe { iv.spinner.stopAnimation(None) };
                    iv.spinner_running.set(false);
                }
            }
        }
    }

    pub fn stop_animation_if_running(&self) {
        if self.ivars().spinner_running.get() {
            unsafe { self.ivars().spinner.stopAnimation(None) };
            self.ivars().spinner_running.set(false);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn make_toolbar_icon_button(
    frame: CGRect,
    symbol: &str,
    active: bool,
    tooltip: &str,
    tag: isize,
    action: objc2::runtime::Sel,
    mtm: MainThreadMarker,
) -> Retained<SiftoIconButton> {
    SiftoIconButton::new(
        frame, symbol, 14.5, active, false, tooltip, tag, action, mtm,
    )
}

pub fn make_floating_toast(
    text: &str,
    tone: ToastTone,
    pane_width: f64,
    bottom_y: f64,
    mtm: MainThreadMarker,
) -> Retained<MistCardView> {
    let lbl = make_label(text, 12.0, true, false, mtm);
    lbl.sizeToFit();
    let tw = lbl.frame().size.width.min((pane_width - 96.0).max(100.0));
    let toast_w = (tw + 48.0).clamp(160.0, (pane_width - 40.0).max(160.0));
    let toast_h = 36.0;
    let x = ((pane_width - toast_w) * 0.5).max(20.0);

    let toast = MistCardView::new(
        CGRect::new(CGPoint::new(x, bottom_y), CGSize::new(toast_w, toast_h)),
        SurfaceStyle::Toast(tone),
        false,
        mtm,
    );

    let (sym, tint) = match tone {
        ToastTone::Success => ("checkmark.circle.fill", NSColor::systemGreenColor()),
        ToastTone::Info => ("info.circle.fill", NSColor::controlAccentColor()),
        ToastTone::Warning => (
            "exclamationmark.triangle.fill",
            NSColor::systemOrangeColor(),
        ),
    };
    let iv = make_symbol_icon_view(
        sym,
        CGRect::new(CGPoint::new(10.0, 7.0), CGSize::new(22.0, 22.0)),
        14.0,
        true,
        &tint,
        mtm,
    );
    toast.addSubview(&iv);

    lbl.setFrame(CGRect::new(
        CGPoint::new(35.0, 9.5),
        CGSize::new(toast_w - 48.0, 17.0),
    ));
    toast.addSubview(&lbl);
    toast
}

pub fn ns_image_from_cgimage(
    cg: &objc2_core_graphics::CGImage,
    pt_size: CGSize,
) -> Retained<NSImage> {
    NSImage::initWithCGImage_size(NSImage::alloc(), cg, pt_size)
}
