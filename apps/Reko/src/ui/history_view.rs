use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{
    AnyThread, DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel,
};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBorderType, NSButton, NSColor, NSControl,
    NSControlTextEditingDelegate, NSDragOperation, NSDraggingItem, NSDraggingSession,
    NSDraggingSource, NSEvent, NSEventModifierFlags, NSFocusRingType, NSFont, NSFontWeightMedium,
    NSFontWeightRegular, NSFontWeightSemibold, NSImage, NSImageScaling, NSImageView, NSMenu,
    NSMenuItem, NSPasteboardItem, NSPasteboardTypeString, NSScrollView, NSScrollerStyle,
    NSTextAlignment, NSTextField, NSTextFieldDelegate, NSTextView, NSTrackingArea,
    NSTrackingAreaOptions, NSView,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSNotification, NSObject, NSObjectProtocol, NSString, NSURL};

use crate::core::actions::TextQuickAction;
use crate::core::blob_store::BlobStore;
use crate::core::db::{HistoryDb, HistoryRow, now_unix_secs};
use crate::core::i18n::Lang;
use crate::core::model::{
    ClipItem, ClipKind, FilterTab, LayoutMode, OcrStatus, Pinboard, ThemeMode, extract_url_host,
    format_byte_size, truncate_chars,
};
use crate::platform::pasteboard::{icon_for_bundle_id, icon_for_file_path};
use crate::ui::glass::{
    FlippedView, GlassStyle, create_backdrop_view, make_label, make_multiline_label,
    make_pill_button, ns_color_from_hex, ns_color_from_parsed, set_button_title_color,
    set_glass_content_view, set_view_bg, set_view_border, sf_symbol, update_backdrop_mask,
};
use crate::ui::panel::PanelKeyCommand;
use crate::ui::theme::ThemePalette;
use std::sync::Arc;

/// High-level actions emitted by `HistoryPanelView` to `RekoAppDelegate`.
#[derive(Debug, Clone)]
pub enum HistoryAction {
    SearchChanged(String),
    FilterChanged(FilterTab),
    ActivateItem {
        id: i64,
        shift_pressed: bool,
        copy_only: bool,
    },
    TogglePinItem(i64),
    DeleteItem(i64),
    PromptNote(i64),
    SaveEditedText {
        id: i64,
        new_text: String,
        and_paste: bool,
    },
    PromptEditDialog(i64),
    ApplyQuickAction {
        id: i64,
        action: TextQuickAction,
    },
    CopyOcrText(i64),
    SaveImageAs(i64),
    OpenUrl(i64),
    BodyUnavailable,
    RevealInFinder(String),
    AddToPasteStack(i64),
    IgnoreSourceApp {
        bundle_id: String,
        app_name: String,
    },
    ToggleItemPinboard {
        item_id: i64,
        pinboard_id: i64,
        currently_member: bool,
    },
    PromptCreatePinboard,
    CycleLayoutMode,
    ShowSplitPreview,
    TogglePasteStackMode,
    TogglePinWindow,
    OpenSettings,
    OpenAccessibilityFix,
    ClosePanel,
}

type ActionCallback = Rc<dyn Fn(HistoryAction)>;
type SelectCb = Rc<dyn Fn(usize)>;
type ActivateCb = Rc<dyn Fn(i64, bool)>;
type MenuCb = Rc<dyn Fn(i64) -> Option<Retained<NSMenu>>>;
type TextChangeCb = Box<dyn Fn(String)>;
type KeyCmdCb = Box<dyn Fn(PanelKeyCommand) -> bool>;
type FireTagCb = Box<dyn Fn(usize)>;

// ---------------------------------------------------------------------------
// Draggable, Hover-Tinted, Single-Select / Double-Click-Paste Card View
// ---------------------------------------------------------------------------

pub struct ClipCardIvars {
    item_id: Cell<i64>,
    item_index: Cell<usize>,
    drag_text: Option<String>,
    drag_db: Option<(Arc<HistoryDb>, String)>,
    drag_file_paths: Vec<String>,
    mouse_down_point: Cell<Option<CGPoint>>,
    did_drag: Cell<bool>,
    is_selected: Cell<bool>,
    is_hovered: Cell<bool>,
    palette: Cell<ThemePalette>,
    on_select: RefCell<Option<SelectCb>>,
    on_activate: RefCell<Option<ActivateCb>>,
    on_menu: RefCell<Option<MenuCb>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ClipCardIvars]
    pub struct ClipCardView;

    unsafe impl NSObjectProtocol for ClipCardView {}

    unsafe impl NSDraggingSource for ClipCardView {
        #[unsafe(method(draggingSession:sourceOperationMaskForDraggingContext:))]
        fn dragging_session_source_op_mask(
            &self,
            _session: &NSDraggingSession,
            _context: objc2_app_kit::NSDraggingContext,
        ) -> NSDragOperation {
            NSDragOperation::Copy
        }
    }

    impl ClipCardView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: &NSEvent) {
            self.ivars().is_hovered.set(true);
            self.refresh_surface();
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.ivars().is_hovered.set(false);
            self.refresh_surface();
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            self.ivars().mouse_down_point.set(Some(event.locationInWindow()));
            self.ivars().did_drag.set(false);
            // Single click always selects cleanly without dismissing the panel!
            if let Some(ref cb) = *self.ivars().on_select.borrow() {
                cb(self.ivars().item_index.get());
            }
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            if self.ivars().did_drag.get() {
                return;
            }
            let Some(start) = self.ivars().mouse_down_point.get() else {
                return;
            };
            let cur = event.locationInWindow();
            let dist = ((cur.x - start.x).powi(2) + (cur.y - start.y).powi(2)).sqrt();
            if dist < 5.0 {
                return;
            }
            self.ivars().did_drag.set(true);
            self.start_drag_session(event);
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            let was_drag = self.ivars().did_drag.get();
            self.ivars().mouse_down_point.set(None);
            self.ivars().did_drag.set(false);
            if was_drag {
                return;
            }
            // Double-click activates (pastes/copies); single-click keeps preview open for inspection.
            if event.clickCount() == 2 {
                let shift = event
                    .modifierFlags()
                    .contains(NSEventModifierFlags::Shift);
                if let Some(ref cb) = *self.ivars().on_activate.borrow() {
                    cb(self.ivars().item_id.get(), shift);
                }
            }
        }

        #[unsafe(method_id(menuForEvent:))]
        fn menu_for_event(&self, _event: &NSEvent) -> Option<Retained<NSMenu>> {
            if let Some(ref cb) = *self.ivars().on_select.borrow() {
                cb(self.ivars().item_index.get());
            }
            let cb_ref = self.ivars().on_menu.borrow();
            cb_ref.as_ref().and_then(|cb| cb(self.ivars().item_id.get()))
        }
    }
);

impl ClipCardView {
    #[allow(clippy::too_many_arguments)]
    fn new(
        frame: CGRect,
        item_id: i64,
        item_index: usize,
        drag_text: Option<String>,
        drag_db: Option<(Arc<HistoryDb>, String)>,
        drag_file_paths: Vec<String>,
        selected: bool,
        palette: ThemePalette,
        on_select: SelectCb,
        on_activate: ActivateCb,
        on_menu: MenuCb,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(ClipCardIvars {
            item_id: Cell::new(item_id),
            item_index: Cell::new(item_index),
            drag_text,
            drag_db,
            drag_file_paths,
            mouse_down_point: Cell::new(None),
            did_drag: Cell::new(false),
            is_selected: Cell::new(selected),
            is_hovered: Cell::new(false),
            palette: Cell::new(palette),
            on_select: RefCell::new(Some(on_select)),
            on_activate: RefCell::new(Some(on_activate)),
            on_menu: RefCell::new(Some(on_menu)),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);
        view.refresh_surface();

        let tracking_opts = NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::ActiveAlways
            | NSTrackingAreaOptions::InVisibleRect;
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                CGRect::new(CGPoint::new(0.0, 0.0), frame.size),
                tracking_opts,
                Some(&view),
                None,
            )
        };
        view.addTrackingArea(&area);
        view
    }

    fn set_selected(&self, selected: bool) {
        self.ivars().is_selected.set(selected);
        self.refresh_surface();
    }

    fn refresh_surface(&self) {
        let p = self.ivars().palette.get();
        if self.ivars().is_selected.get() {
            set_view_bg(
                self,
                p.surface_selected.0,
                p.surface_selected.1,
                p.surface_selected.2,
                p.surface_selected.3,
                10.0,
            );
            set_view_border(
                self,
                p.surface_selected_border.0,
                p.surface_selected_border.1,
                p.surface_selected_border.2,
                p.surface_selected_border.3,
                1.0,
            );
        } else if self.ivars().is_hovered.get() {
            set_view_bg(
                self,
                p.surface_hover.0,
                p.surface_hover.1,
                p.surface_hover.2,
                p.surface_hover.3,
                10.0,
            );
            set_view_border(
                self,
                p.surface_card_border.0,
                p.surface_card_border.1,
                p.surface_card_border.2,
                p.surface_card_border.3,
                0.5,
            );
        } else {
            set_view_bg(
                self,
                p.surface_card.0,
                p.surface_card.1,
                p.surface_card.2,
                p.surface_card.3,
                10.0,
            );
            set_view_border(
                self,
                p.surface_card_border.0,
                p.surface_card_border.1,
                p.surface_card_border.2,
                p.surface_card_border.3,
                0.5,
            );
        }
    }

    fn drag_items(&self) -> Vec<Retained<NSPasteboardItem>> {
        let mut items = Vec::new();
        for path in &self.ivars().drag_file_paths {
            let item = NSPasteboardItem::new();
            let url = NSURL::fileURLWithPath(&NSString::from_str(path));
            let Some(absolute) = url.absoluteString() else {
                return Vec::new();
            };
            if !item.setString_forType(&absolute, &NSString::from_str("public.file-url")) {
                return Vec::new();
            }
            items.push(item);
        }
        // A text-only drop target can still request the full text or newline-separated paths.
        let full;
        let text = if let Some((db, hash)) = &self.ivars().drag_db {
            let Ok(Some(row)) = db.get_item(self.ivars().item_id.get()) else {
                return Vec::new();
            };
            if row.content_hash != *hash {
                return Vec::new();
            }
            full = Some(if row.kind == ClipKind::Image {
                row.ocr_text
            } else {
                row.plain_text
            });
            &full
        } else {
            &self.ivars().drag_text
        };
        if let Some(text) = text.as_deref().filter(|text| !text.is_empty()) {
            if items.is_empty() {
                items.push(NSPasteboardItem::new());
            }
            if !items[0]
                .setString_forType(&NSString::from_str(text), unsafe { NSPasteboardTypeString })
            {
                return Vec::new();
            }
        }
        items
    }

    fn start_drag_session(&self, event: &NSEvent) {
        let items = self.drag_items();
        if items.is_empty() {
            return;
        }
        let symbol = if self.ivars().drag_file_paths.is_empty() {
            "text.alignleft"
        } else {
            "doc.on.doc"
        };
        let preview = sf_symbol(symbol, 28.0);
        let origin = self.convertPoint_fromView(event.locationInWindow(), None);
        let frame = CGRect::new(origin, CGSize::new(32.0, 32.0));
        let dragging: Vec<_> = items
            .iter()
            .map(|item| {
                let drag = NSDraggingItem::initWithPasteboardWriter(
                    NSDraggingItem::alloc(),
                    ProtocolObject::from_ref(&**item),
                );
                unsafe {
                    drag.setDraggingFrame_contents(
                        frame,
                        preview.as_deref().map(|img| img.as_ref()),
                    );
                }
                drag
            })
            .collect();
        let arr = NSArray::from_retained_slice(&dragging);
        let _ = self.beginDraggingSessionWithItems_event_source(
            &arr,
            event,
            ProtocolObject::from_ref(self),
        );
    }
}

// ---------------------------------------------------------------------------
// Search Field Delegate
// ---------------------------------------------------------------------------

pub struct SearchDelegateIvars {
    on_text_change: RefCell<Option<TextChangeCb>>,
    on_key_cmd: RefCell<Option<KeyCmdCb>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SearchDelegateIvars]
    pub struct SearchFieldDelegate;

    unsafe impl NSObjectProtocol for SearchFieldDelegate {}

    unsafe impl NSControlTextEditingDelegate for SearchFieldDelegate {
        #[unsafe(method(controlTextDidChange:))]
        fn control_text_did_change(&self, notification: &NSNotification) {
            if let Some(obj) = notification.object() {
                let val: Retained<NSString> = unsafe { msg_send![&*obj, stringValue] };
                if let Some(ref cb) = *self.ivars().on_text_change.borrow() {
                    cb(val.to_string());
                }
            }
        }

        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn control_text_view_do_command(
            &self,
            _control: &NSControl,
            _text_view: &NSTextView,
            command_selector: objc2::runtime::Sel,
        ) -> bool {
            let cmd = if command_selector == sel!(moveUp:) {
                Some(PanelKeyCommand::MoveUp)
            } else if command_selector == sel!(moveDown:) {
                Some(PanelKeyCommand::MoveDown)
            } else if command_selector == sel!(insertNewline:) {
                let shift = objc2_app_kit::NSEvent::modifierFlags_class()
                    .contains(NSEventModifierFlags::Shift);
                Some(PanelKeyCommand::Confirm { shift })
            } else if command_selector == sel!(cancelOperation:) {
                Some(PanelKeyCommand::Escape)
            } else {
                None
            };
            if let Some(c) = cmd {
                if let Some(ref cb) = *self.ivars().on_key_cmd.borrow() {
                    cb(c)
                } else {
                    false
                }
            } else {
                false
            }
        }
    }

    unsafe impl NSTextFieldDelegate for SearchFieldDelegate {}
);

// ---------------------------------------------------------------------------
// Unified Action Target
// ---------------------------------------------------------------------------

#[derive(Clone)]
enum TargetPayload {
    Action(HistoryAction),
    ClearSearch,
    Expand,
    EnterInlineEdit,
    SaveInlineEdit { and_paste: bool },
    CancelInlineEdit,
}

#[derive(Clone, Copy)]
enum ButtonRegion {
    Chrome,
    Filters,
    Preview,
}

#[derive(Default)]
struct ButtonBindings([Vec<TargetPayload>; 3]);

impl ButtonBindings {
    fn clear(&mut self, region: ButtonRegion) {
        self.0[region as usize].clear();
    }

    fn bind(&mut self, region: ButtonRegion, payload: TargetPayload) -> isize {
        let table = &mut self.0[region as usize];
        let tag = table.len() * 3 + region as usize;
        table.push(payload);
        tag as isize
    }

    fn get(&self, tag: usize) -> Option<&TargetPayload> {
        self.0[tag % 3].get(tag / 3)
    }
}

pub struct UiActionTargetIvars {
    on_fire: RefCell<Option<FireTagCb>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = UiActionTargetIvars]
    pub struct UiActionTarget;

    unsafe impl NSObjectProtocol for UiActionTarget {}

    impl UiActionTarget {
        #[unsafe(method(onTagAction:))]
        fn on_tag_action(&self, sender: &AnyObject) {
            let tag: isize = unsafe { msg_send![sender, tag] };
            if tag >= 0
                && let Some(ref cb) = *self.ivars().on_fire.borrow() {
                    cb(tag as usize);
                }
        }
    }
);

// ---------------------------------------------------------------------------
// Main Dual-Layout History Panel View
// ---------------------------------------------------------------------------

#[derive(Default)]
pub(super) struct Resume {
    selection: Option<i64>,
    edit: Option<(HistoryRow, String)>,
    origin: CGPoint,
}

pub struct HistoryPanelView {
    backdrop: Retained<NSView>,
    root: Retained<FlippedView>,
    search_capsule: Retained<FlippedView>,
    search_icon: Retained<NSImageView>,
    search_field: Retained<NSTextField>,
    search_clear_btn: Retained<NSButton>,
    _search_delegate: Retained<SearchFieldDelegate>,
    layout_btn: Retained<NSButton>,
    stack_btn: Retained<NSButton>,
    pin_win_btn: Retained<NSButton>,
    settings_btn: Retained<NSButton>,
    filter_scroll: Retained<NSScrollView>,
    filter_doc: Retained<FlippedView>,
    top_hairline: Retained<FlippedView>,
    bottom_hairline: Retained<FlippedView>,
    list_scroll: Retained<rows::HistoryScroll>,
    list_doc: Retained<FlippedView>,
    preview_pane: Retained<FlippedView>,
    footer_bar: Retained<FlippedView>,
    footer_hint_lbl: Retained<NSTextField>,
    footer_tcc_btn: Retained<NSButton>,
    action_target: Retained<UiActionTarget>,
    dispatch_table: RefCell<ButtonBindings>,
    menu_table: Rc<RefCell<Vec<HistoryAction>>>,
    menu_target: Retained<UiActionTarget>,

    // Live state
    blobs: BlobStore,
    lang: Cell<Lang>,
    theme_mode: Cell<ThemeMode>,
    layout_mode: Cell<LayoutMode>,
    active_filter: Cell<FilterTab>,
    db: Arc<HistoryDb>,
    items: RefCell<Vec<HistoryRow>>,
    expanded: RefCell<Option<ClipItem>>,
    preview_epoch: Cell<u64>,
    reader: RefCell<Option<TextPane>>,
    pinboards: RefCell<Vec<Pinboard>>,
    selected_idx: Cell<usize>,
    card_views: RefCell<BTreeMap<usize, Retained<ClipCardView>>>,
    rendering: Cell<bool>,
    resume_scroll: Cell<Option<CGPoint>>,
    resume_selection: Cell<Option<i64>>,
    needs_preview: Cell<bool>,
    edit_mode: Cell<bool>,
    draft: RefCell<Option<String>>,
    inline_text_view: RefCell<Option<Retained<NSTextView>>>,
    pin_window_active: Cell<bool>,
    paste_stack_count: Cell<usize>,
    paste_stack_active: Cell<bool>,
    plain_text_default: Cell<bool>,
    auto_paste_enabled: Cell<bool>,
    tcc_trusted: Cell<bool>,
    preview_loader: Rc<images::PreviewLoader>,
    on_action: ActionCallback,
}

mod chrome;
mod images;
mod menu;
mod preview;
mod rows;

impl HistoryPanelView {
    pub fn new(
        frame: CGRect,
        blobs: BlobStore,
        db: Arc<HistoryDb>,
        initial_lang: Lang,
        initial_theme: ThemeMode,
        on_action: ActionCallback,
        mtm: MainThreadMarker,
    ) -> Rc<Self> {
        let local = CGRect::new(CGPoint::new(0.0, 0.0), frame.size);
        let backdrop = create_backdrop_view(local, 18.0, GlassStyle::Regular, mtm);
        let root = FlippedView::new(local, mtm);
        root.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        let pal = ThemePalette::resolve(initial_theme, mtm);
        set_view_border(
            &root,
            pal.window_border.0,
            pal.window_border.1,
            pal.window_border.2,
            pal.window_border.3,
            1.0,
        );
        if let Some(layer) = root.layer() {
            layer.setCornerRadius(18.0);
        }
        set_glass_content_view(&backdrop, &root);

        let dispatch_table = RefCell::new(ButtonBindings::default());
        let menu_table: Rc<RefCell<Vec<HistoryAction>>> = Rc::new(RefCell::new(Vec::new()));

        let menu_target_alloc = mtm
            .alloc::<UiActionTarget>()
            .set_ivars(UiActionTargetIvars {
                on_fire: RefCell::new(None),
            });
        let menu_target: Retained<UiActionTarget> =
            unsafe { msg_send![super(menu_target_alloc), init] };
        {
            let mt = menu_table.clone();
            let act_cb = on_action.clone();
            *menu_target.ivars().on_fire.borrow_mut() = Some(Box::new(move |idx: usize| {
                let maybe = mt.borrow().get(idx).cloned();
                if let Some(a) = maybe {
                    act_cb(a);
                }
            }));
        }

        let action_target_alloc = mtm
            .alloc::<UiActionTarget>()
            .set_ivars(UiActionTargetIvars {
                on_fire: RefCell::new(None),
            });
        let action_target: Retained<UiActionTarget> =
            unsafe { msg_send![super(action_target_alloc), init] };

        let search_del_alloc = mtm
            .alloc::<SearchFieldDelegate>()
            .set_ivars(SearchDelegateIvars {
                on_text_change: RefCell::new(None),
                on_key_cmd: RefCell::new(None),
            });
        let search_delegate: Retained<SearchFieldDelegate> =
            unsafe { msg_send![super(search_del_alloc), init] };

        // Sleek borderless search capsule (no harsh thick blue focus ring)
        let search_capsule = FlippedView::new(
            CGRect::new(CGPoint::new(14.0, 12.0), CGSize::new(360.0, 32.0)),
            mtm,
        );
        let search_icon = NSImageView::initWithFrame(
            mtm.alloc::<NSImageView>(),
            CGRect::new(CGPoint::new(10.0, 8.0), CGSize::new(15.0, 15.0)),
        );
        search_icon.setImageScaling(NSImageScaling::ScaleProportionallyDown);
        if let Some(img) = sf_symbol("magnifyingglass", 13.0) {
            img.setTemplate(true);
            search_icon.setImage(Some(&img));
        }
        search_capsule.addSubview(&search_icon);

        let search_field = NSTextField::initWithFrame(
            mtm.alloc::<NSTextField>(),
            CGRect::new(CGPoint::new(30.0, 6.0), CGSize::new(300.0, 20.0)),
        );
        search_field.setBezeled(false);
        search_field.setDrawsBackground(false);
        search_field.setEditable(true);
        search_field.setSelectable(true);
        search_field.setFocusRingType(NSFocusRingType::None);
        search_field.setUsesSingleLineMode(true);
        search_field.setFont(Some(&NSFont::systemFontOfSize_weight(13.5, unsafe {
            NSFontWeightRegular
        })));
        unsafe {
            search_field.setDelegate(Some(ProtocolObject::from_ref(&*search_delegate)));
        }
        search_capsule.addSubview(&search_field);

        let search_clear_btn = make_pill_button(
            "×",
            CGRect::new(CGPoint::new(334.0, 6.0), CGSize::new(20.0, 20.0)),
            pal.surface_pill,
            &ThemePalette::color(pal.text_secondary),
            12.0,
            unsafe { NSFontWeightSemibold },
            10.0,
            mtm,
        );
        search_clear_btn.setHidden(true);
        search_capsule.addSubview(&search_clear_btn);
        root.addSubview(&search_capsule);

        let layout_btn = make_pill_button(
            "双栏",
            CGRect::new(CGPoint::new(0.0, 14.0), CGSize::new(58.0, 28.0)),
            pal.surface_pill,
            &ThemePalette::color(pal.text_primary),
            11.5,
            unsafe { NSFontWeightMedium },
            8.0,
            mtm,
        );
        let stack_btn = make_pill_button(
            "队列",
            CGRect::new(CGPoint::new(0.0, 14.0), CGSize::new(62.0, 28.0)),
            pal.surface_pill,
            &ThemePalette::color(pal.text_primary),
            11.5,
            unsafe { NSFontWeightMedium },
            8.0,
            mtm,
        );
        let pin_win_btn = make_pill_button(
            "钉住",
            CGRect::new(CGPoint::new(0.0, 14.0), CGSize::new(52.0, 28.0)),
            pal.surface_pill,
            &ThemePalette::color(pal.text_primary),
            11.5,
            unsafe { NSFontWeightMedium },
            8.0,
            mtm,
        );
        let settings_btn = make_pill_button(
            "⚙ 设置",
            CGRect::new(CGPoint::new(0.0, 14.0), CGSize::new(66.0, 28.0)),
            pal.accent_soft_bg,
            &ThemePalette::color(pal.accent_text),
            11.5,
            unsafe { NSFontWeightSemibold },
            8.0,
            mtm,
        );
        root.addSubview(&layout_btn);
        root.addSubview(&stack_btn);
        root.addSubview(&pin_win_btn);
        root.addSubview(&settings_btn);

        // Filter & Pinboards bar
        let filter_scroll = NSScrollView::initWithFrame(
            mtm.alloc::<NSScrollView>(),
            CGRect::new(
                CGPoint::new(14.0, 50.0),
                CGSize::new(frame.size.width - 28.0, 30.0),
            ),
        );
        filter_scroll.setDrawsBackground(false);
        filter_scroll.setBorderType(NSBorderType::NoBorder);
        filter_scroll.setHasHorizontalScroller(false);
        filter_scroll.setHasVerticalScroller(false);
        let filter_doc = FlippedView::new(
            CGRect::new(CGPoint::ZERO, CGSize::new(frame.size.width - 28.0, 30.0)),
            mtm,
        );
        filter_scroll.setDocumentView(Some(&filter_doc));
        root.addSubview(&filter_scroll);

        let top_hairline = FlippedView::new(
            CGRect::new(
                CGPoint::new(14.0, 82.0),
                CGSize::new(frame.size.width - 28.0, 0.5),
            ),
            mtm,
        );
        root.addSubview(&top_hairline);

        let list_scroll = rows::HistoryScroll::new(
            CGRect::new(CGPoint::new(14.0, 90.0), CGSize::new(356.0, 412.0)),
            mtm,
        );
        list_scroll.setDrawsBackground(false);
        list_scroll.setBorderType(NSBorderType::NoBorder);
        list_scroll.setHasVerticalScroller(true);
        list_scroll.setHasHorizontalScroller(false);
        list_scroll.setScrollerStyle(NSScrollerStyle::Overlay);
        let list_doc = FlippedView::new(CGRect::new(CGPoint::ZERO, CGSize::new(356.0, 412.0)), mtm);
        list_scroll.setDocumentView(Some(&list_doc));
        root.addSubview(&list_scroll);

        let preview_pane = FlippedView::new(
            CGRect::new(CGPoint::new(382.0, 90.0), CGSize::new(424.0, 412.0)),
            mtm,
        );
        root.addSubview(&preview_pane);

        let bottom_hairline = FlippedView::new(
            CGRect::new(
                CGPoint::new(14.0, frame.size.height - 36.0),
                CGSize::new(frame.size.width - 28.0, 0.5),
            ),
            mtm,
        );
        root.addSubview(&bottom_hairline);

        let footer_bar = FlippedView::new(
            CGRect::new(
                CGPoint::new(14.0, frame.size.height - 32.0),
                CGSize::new(frame.size.width - 28.0, 26.0),
            ),
            mtm,
        );
        let footer_hint_lbl = make_label(
            "",
            CGRect::new(CGPoint::new(2.0, 4.0), CGSize::new(500.0, 18.0)),
            11.0,
            unsafe { NSFontWeightRegular },
            &ThemePalette::color(pal.text_tertiary),
            mtm,
        );
        footer_bar.addSubview(&footer_hint_lbl);

        let footer_tcc_btn = make_pill_button(
            "",
            CGRect::new(CGPoint::new(540.0, 2.0), CGSize::new(210.0, 22.0)),
            pal.surface_pill,
            &ThemePalette::color(pal.accent_text),
            10.5,
            unsafe { NSFontWeightMedium },
            6.0,
            mtm,
        );
        footer_bar.addSubview(&footer_tcc_btn);
        root.addSubview(&footer_bar);

        let view_rc = Rc::new(Self {
            backdrop,
            root,
            search_capsule,
            search_icon,
            search_field,
            search_clear_btn,
            _search_delegate: search_delegate,
            layout_btn,
            stack_btn,
            pin_win_btn,
            settings_btn,
            filter_scroll,
            filter_doc,
            top_hairline,
            bottom_hairline,
            list_scroll,
            list_doc,
            preview_pane,
            footer_bar,
            footer_hint_lbl,
            footer_tcc_btn,
            action_target,
            dispatch_table,
            menu_table,
            menu_target,
            blobs,
            db,
            expanded: Default::default(),
            preview_epoch: Cell::new(0),
            reader: Default::default(),
            lang: Cell::new(initial_lang),
            theme_mode: Cell::new(initial_theme),
            layout_mode: Cell::new(LayoutMode::VerticalSplit),
            active_filter: Cell::new(FilterTab::All),
            items: RefCell::default(),
            pinboards: RefCell::default(),
            selected_idx: Cell::new(0),
            card_views: RefCell::default(),
            rendering: Cell::new(false),
            resume_scroll: Cell::new(None),
            resume_selection: Cell::new(None),
            needs_preview: Cell::new(false),
            edit_mode: Cell::new(false),
            draft: RefCell::new(None),
            inline_text_view: RefCell::new(None),
            pin_window_active: Cell::new(false),
            paste_stack_count: Cell::new(0),
            paste_stack_active: Cell::new(false),
            plain_text_default: Cell::new(true),
            auto_paste_enabled: Cell::new(false),
            tcc_trusted: Cell::new(false),
            preview_loader: Rc::new(images::PreviewLoader::new()),
            on_action,
        });

        // Wire search delegate
        {
            let weak = Rc::downgrade(&view_rc);
            let cb = view_rc.on_action.clone();
            *view_rc._search_delegate.ivars().on_text_change.borrow_mut() =
                Some(Box::new(move |text: String| {
                    if let Some(v) = weak.upgrade() {
                        v.search_clear_btn.setHidden(text.is_empty());
                    }
                    cb(HistoryAction::SearchChanged(text));
                }));
        }
        {
            let weak = Rc::downgrade(&view_rc);
            *view_rc._search_delegate.ivars().on_key_cmd.borrow_mut() =
                Some(Box::new(move |cmd: PanelKeyCommand| {
                    if let Some(v) = weak.upgrade()
                        && let Some(mtm) = MainThreadMarker::new()
                    {
                        return v.handle_key_command(cmd, mtm);
                    }
                    false
                }));
        }

        // Wire button dispatch table
        {
            let weak = Rc::downgrade(&view_rc);
            *view_rc.action_target.ivars().on_fire.borrow_mut() =
                Some(Box::new(move |idx: usize| {
                    let Some(v) = weak.upgrade() else { return };
                    let payload = v.dispatch_table.borrow().get(idx).cloned();
                    let Some(p) = payload else { return };
                    let Some(mtm) = MainThreadMarker::new() else {
                        return;
                    };
                    match p {
                        TargetPayload::Action(a) => (v.on_action)(a),
                        TargetPayload::ClearSearch => {
                            v.clear_search_text();
                            (v.on_action)(HistoryAction::SearchChanged(String::new()));
                            v.focus_search();
                        }
                        TargetPayload::Expand => v.request_body(false, mtm),
                        TargetPayload::EnterInlineEdit => v.request_body(true, mtm),
                        TargetPayload::CancelInlineEdit => {
                            v.edit_mode.set(false);
                            v.rebuild_preview(mtm);
                            v.focus_search();
                        }
                        TargetPayload::SaveInlineEdit { and_paste } => {
                            if let Some(item) = v.selected_item() {
                                let Some(new_text) = v
                                    .inline_text_view
                                    .borrow()
                                    .as_ref()
                                    .map(|tv| tv.string().to_string())
                                else {
                                    return;
                                };
                                (v.on_action)(HistoryAction::SaveEditedText {
                                    id: item.id,
                                    new_text,
                                    and_paste,
                                });
                            }
                        }
                    }
                }));
        }

        *view_rc.list_scroll.ivars().borrow_mut() = Rc::downgrade(&view_rc);
        view_rc
    }

    pub fn root_view(&self) -> &NSView {
        &self.backdrop
    }

    pub fn focus_search(&self) {
        if let Some(win) = self.search_field.window() {
            win.makeFirstResponder(Some(&self.search_field));
        }
    }

    pub fn clear_search_text(&self) {
        self.search_field.setStringValue(&NSString::from_str(""));
        self.search_clear_btn.setHidden(true);
    }

    pub fn search_text(&self) -> String {
        self.search_field.stringValue().to_string()
    }

    pub fn trim_caches(&self) {
        self.preview_loader.trim();
        self.reader.take();
    }

    pub(super) fn snapshot(&self) -> Resume {
        let selection = self
            .items
            .borrow()
            .get(self.selected_idx.get())
            .map(|row| row.summary.id);
        let edit = if self.edit_mode.get() {
            let text = self
                .inline_text_view
                .borrow()
                .as_ref()
                .map(|v| v.string().to_string())
                .or_else(|| self.draft.take());
            self.selected_row().zip(text)
        } else {
            None
        };
        Resume {
            selection,
            edit,
            origin: self.list_scroll.contentView().bounds().origin,
        }
    }
    pub(super) fn restore(&self, query: &str, resume: Option<Resume>) {
        self.search_field.setStringValue(&NSString::from_str(query));
        self.search_clear_btn.setHidden(query.is_empty());
        if let Some(resume) = resume {
            self.resume_scroll.set(Some(resume.origin));
            self.resume_selection.set(resume.selection);
            if let Some((item, text)) = resume.edit {
                self.edit_mode.set(true);
                self.draft.replace(Some(text));
                self.items.borrow_mut().push(item);
            }
        }
    }

    pub fn apply_size_and_layout(
        self: &Rc<Self>,
        size: CGSize,
        mode: LayoutMode,
        lang: Lang,
        theme: ThemeMode,
        mtm: MainThreadMarker,
    ) {
        self.layout_mode.set(mode);
        self.lang.set(lang);
        self.theme_mode.set(theme);
        let rect = CGRect::new(CGPoint::ZERO, size);
        self.backdrop.setFrame(rect);
        self.root.setFrame(rect);
        update_backdrop_mask(&self.backdrop, size, 18.0);
        self.relayout_chrome(size, mtm);
        self.needs_preview.set(true);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_status_flags(
        &self,
        lang: Lang,
        theme: ThemeMode,
        pin_window: bool,
        stack_active: bool,
        stack_count: usize,
        plain_text_default: bool,
        auto_paste_enabled: bool,
        tcc_trusted: bool,
        mtm: MainThreadMarker,
    ) {
        self.lang.set(lang);
        self.theme_mode.set(theme);
        self.pin_window_active.set(pin_window);
        self.paste_stack_active.set(stack_active);
        self.paste_stack_count.set(stack_count);
        self.plain_text_default.set(plain_text_default);
        self.auto_paste_enabled.set(auto_paste_enabled);
        self.tcc_trusted.set(tcc_trusted);
        self.refresh_chrome_buttons(mtm);
    }

    pub fn set_data(
        self: &Rc<Self>,
        mut items: Vec<HistoryRow>,
        pinboards: Vec<Pinboard>,
        active_filter: FilterTab,
        mtm: MainThreadMarker,
    ) {
        self.active_filter.set(active_filter);
        *self.pinboards.borrow_mut() = pinboards;
        let selected = self.selected_row();
        let prev_id = self
            .resume_selection
            .take()
            .or_else(|| selected.as_ref().map(|i| i.summary.id));
        if self.edit_mode.get()
            && let Some(item) = selected
            && !items.iter().any(|row| row.summary.id == item.summary.id)
        {
            // Keep the draft addressable even when new copies push the entry off the first page.
            items.push(item);
        }
        let next_idx = prev_id
            .and_then(|pid| items.iter().position(|it| it.summary.id == pid))
            .unwrap_or(0);
        if self.items.borrow().get(self.selected_idx.get()) != items.get(next_idx) {
            self.invalidate_body();
        }
        *self.items.borrow_mut() = items;
        self.selected_idx.set(next_idx);

        self.rebuild_filter_bar(mtm);
        self.rebuild_list(mtm);
        if self.needs_preview.replace(false) || !self.edit_mode.get() {
            self.rebuild_preview(mtm);
        }
    }

    pub fn end_editing(&self) {
        self.edit_mode.set(false);
        self.draft.borrow_mut().take();
    }

    fn invalidate_body(&self) {
        self.preview_epoch
            .set(self.preview_epoch.get().wrapping_add(1));
        if self.expanded.take().is_some() {
            // The reusable reader must not retain a full body when leaving the preview.
            self.reader.take();
        }
    }

    fn request_body(self: &Rc<Self>, edit: bool, mtm: MainThreadMarker) {
        let Some(row) = self.selected_row() else {
            return;
        };
        if !row.clipped || self.expanded.borrow().is_some() {
            self.edit_mode.set(edit);
            self.rebuild_preview(mtm);
            return;
        }
        let weak = Rc::downgrade(self);
        self.invalidate_body();
        let seq = self.preview_epoch.get();
        let db = self.db.clone();
        let id = row.summary.id;
        mistkit::app::background(
            mtm,
            move || db.get_item(id),
            move |result, mtm| {
                let Some(view) = weak.upgrade() else {
                    return;
                };
                if view.preview_epoch.get() != seq
                    || view
                        .items
                        .borrow()
                        .get(view.selected_idx.get())
                        .is_none_or(|it| it.summary.id != id)
                {
                    return;
                }
                match result {
                    Ok(Some(full)) if full.content_hash == row.summary.content_hash => {
                        view.expanded.replace(Some(full));
                        view.edit_mode.set(edit);
                        view.rebuild_preview(mtm);
                    }
                    _ => (view.on_action)(HistoryAction::BodyUnavailable),
                }
            },
        );
    }

    pub fn selected_item(&self) -> Option<ClipItem> {
        self.selected_row().map(|r| r.summary)
    }

    fn selected_row(&self) -> Option<HistoryRow> {
        let items = self.items.borrow();
        items.get(self.selected_idx.get()).cloned()
    }

    pub fn handle_key_command(
        self: &Rc<Self>,
        cmd: PanelKeyCommand,
        mtm: MainThreadMarker,
    ) -> bool {
        if self.edit_mode.get()
            && self.layout_mode.get() == LayoutMode::VerticalSplit
            && !matches!(
                cmd,
                PanelKeyCommand::Escape
                    | PanelKeyCommand::FocusSearch
                    | PanelKeyCommand::OpenSettings
            )
        {
            return false;
        }
        let count = self.items.borrow().len();
        let mode = self.layout_mode.get();

        match cmd {
            PanelKeyCommand::Escape => {
                if self.edit_mode.get() {
                    self.edit_mode.set(false);
                    self.rebuild_preview(mtm);
                    self.focus_search();
                    return true;
                }
                if !self.search_text().is_empty() {
                    self.clear_search_text();
                    (self.on_action)(HistoryAction::SearchChanged(String::new()));
                    return true;
                }
                (self.on_action)(HistoryAction::ClosePanel);
                true
            }
            PanelKeyCommand::MoveUp => {
                if count == 0 {
                    return true;
                }
                let cur = self.selected_idx.get();
                let next = if cur == 0 { count - 1 } else { cur - 1 };
                self.select_index(next, mtm);
                true
            }
            PanelKeyCommand::MoveDown => {
                if count == 0 {
                    return true;
                }
                let next = (self.selected_idx.get() + 1) % count;
                self.select_index(next, mtm);
                true
            }
            PanelKeyCommand::MoveLeft if mode == LayoutMode::HorizontalBottom => {
                if count == 0 {
                    return true;
                }
                let cur = self.selected_idx.get();
                let next = if cur == 0 { count - 1 } else { cur - 1 };
                self.select_index(next, mtm);
                true
            }
            PanelKeyCommand::MoveRight if mode == LayoutMode::HorizontalBottom => {
                if count == 0 {
                    return true;
                }
                let next = (self.selected_idx.get() + 1) % count;
                self.select_index(next, mtm);
                true
            }
            PanelKeyCommand::Confirm { shift } => {
                if self.edit_mode.get() {
                    return false;
                }
                if let Some(item) = self.selected_item() {
                    (self.on_action)(HistoryAction::ActivateItem {
                        id: item.id,
                        shift_pressed: shift,
                        copy_only: false,
                    });
                }
                true
            }
            PanelKeyCommand::QuickDigit(idx) => {
                let maybe = self.items.borrow().get(idx).map(|i| i.summary.id);
                if let Some(id) = maybe {
                    (self.on_action)(HistoryAction::ActivateItem {
                        id,
                        shift_pressed: false,
                        copy_only: false,
                    });
                    return true;
                }
                false
            }
            PanelKeyCommand::TogglePinItem => {
                if let Some(item) = self.selected_item() {
                    (self.on_action)(HistoryAction::TogglePinItem(item.id));
                    return true;
                }
                false
            }
            PanelKeyCommand::EditItem => {
                if let Some(item) = self.selected_item()
                    && item.is_text_editable()
                {
                    if self.layout_mode.get() == LayoutMode::VerticalSplit {
                        self.request_body(true, mtm);
                    } else {
                        (self.on_action)(HistoryAction::PromptEditDialog(item.id));
                    }
                    return true;
                }
                false
            }
            PanelKeyCommand::ExtractOcr => {
                if let Some(item) = self.selected_item()
                    && item.kind == ClipKind::Image
                {
                    (self.on_action)(HistoryAction::CopyOcrText(item.id));
                    return true;
                }
                false
            }
            PanelKeyCommand::SaveImage => {
                if let Some(item) = self.selected_item()
                    && item.kind == ClipKind::Image
                {
                    (self.on_action)(HistoryAction::SaveImageAs(item.id));
                    return true;
                }
                false
            }
            PanelKeyCommand::DeleteItem => {
                if self.edit_mode.get() {
                    return false;
                }
                if let Some(item) = self.selected_item() {
                    (self.on_action)(HistoryAction::DeleteItem(item.id));
                    return true;
                }
                false
            }
            PanelKeyCommand::ToggleSpacePreview => {
                if self.layout_mode.get() == LayoutMode::VerticalCompact
                    && self.search_text().is_empty()
                {
                    (self.on_action)(HistoryAction::ShowSplitPreview);
                    return true;
                }
                false
            }
            PanelKeyCommand::FocusSearch => {
                self.focus_search();
                true
            }
            PanelKeyCommand::OpenSettings => {
                (self.on_action)(HistoryAction::OpenSettings);
                true
            }
            _ => false,
        }
    }

    fn palette(&self, mtm: MainThreadMarker) -> ThemePalette {
        ThemePalette::resolve(self.theme_mode.get(), mtm)
    }

    fn bind_btn(&self, region: ButtonRegion, btn: &NSButton, payload: TargetPayload) {
        let tag = self.dispatch_table.borrow_mut().bind(region, payload);
        btn.setTag(tag);
        unsafe {
            btn.setTarget(Some(&self.action_target));
            btn.setAction(Some(sel!(onTagAction:)));
        }
    }

    fn select_index(self: &Rc<Self>, idx: usize, mtm: MainThreadMarker) {
        let len = self.items.borrow().len();
        if len == 0 {
            return;
        }
        let clamped = idx.min(len - 1);
        let prev = self.selected_idx.get();
        if prev == clamped {
            return;
        }
        self.invalidate_body();
        self.selected_idx.set(clamped);
        self.end_editing();

        let cards = self.card_views.borrow();
        if let Some(old_card) = cards.get(&prev) {
            old_card.set_selected(false);
        }
        if let Some(new_card) = cards.get(&clamped) {
            new_card.set_selected(true);
        }
        drop(cards);
        self.reveal_selection(clamped, mtm);

        if self.layout_mode.get() == LayoutMode::VerticalSplit {
            self.rebuild_preview(mtm);
        }
    }

    fn drag_paths(&self, item: &ClipItem) -> Vec<String> {
        match item.kind {
            ClipKind::Image => {
                let path = item.blob_hash.as_deref().and_then(|hash| {
                    let ext = item.blob_ext.as_deref().unwrap_or("png");
                    self.blobs
                        .blob_path(hash, ext)
                        .ok()
                        .map(|path| path.to_string_lossy().into_owned())
                });
                path.into_iter().collect()
            }
            ClipKind::File => item.file_paths.clone(),
            _ => Vec::new(),
        }
    }

    fn load_app_icon(&self, bundle_id: &str) -> Option<Retained<NSImage>> {
        icon_for_bundle_id(bundle_id)
    }
}

fn clear_subviews(view: &NSView) {
    let subs = view.subviews();
    for i in (0..subs.count()).rev() {
        subs.objectAtIndex(i).removeFromSuperview();
    }
}

type TextPane = (Retained<NSScrollView>, Retained<NSTextView>);
impl HistoryPanelView {
    fn text_view(
        &self,
        frame: CGRect,
        text: &str,
        editable: bool,
        pal: ThemePalette,
        mtm: MainThreadMarker,
    ) -> TextPane {
        if !editable && let Some((sv, tv)) = self.reader.borrow().as_ref() {
            sv.setFrame(frame);
            tv.setFrame(CGRect::new(CGPoint::ZERO, frame.size));
            tv.setTextColor(Some(&ThemePalette::color(pal.text_primary)));
            tv.setString(&NSString::from_str(text));
            tv.scrollPoint(CGPoint::ZERO);
            return (sv.clone(), tv.clone());
        }
        let sv = NSScrollView::initWithFrame(mtm.alloc::<NSScrollView>(), frame);
        sv.setDrawsBackground(false);
        sv.setBorderType(NSBorderType::NoBorder);
        sv.setHasVerticalScroller(true);
        sv.setHasHorizontalScroller(false);
        sv.setScrollerStyle(NSScrollerStyle::Overlay);
        sv.setWantsLayer(true);
        if let Some(l) = sv.layer() {
            l.setCornerRadius(8.0);
            l.setMasksToBounds(true);
        }

        let tv = NSTextView::initWithFrame(
            mtm.alloc::<NSTextView>(),
            CGRect::new(CGPoint::ZERO, frame.size),
        );
        tv.setDrawsBackground(editable);
        if editable {
            tv.setBackgroundColor(&ThemePalette::color(pal.surface_input));
        }
        tv.setEditable(editable);
        tv.setSelectable(true);
        tv.setRichText(false);
        tv.setVerticallyResizable(true);
        tv.setHorizontallyResizable(false);
        tv.setFont(Some(&NSFont::systemFontOfSize_weight(12.5, unsafe {
            NSFontWeightRegular
        })));
        tv.setTextColor(Some(&ThemePalette::color(pal.text_primary)));
        tv.setString(&NSString::from_str(text));
        sv.setDocumentView(Some(&tv));
        if !editable {
            self.reader.replace(Some((sv.clone(), tv.clone())));
        }
        (sv, tv)
    }
}
