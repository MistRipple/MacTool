use std::cell::{Cell, RefCell};
use std::collections::HashMap;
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
use objc2_foundation::{NSArray, NSData, NSNotification, NSObject, NSObjectProtocol, NSString, NSURL};

use crate::core::actions::TextQuickAction;
use crate::core::blob_store::BlobStore;
use crate::core::db::now_unix_secs;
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
    OpenUrl(String),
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
    drag_text: RefCell<Option<String>>,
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
            drag_text: RefCell::new(drag_text),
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
        let text = self.ivars().drag_text.borrow();
        if let Some(text) = text.as_deref().filter(|text| !text.is_empty()) {
            if items.is_empty() {
                items.push(NSPasteboardItem::new());
            }
            if !items[0].setString_forType(&NSString::from_str(text), unsafe { NSPasteboardTypeString }) {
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
        let dragging: Vec<_> = items.iter().map(|item| {
            let drag = NSDraggingItem::initWithPasteboardWriter(
                NSDraggingItem::alloc(),
                ProtocolObject::from_ref(&**item),
            );
            unsafe {
                drag.setDraggingFrame_contents(frame, preview.as_deref().map(|img| img.as_ref()));
            }
            drag
        }).collect();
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
    EnterInlineEdit,
    SaveInlineEdit { and_paste: bool },
    CancelInlineEdit,
}

#[derive(Clone, Copy)]
enum ButtonRegion { Chrome, Filters, Preview }

#[derive(Default)]
struct ButtonBindings([Vec<TargetPayload>; 3]);

impl ButtonBindings {
    fn clear(&mut self, region: ButtonRegion) { self.0[region as usize].clear(); }

    fn bind(&mut self, region: ButtonRegion, payload: TargetPayload) -> isize {
        let table = &mut self.0[region as usize];
        let tag = table.len() * 3 + region as usize;
        table.push(payload);
        tag as isize
    }

    fn get(&self, tag: usize) -> Option<&TargetPayload> { self.0[tag % 3].get(tag / 3) }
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
    list_scroll: Retained<NSScrollView>,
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
    items: Rc<RefCell<Vec<ClipItem>>>,
    pinboards: Rc<RefCell<Vec<Pinboard>>>,
    selected_idx: Rc<Cell<usize>>,
    card_views: Rc<RefCell<Vec<Retained<ClipCardView>>>>,
    edit_mode: Cell<bool>,
    draft: RefCell<Option<String>>,
    inline_text_view: RefCell<Option<Retained<NSTextView>>>,
    pin_window_active: Cell<bool>,
    paste_stack_count: Cell<usize>,
    paste_stack_active: Cell<bool>,
    plain_text_default: Cell<bool>,
    auto_paste_enabled: Cell<bool>,
    tcc_trusted: Cell<bool>,
    image_cache: RefCell<HashMap<String, Retained<NSImage>>>,
    icon_cache: RefCell<HashMap<String, Retained<NSImage>>>,
    on_action: ActionCallback,
}

impl HistoryPanelView {
    pub fn new(
        frame: CGRect,
        blobs: BlobStore,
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

        let menu_target_alloc = mtm.alloc::<UiActionTarget>().set_ivars(UiActionTargetIvars {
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

        let action_target_alloc = mtm.alloc::<UiActionTarget>().set_ivars(UiActionTargetIvars {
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
            CGRect::new(CGPoint::new(14.0, 50.0), CGSize::new(frame.size.width - 28.0, 30.0)),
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
            CGRect::new(CGPoint::new(14.0, 82.0), CGSize::new(frame.size.width - 28.0, 0.5)),
            mtm,
        );
        root.addSubview(&top_hairline);

        let list_scroll = NSScrollView::initWithFrame(
            mtm.alloc::<NSScrollView>(),
            CGRect::new(CGPoint::new(14.0, 90.0), CGSize::new(356.0, 412.0)),
        );
        list_scroll.setDrawsBackground(false);
        list_scroll.setBorderType(NSBorderType::NoBorder);
        list_scroll.setHasVerticalScroller(true);
        list_scroll.setHasHorizontalScroller(false);
        list_scroll.setScrollerStyle(NSScrollerStyle::Overlay);
        let list_doc = FlippedView::new(
            CGRect::new(CGPoint::ZERO, CGSize::new(356.0, 412.0)),
            mtm,
        );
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
            lang: Cell::new(initial_lang),
            theme_mode: Cell::new(initial_theme),
            layout_mode: Cell::new(LayoutMode::VerticalSplit),
            active_filter: Cell::new(FilterTab::All),
            items: Rc::new(RefCell::new(Vec::new())),
            pinboards: Rc::new(RefCell::new(Vec::new())),
            selected_idx: Rc::new(Cell::new(0)),
            card_views: Rc::new(RefCell::new(Vec::new())),
            edit_mode: Cell::new(false),
            draft: RefCell::new(None),
            inline_text_view: RefCell::new(None),
            pin_window_active: Cell::new(false),
            paste_stack_count: Cell::new(0),
            paste_stack_active: Cell::new(false),
            plain_text_default: Cell::new(true),
            auto_paste_enabled: Cell::new(false),
            tcc_trusted: Cell::new(false),
            image_cache: RefCell::new(HashMap::new()),
            icon_cache: RefCell::new(HashMap::new()),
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
                        && let Some(mtm) = MainThreadMarker::new() {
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
                        TargetPayload::EnterInlineEdit => {
                            v.edit_mode.set(true);
                            v.rebuild_preview(mtm);
                        }
                        TargetPayload::CancelInlineEdit => {
                            v.edit_mode.set(false);
                            v.rebuild_preview(mtm);
                            v.focus_search();
                        }
                        TargetPayload::SaveInlineEdit { and_paste } => {
                            if let Some(item) = v.selected_item() {
                                let new_text = v
                                    .inline_text_view
                                    .borrow()
                                    .as_ref()
                                    .map(|tv| tv.string().to_string())
                                    .unwrap_or(item.plain_text);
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

        view_rc.relayout_chrome(frame.size, mtm);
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
        let mut cache = self.image_cache.borrow_mut();
        if cache.len() > 20 {
            cache.clear();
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
        self.rebuild_list(mtm);
        self.rebuild_preview(mtm);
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
        mut items: Vec<ClipItem>,
        pinboards: Vec<Pinboard>,
        active_filter: FilterTab,
        mtm: MainThreadMarker,
    ) {
        self.active_filter.set(active_filter);
        *self.pinboards.borrow_mut() = pinboards;
        let selected = self.selected_item();
        let prev_id = selected.as_ref().map(|i| i.id);
        if self.edit_mode.get() && let Some(item) = selected && !items.iter().any(|row| row.id == item.id) {
            // Keep the draft addressable even when new copies push the entry off the first page.
            items.push(item);
        }
        let next_idx = prev_id
            .and_then(|pid| items.iter().position(|it| it.id == pid))
            .unwrap_or(0);
        *self.items.borrow_mut() = items;
        self.selected_idx.set(next_idx);

        self.rebuild_filter_bar(mtm);
        self.rebuild_list(mtm);
        if !self.edit_mode.get() { self.rebuild_preview(mtm); }
    }

    pub fn end_editing(&self) {
        self.edit_mode.set(false);
        self.draft.borrow_mut().take();
    }

    pub fn selected_item(&self) -> Option<ClipItem> {
        let items = self.items.borrow();
        items.get(self.selected_idx.get()).cloned()
    }

    pub fn handle_key_command(self: &Rc<Self>, cmd: PanelKeyCommand, mtm: MainThreadMarker) -> bool {
        if self.edit_mode.get() && self.layout_mode.get() == LayoutMode::VerticalSplit && !matches!(cmd, PanelKeyCommand::Escape | PanelKeyCommand::FocusSearch | PanelKeyCommand::OpenSettings) {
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
                let maybe = self.items.borrow().get(idx).map(|i| i.id);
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
                    && item.is_text_editable() {
                        if self.layout_mode.get() == LayoutMode::VerticalSplit {
                            self.edit_mode.set(true);
                            self.rebuild_preview(mtm);
                        } else {
                            (self.on_action)(HistoryAction::PromptEditDialog(item.id));
                        }
                        return true;
                    }
                false
            }
            PanelKeyCommand::ExtractOcr => {
                if let Some(item) = self.selected_item()
                    && item.kind == ClipKind::Image {
                        (self.on_action)(HistoryAction::CopyOcrText(item.id));
                        return true;
                    }
                false
            }
            PanelKeyCommand::SaveImage => {
                if let Some(item) = self.selected_item()
                    && item.kind == ClipKind::Image {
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

    fn relayout_chrome(&self, size: CGSize, mtm: MainThreadMarker) {
        let w = size.width;
        let h = size.height;
        let pad = 14.0;
        let lang = self.lang.get();

        // Top right buttons (right to left)
        let btn_y = 14.0;
        let mut right_x = w - pad;
        let (sw, pw, stw, lw) = match lang {
            Lang::Zh => (64.0, 50.0, 62.0, 56.0),
            Lang::En => (78.0, 50.0, 66.0, 66.0),
        };
        for (btn, bw) in [
            (&self.settings_btn, sw),
            (&self.pin_win_btn, pw),
            (&self.stack_btn, stw),
            (&self.layout_btn, lw),
        ] {
            right_x -= bw;
            btn.setFrame(CGRect::new(CGPoint::new(right_x, btn_y), CGSize::new(bw, 28.0)));
            right_x -= 6.0;
        }

        let search_w = (right_x - pad - 4.0).max(80.0);
        self.search_capsule.setFrame(CGRect::new(
            CGPoint::new(pad, 12.0),
            CGSize::new(search_w, 32.0),
        ));
        self.search_field.setFrame(CGRect::new(
            CGPoint::new(31.0, 6.0),
            CGSize::new((search_w - 60.0).max(20.0), 20.0),
        ));
        self.search_clear_btn.setFrame(CGRect::new(
            CGPoint::new(search_w - 26.0, 6.0),
            CGSize::new(20.0, 20.0),
        ));

        self.filter_scroll.setFrame(CGRect::new(
            CGPoint::new(pad, 50.0),
            CGSize::new(w - pad * 2.0, 28.0),
        ));
        self.top_hairline.setFrame(CGRect::new(
            CGPoint::new(pad, 83.0),
            CGSize::new(w - pad * 2.0, 0.5),
        ));

        let body_y = 90.0;
        let footer_h = 34.0;
        let body_h = (h - body_y - footer_h - 8.0).max(120.0);

        match self.layout_mode.get() {
            LayoutMode::VerticalSplit => {
                let list_w = 352.0_f64.min((w - pad * 2.0 - 12.0) * 0.45);
                let prev_x = pad + list_w + 12.0;
                let prev_w = (w - prev_x - pad).max(200.0);
                self.list_scroll.setFrame(CGRect::new(
                    CGPoint::new(pad, body_y),
                    CGSize::new(list_w, body_h),
                ));
                self.list_scroll.setHasVerticalScroller(true);
                self.list_scroll.setHasHorizontalScroller(false);
                self.preview_pane.setHidden(false);
                self.preview_pane.setFrame(CGRect::new(
                    CGPoint::new(prev_x, body_y),
                    CGSize::new(prev_w, body_h),
                ));
            }
            LayoutMode::VerticalCompact => {
                self.list_scroll.setFrame(CGRect::new(
                    CGPoint::new(pad, body_y),
                    CGSize::new(w - pad * 2.0, body_h),
                ));
                self.list_scroll.setHasVerticalScroller(true);
                self.list_scroll.setHasHorizontalScroller(false);
                self.preview_pane.setHidden(true);
            }
            LayoutMode::HorizontalBottom => {
                self.list_scroll.setFrame(CGRect::new(
                    CGPoint::new(pad, body_y),
                    CGSize::new(w - pad * 2.0, body_h),
                ));
                self.list_scroll.setHasVerticalScroller(false);
                self.list_scroll.setHasHorizontalScroller(true);
                self.preview_pane.setHidden(true);
            }
        }

        self.bottom_hairline.setFrame(CGRect::new(
            CGPoint::new(pad, h - footer_h - 2.0),
            CGSize::new(w - pad * 2.0, 0.5),
        ));
        self.footer_bar.setFrame(CGRect::new(
            CGPoint::new(pad, h - footer_h + 2.0),
            CGSize::new(w - pad * 2.0, 26.0),
        ));
        let tcc_w = 224.0;
        let hint_w = (w - pad * 2.0 - tcc_w - 8.0).max(120.0);
        self.footer_hint_lbl.setFrame(CGRect::new(
            CGPoint::new(2.0, 4.0),
            CGSize::new(hint_w, 18.0),
        ));
        self.footer_tcc_btn.setFrame(CGRect::new(
            CGPoint::new(w - pad * 2.0 - tcc_w, 2.0),
            CGSize::new(tcc_w, 22.0),
        ));

        self.refresh_chrome_buttons(mtm);
    }

    fn refresh_chrome_buttons(&self, mtm: MainThreadMarker) {
        self.dispatch_table.borrow_mut().clear(ButtonRegion::Chrome);
        let lang = self.lang.get();
        let pal = self.palette(mtm);

        // Theme-reactive window chrome surfaces
        set_view_border(
            &self.root,
            pal.window_border.0,
            pal.window_border.1,
            pal.window_border.2,
            pal.window_border.3,
            1.0,
        );
        set_view_bg(
            &self.search_capsule,
            pal.surface_input.0,
            pal.surface_input.1,
            pal.surface_input.2,
            pal.surface_input.3,
            10.0,
        );
        set_view_border(
            &self.search_capsule,
            pal.surface_card_border.0,
            pal.surface_card_border.1,
            pal.surface_card_border.2,
            pal.surface_card_border.3,
            0.75,
        );
        self.search_icon
            .setContentTintColor(Some(&ThemePalette::color(pal.text_secondary)));
        self.search_field
            .setTextColor(Some(&ThemePalette::color(pal.text_primary)));
        self.search_field
            .setPlaceholderString(Some(&NSString::from_str(lang.t(
                "搜索剪贴板、拼音首字母、图片 OCR 文字…",
                "Search history, Pinyin initials, or image OCR text…",
            ))));
        self.bind_btn(ButtonRegion::Chrome, &self.search_clear_btn, TargetPayload::ClearSearch);

        set_view_bg(
            &self.top_hairline,
            pal.hairline.0,
            pal.hairline.1,
            pal.hairline.2,
            pal.hairline.3,
            0.0,
        );
        set_view_bg(
            &self.bottom_hairline,
            pal.hairline.0,
            pal.hairline.1,
            pal.hairline.2,
            pal.hairline.3,
            0.0,
        );
        set_view_bg(
            &self.preview_pane,
            pal.surface_card.0,
            pal.surface_card.1,
            pal.surface_card.2,
            pal.surface_card.3,
            12.0,
        );
        set_view_border(
            &self.preview_pane,
            pal.surface_card_border.0,
            pal.surface_card_border.1,
            pal.surface_card_border.2,
            pal.surface_card_border.3,
            0.5,
        );

        let mode_title = match (lang, self.layout_mode.get()) {
            (Lang::Zh, LayoutMode::VerticalSplit) => "双栏",
            (Lang::Zh, LayoutMode::VerticalCompact) => "单栏",
            (Lang::Zh, LayoutMode::HorizontalBottom) => "横栏",
            (Lang::En, LayoutMode::VerticalSplit) => "Split",
            (Lang::En, LayoutMode::VerticalCompact) => "Compact",
            (Lang::En, LayoutMode::HorizontalBottom) => "Bottom",
        };
        set_view_bg(
            &self.layout_btn,
            pal.surface_pill.0,
            pal.surface_pill.1,
            pal.surface_pill.2,
            pal.surface_pill.3,
            8.0,
        );
        set_button_title_color(
            &self.layout_btn,
            mode_title,
            11.5,
            unsafe { NSFontWeightMedium },
            &ThemePalette::color(pal.text_primary),
        );
        self.bind_btn(ButtonRegion::Chrome,
            &self.layout_btn,
            TargetPayload::Action(HistoryAction::CycleLayoutMode),
        );

        let stack_active = self.paste_stack_active.get();
        let stack_title = if stack_active {
            format!("{} {}", lang.t("队列", "Stack"), self.paste_stack_count.get())
        } else {
            lang.t("队列", "Stack").to_string()
        };
        if stack_active {
            set_view_bg(&self.stack_btn, 0.16, 0.72, 0.48, 0.90, 8.0);
            set_button_title_color(
                &self.stack_btn,
                &stack_title,
                11.5,
                unsafe { NSFontWeightSemibold },
                &NSColor::whiteColor(),
            );
        } else {
            set_view_bg(
                &self.stack_btn,
                pal.surface_pill.0,
                pal.surface_pill.1,
                pal.surface_pill.2,
                pal.surface_pill.3,
                8.0,
            );
            set_button_title_color(
                &self.stack_btn,
                &stack_title,
                11.5,
                unsafe { NSFontWeightMedium },
                &ThemePalette::color(pal.text_primary),
            );
        }
        self.bind_btn(ButtonRegion::Chrome,
            &self.stack_btn,
            TargetPayload::Action(HistoryAction::TogglePasteStackMode),
        );

        let pinned_win = self.pin_window_active.get();
        let pin_title = if pinned_win {
            lang.t("已钉", "Pinned")
        } else {
            lang.t("钉住", "Pin")
        };
        if pinned_win {
            set_view_bg(
                &self.pin_win_btn,
                pal.accent_bg.0,
                pal.accent_bg.1,
                pal.accent_bg.2,
                pal.accent_bg.3,
                8.0,
            );
            set_button_title_color(
                &self.pin_win_btn,
                pin_title,
                11.5,
                unsafe { NSFontWeightSemibold },
                &NSColor::whiteColor(),
            );
        } else {
            set_view_bg(
                &self.pin_win_btn,
                pal.surface_pill.0,
                pal.surface_pill.1,
                pal.surface_pill.2,
                pal.surface_pill.3,
                8.0,
            );
            set_button_title_color(
                &self.pin_win_btn,
                pin_title,
                11.5,
                unsafe { NSFontWeightMedium },
                &ThemePalette::color(pal.text_primary),
            );
        }
        self.bind_btn(ButtonRegion::Chrome,
            &self.pin_win_btn,
            TargetPayload::Action(HistoryAction::TogglePinWindow),
        );

        set_view_bg(
            &self.settings_btn,
            pal.accent_soft_bg.0,
            pal.accent_soft_bg.1,
            pal.accent_soft_bg.2,
            pal.accent_soft_bg.3,
            8.0,
        );
        set_button_title_color(
            &self.settings_btn,
            lang.t("⚙ 设置", "⚙ Settings"),
            11.5,
            unsafe { NSFontWeightSemibold },
            &ThemePalette::color(pal.accent_text),
        );
        self.bind_btn(ButtonRegion::Chrome,
            &self.settings_btn,
            TargetPayload::Action(HistoryAction::OpenSettings),
        );

        // Footer hint reflecting clear single-select / double-click-or-Return paste UX
        let hint = match (lang, self.plain_text_default.get()) {
            (Lang::Zh, true) => "单击预览 · 双击或 ⏎ 纯文本粘贴 · ⇧⏎ 原格式 · ⌘1-9 速选 · ⌘, 设置",
            (Lang::Zh, false) => "单击预览 · 双击或 ⏎ 原格式粘贴 · ⇧⏎ 纯文本 · ⌘1-9 速选 · ⌘, 设置",
            (Lang::En, true) => "Click preview · Double-click / ⏎ Plain Paste · ⇧⏎ Rich · ⌘1-9 · ⌘, Settings",
            (Lang::En, false) => "Click preview · Double-click / ⏎ Paste · ⇧⏎ Plain · ⌘1-9 · ⌘, Settings",
        };
        self.footer_hint_lbl
            .setTextColor(Some(&ThemePalette::color(pal.text_tertiary)));
        self.footer_hint_lbl
            .setStringValue(&NSString::from_str(hint));

        let auto_on = self.auto_paste_enabled.get();
        let trusted = self.tcc_trusted.get();
        if auto_on && !trusted {
            set_button_title_color(
                &self.footer_tcc_btn,
                lang.t("⚠ 自动粘贴需重授权（仅复制）", "⚠ Re-authorize Auto-Paste"),
                10.5,
                unsafe { NSFontWeightSemibold },
                &ThemePalette::color(pal.amber_text),
            );
            set_view_bg(
                &self.footer_tcc_btn,
                pal.amber_bg.0,
                pal.amber_bg.1,
                pal.amber_bg.2,
                pal.amber_bg.3,
                6.0,
            );
            self.bind_btn(ButtonRegion::Chrome,
                &self.footer_tcc_btn,
                TargetPayload::Action(HistoryAction::OpenAccessibilityFix),
            );
        } else if auto_on && trusted {
            set_button_title_color(
                &self.footer_tcc_btn,
                lang.t("● 自动粘贴已就绪", "● Auto-Paste Ready"),
                10.5,
                unsafe { NSFontWeightMedium },
                &ThemePalette::color(pal.green_text),
            );
            set_view_bg(
                &self.footer_tcc_btn,
                pal.green_bg.0,
                pal.green_bg.1,
                pal.green_bg.2,
                pal.green_bg.3,
                6.0,
            );
            self.bind_btn(ButtonRegion::Chrome,
                &self.footer_tcc_btn,
                TargetPayload::Action(HistoryAction::OpenSettings),
            );
        } else {
            set_button_title_color(
                &self.footer_tcc_btn,
                lang.t("仅复制模式 · 开启自动粘贴", "Copy-Only · Enable Auto-Paste"),
                10.5,
                unsafe { NSFontWeightMedium },
                &ThemePalette::color(pal.accent_text),
            );
            set_view_bg(
                &self.footer_tcc_btn,
                pal.surface_pill.0,
                pal.surface_pill.1,
                pal.surface_pill.2,
                pal.surface_pill.3,
                6.0,
            );
            self.bind_btn(ButtonRegion::Chrome,
                &self.footer_tcc_btn,
                TargetPayload::Action(HistoryAction::OpenAccessibilityFix),
            );
        }
    }

    fn rebuild_filter_bar(&self, mtm: MainThreadMarker) {
        self.dispatch_table.borrow_mut().clear(ButtonRegion::Filters);
        clear_subviews(&self.filter_doc);
        let active = self.active_filter.get();
        let lang = self.lang.get();
        let pal = self.palette(mtm);

        let mut x = 0.0_f64;
        let built_ins: [(&str, FilterTab); 5] = [
            (lang.t("全部", "All"), FilterTab::All),
            (lang.t("文本", "Text"), FilterTab::Text),
            (lang.t("图片", "Images"), FilterTab::Image),
            (lang.t("文件", "Files"), FilterTab::File),
            (lang.t("置顶", "Pinned"), FilterTab::Pinned),
        ];

        for (title, tab) in built_ins {
            let is_sel = active == tab;
            let bw = (title.chars().count() as f64 * 12.0 + 24.0).max(50.0);
            let bg = if is_sel { pal.accent_bg } else { pal.surface_pill };
            let fg = if is_sel {
                NSColor::whiteColor()
            } else {
                ThemePalette::color(pal.text_primary)
            };
            let btn = make_pill_button(
                title,
                CGRect::new(CGPoint::new(x, 2.0), CGSize::new(bw, 24.0)),
                bg,
                &fg,
                11.5,
                unsafe {
                    if is_sel {
                        NSFontWeightSemibold
                    } else {
                        NSFontWeightMedium
                    }
                },
                12.0,
                mtm,
            );
            self.bind_btn(ButtonRegion::Filters, &btn, TargetPayload::Action(HistoryAction::FilterChanged(tab)));
            self.filter_doc.addSubview(&btn);
            x += bw + 6.0;
        }

        for pb in self.pinboards.borrow().iter() {
            let tab = FilterTab::Pinboard(pb.id);
            let is_sel = active == tab;
            let label = format!("● {}", pb.name);
            let bw = (label.chars().count() as f64 * 11.5 + 24.0).clamp(60.0, 160.0);
            let bg = if is_sel { pal.accent_bg } else { pal.surface_pill };
            let fg = if is_sel {
                NSColor::whiteColor()
            } else {
                ns_color_from_hex(&pb.color_hex)
            };
            let btn = make_pill_button(
                &label,
                CGRect::new(CGPoint::new(x, 2.0), CGSize::new(bw, 24.0)),
                bg,
                &fg,
                11.5,
                unsafe {
                    if is_sel {
                        NSFontWeightSemibold
                    } else {
                        NSFontWeightMedium
                    }
                },
                12.0,
                mtm,
            );
            self.bind_btn(ButtonRegion::Filters, &btn, TargetPayload::Action(HistoryAction::FilterChanged(tab)));
            self.filter_doc.addSubview(&btn);
            x += bw + 6.0;
        }

        let add_title = lang.t("+ 分组", "+ Board");
        let add_w = match lang {
            Lang::Zh => 60.0,
            Lang::En => 68.0,
        };
        let add_btn = make_pill_button(
            add_title,
            CGRect::new(CGPoint::new(x, 2.0), CGSize::new(add_w, 24.0)),
            pal.surface_card,
            &ThemePalette::color(pal.text_secondary),
            11.0,
            unsafe { NSFontWeightMedium },
            12.0,
            mtm,
        );
        self.bind_btn(ButtonRegion::Filters,
            &add_btn,
            TargetPayload::Action(HistoryAction::PromptCreatePinboard),
        );
        self.filter_doc.addSubview(&add_btn);
        x += add_w + 6.0;

        self.filter_doc.setFrame(CGRect::new(
            CGPoint::ZERO,
            CGSize::new(x.max(self.filter_scroll.frame().size.width), 28.0),
        ));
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
        self.selected_idx.set(clamped);
        self.end_editing();

        let cards = self.card_views.borrow();
        if let Some(old_card) = cards.get(prev) {
            old_card.set_selected(false);
        }
        if let Some(new_card) = cards.get(clamped) {
            new_card.set_selected(true);
            new_card.scrollRectToVisible(new_card.bounds());
        }
        drop(cards);

        if self.layout_mode.get() == LayoutMode::VerticalSplit {
            self.rebuild_preview(mtm);
        }
    }

    fn rebuild_list(self: &Rc<Self>, mtm: MainThreadMarker) {
        clear_subviews(&self.list_doc);
        self.card_views.borrow_mut().clear();

        let items = self.items.borrow();
        let mode = self.layout_mode.get();
        let lang = self.lang.get();
        let pal = self.palette(mtm);
        let now = now_unix_secs();

        if items.is_empty() {
            let area = self.list_scroll.frame().size;
            self.list_doc.setFrame(CGRect::new(CGPoint::ZERO, area));
            let cy = (area.height * 0.38).max(40.0);
            if let Some(img) = sf_symbol("doc.on.clipboard", 28.0) {
                img.setTemplate(true);
                let iv = NSImageView::initWithFrame(
                    mtm.alloc::<NSImageView>(),
                    CGRect::new(CGPoint::new((area.width - 32.0) * 0.5, cy - 36.0), CGSize::new(32.0, 32.0)),
                );
                iv.setContentTintColor(Some(&ThemePalette::color(pal.text_tertiary)));
                iv.setImage(Some(&img));
                self.list_doc.addSubview(&iv);
            }
            let title = make_label(
                lang.t("暂无匹配的剪贴板记录", "No Matching Clipboard Items"),
                CGRect::new(CGPoint::new(16.0, cy + 4.0), CGSize::new(area.width - 32.0, 20.0)),
                13.5,
                unsafe { NSFontWeightSemibold },
                &ThemePalette::color(pal.text_secondary),
                mtm,
            );
            title.setAlignment(NSTextAlignment::Center);
            self.list_doc.addSubview(&title);

            let sub = make_multiline_label(
                lang.t(
                    "复制任意文本、截图、文件或色值\n将自动采集并支持全文与 OCR 搜字",
                    "Copy any text, screenshot, file, or color\nto capture and search instantly",
                ),
                CGRect::new(CGPoint::new(20.0, cy + 28.0), CGSize::new(area.width - 40.0, 34.0)),
                11.5,
                unsafe { NSFontWeightRegular },
                &ThemePalette::color(pal.text_tertiary),
                2,
                mtm,
            );
            sub.setAlignment(NSTextAlignment::Center);
            self.list_doc.addSubview(&sub);
            return;
        }

        let sel_idx = self.selected_idx.get().min(items.len() - 1);
        self.selected_idx.set(sel_idx);

        let weak_self = Rc::downgrade(self);
        let on_select: SelectCb = Rc::new(move |idx: usize| {
            if let Some(v) = weak_self.upgrade()
                && let Some(m) = MainThreadMarker::new() {
                    v.select_index(idx, m);
                }
        });

        let act_cb = self.on_action.clone();
        let on_activate: ActivateCb = Rc::new(move |id: i64, shift: bool| {
            act_cb(HistoryAction::ActivateItem {
                id,
                shift_pressed: shift,
                copy_only: false,
            });
        });

        let weak_menu = Rc::downgrade(self);
        let on_menu: MenuCb = Rc::new(move |id: i64| {
            let v = weak_menu.upgrade()?;
            let m = MainThreadMarker::new()?;
            Some(v.build_context_menu(id, m))
        });

        if mode == LayoutMode::HorizontalBottom {
            let card_w = 240.0;
            let card_h = (self.list_scroll.frame().size.height - 8.0).max(168.0);
            let gap = 10.0;
            let mut x = 0.0_f64;

            for (idx, item) in items.iter().enumerate() {
                let (drag_text, drag_file) = self.drag_payload_for(item);
                let card = ClipCardView::new(
                    CGRect::new(CGPoint::new(x, 2.0), CGSize::new(card_w, card_h)),
                    item.id,
                    idx,
                    drag_text,
                    drag_file,
                    idx == sel_idx,
                    pal,
                    on_select.clone(),
                    on_activate.clone(),
                    on_menu.clone(),
                    mtm,
                );
                self.populate_horizontal_card(&card, item, idx, card_w, card_h, now, lang, pal, mtm);
                self.list_doc.addSubview(&card);
                self.card_views.borrow_mut().push(card);
                x += card_w + gap;
            }
            self.list_doc.setFrame(CGRect::new(
                CGPoint::ZERO,
                CGSize::new(x.max(self.list_scroll.frame().size.width), card_h + 4.0),
            ));
        } else {
            let list_w = (self.list_scroll.frame().size.width - 4.0).max(200.0);
            let row_h = 62.0;
            let gap = 6.0;
            let mut y = 2.0_f64;

            for (idx, item) in items.iter().enumerate() {
                let (drag_text, drag_file) = self.drag_payload_for(item);
                let card = ClipCardView::new(
                    CGRect::new(CGPoint::new(0.0, y), CGSize::new(list_w, row_h)),
                    item.id,
                    idx,
                    drag_text,
                    drag_file,
                    idx == sel_idx,
                    pal,
                    on_select.clone(),
                    on_activate.clone(),
                    on_menu.clone(),
                    mtm,
                );
                self.populate_vertical_row(&card, item, idx, list_w, now, lang, pal, mtm);
                self.list_doc.addSubview(&card);
                self.card_views.borrow_mut().push(card);
                y += row_h + gap;
            }
            self.list_doc.setFrame(CGRect::new(
                CGPoint::ZERO,
                CGSize::new(list_w, y.max(self.list_scroll.frame().size.height)),
            ));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn populate_vertical_row(
        &self,
        card: &NSView,
        item: &ClipItem,
        idx: usize,
        w: f64,
        now: i64,
        lang: Lang,
        pal: ThemePalette,
        mtm: MainThreadMarker,
    ) {
        let mut text_x = 12.0;

        match item.kind {
            ClipKind::Color => {
                if let Some(c) = item.parsed_color() {
                    let swatch = FlippedView::new(
                        CGRect::new(CGPoint::new(10.0, 13.0), CGSize::new(36.0, 36.0)),
                        mtm,
                    );
                    swatch.setWantsLayer(true);
                    if let Some(l) = swatch.layer() {
                        l.setBackgroundColor(Some(&ns_color_from_parsed(c).CGColor()));
                        l.setCornerRadius(8.0);
                        l.setMasksToBounds(true);
                    }
                    set_view_border(&swatch, pal.window_border.0, pal.window_border.1, pal.window_border.2, 0.35, 1.0);
                    card.addSubview(&swatch);
                    text_x = 56.0;
                }
            }
            ClipKind::Image => {
                let iv = NSImageView::initWithFrame(
                    mtm.alloc::<NSImageView>(),
                    CGRect::new(CGPoint::new(10.0, 9.0), CGSize::new(44.0, 44.0)),
                );
                iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
                iv.setWantsLayer(true);
                if let Some(l) = iv.layer() {
                    l.setCornerRadius(7.0);
                    l.setMasksToBounds(true);
                }
                if let Some(img) = self.load_thumbnail_image(item) {
                    iv.setImage(Some(&img));
                }
                card.addSubview(&iv);
                text_x = 64.0;
            }
            ClipKind::File => {
                if let Some(first) = item.file_paths.first() {
                    let iv = NSImageView::initWithFrame(
                        mtm.alloc::<NSImageView>(),
                        CGRect::new(CGPoint::new(10.0, 13.0), CGSize::new(34.0, 34.0)),
                    );
                    iv.setImage(Some(&icon_for_file_path(first)));
                    card.addSubview(&iv);
                    text_x = 52.0;
                }
            }
            _ => {
                if let Some(icon) = self.load_app_icon(&item.source_bundle_id) {
                    let iv = NSImageView::initWithFrame(
                        mtm.alloc::<NSImageView>(),
                        CGRect::new(CGPoint::new(10.0, 15.0), CGSize::new(30.0, 30.0)),
                    );
                    iv.setImage(Some(&icon));
                    card.addSubview(&iv);
                    text_x = 48.0;
                }
            }
        }

        let right_reserve = if idx < 9 { 42.0 } else { 14.0 };
        let title_w = (w - text_x - right_reserve).max(80.0);

        let prefix = if item.is_pinned { "★ " } else { "" };
        let title_text = format!("{prefix}{}", item.display_title());
        let title_lbl = make_label(
            &title_text,
            CGRect::new(CGPoint::new(text_x, 10.0), CGSize::new(title_w, 19.0)),
            13.0,
            unsafe { NSFontWeightMedium },
            &ThemePalette::color(pal.text_primary),
            mtm,
        );
        card.addSubview(&title_lbl);

        let mut meta_parts = Vec::new();
        if !item.note.trim().is_empty() && item.kind != ClipKind::Image {
            meta_parts.push(truncate_chars(item.plain_text.trim(), 22));
        }
        if item.kind == ClipKind::Image && !item.ocr_text.trim().is_empty() {
            meta_parts.push(format!("OCR: {}", truncate_chars(item.ocr_text.trim(), 20)));
        } else if item.kind == ClipKind::Link {
            if let Some(host) = extract_url_host(&item.plain_text) {
                meta_parts.push(host);
            }
        } else if item.kind == ClipKind::File && item.missing_files_count() > 0 {
            meta_parts.push(lang.t("⚠ 原文件已移除", "⚠ File missing").to_string());
        } else if !item.source_app_name.is_empty() {
            meta_parts.push(item.source_app_name.clone());
        }
        meta_parts.push(lang.format_relative_time(item.last_used_at, now));
        if item.kind == ClipKind::Rtf {
            meta_parts.push("RTF".to_string());
        }

        let sub_lbl = make_label(
            &meta_parts.join(" · "),
            CGRect::new(CGPoint::new(text_x, 34.0), CGSize::new(title_w, 16.0)),
            11.0,
            unsafe { NSFontWeightRegular },
            &ThemePalette::color(pal.text_secondary),
            mtm,
        );
        card.addSubview(&sub_lbl);

        if idx < 9 {
            let badge = make_label(
                &format!("⌘{}", idx + 1),
                CGRect::new(CGPoint::new(w - 38.0, 21.0), CGSize::new(30.0, 18.0)),
                10.5,
                unsafe { NSFontWeightMedium },
                &ThemePalette::color(pal.text_tertiary),
                mtm,
            );
            badge.setAlignment(NSTextAlignment::Right);
            card.addSubview(&badge);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn populate_horizontal_card(
        &self,
        card: &NSView,
        item: &ClipItem,
        idx: usize,
        w: f64,
        h: f64,
        now: i64,
        lang: Lang,
        pal: ThemePalette,
        mtm: MainThreadMarker,
    ) {
        let header = FlippedView::new(CGRect::new(CGPoint::ZERO, CGSize::new(w, 36.0)), mtm);
        let alpha = if pal.is_dark { 0.34 } else { 0.22 };
        let (hr, hg, hb, ha) = match item.kind {
            ClipKind::Image => (0.20, 0.56, 0.88, alpha),
            ClipKind::Link => (0.18, 0.68, 0.54, alpha),
            ClipKind::File => (0.84, 0.56, 0.16, alpha),
            ClipKind::Color => (0.58, 0.34, 0.84, alpha),
            _ => pal.surface_pill,
        };
        set_view_bg(&header, hr, hg, hb, ha, 0.0);

        if let Some(icon) = self.load_app_icon(&item.source_bundle_id) {
            let iv = NSImageView::initWithFrame(
                mtm.alloc::<NSImageView>(),
                CGRect::new(CGPoint::new(10.0, 8.0), CGSize::new(20.0, 20.0)),
            );
            iv.setImage(Some(&icon));
            header.addSubview(&iv);
        }
        let app_text = if !item.source_app_name.is_empty() {
            item.source_app_name.clone()
        } else {
            lang.kind_label(item.kind).to_string()
        };
        let app_lbl = make_label(
            &format!("{}{app_text}", if item.is_pinned { "★ " } else { "" }),
            CGRect::new(CGPoint::new(36.0, 9.0), CGSize::new(w - 94.0, 18.0)),
            12.0,
            unsafe { NSFontWeightSemibold },
            &ThemePalette::color(pal.text_primary),
            mtm,
        );
        header.addSubview(&app_lbl);

        let time_lbl = make_label(
            &lang.format_relative_time(item.last_used_at, now),
            CGRect::new(CGPoint::new(w - 64.0, 10.0), CGSize::new(54.0, 16.0)),
            10.5,
            unsafe { NSFontWeightRegular },
            &ThemePalette::color(pal.text_secondary),
            mtm,
        );
        time_lbl.setAlignment(NSTextAlignment::Right);
        header.addSubview(&time_lbl);
        card.addSubview(&header);

        let body_y = 44.0;
        let body_h = (h - body_y - 28.0).max(60.0);
        match item.kind {
            ClipKind::Image => {
                let iv = NSImageView::initWithFrame(
                    mtm.alloc::<NSImageView>(),
                    CGRect::new(CGPoint::new(10.0, body_y), CGSize::new(w - 20.0, body_h)),
                );
                iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
                iv.setWantsLayer(true);
                if let Some(l) = iv.layer() {
                    l.setCornerRadius(8.0);
                    l.setMasksToBounds(true);
                }
                if let Some(img) = self.load_thumbnail_image(item) {
                    iv.setImage(Some(&img));
                }
                card.addSubview(&iv);
            }
            ClipKind::Color => {
                if let Some(c) = item.parsed_color() {
                    let swatch = FlippedView::new(
                        CGRect::new(
                            CGPoint::new(12.0, body_y),
                            CGSize::new(w - 24.0, (body_h - 26.0).max(40.0)),
                        ),
                        mtm,
                    );
                    swatch.setWantsLayer(true);
                    if let Some(l) = swatch.layer() {
                        l.setBackgroundColor(Some(&ns_color_from_parsed(c).CGColor()));
                        l.setCornerRadius(10.0);
                        l.setMasksToBounds(true);
                    }
                    card.addSubview(&swatch);
                    let hex_lbl = make_label(
                        item.plain_text.trim(),
                        CGRect::new(
                            CGPoint::new(12.0, body_y + body_h - 22.0),
                            CGSize::new(w - 24.0, 18.0),
                        ),
                        12.5,
                        unsafe { NSFontWeightSemibold },
                        &ThemePalette::color(pal.text_primary),
                        mtm,
                    );
                    card.addSubview(&hex_lbl);
                }
            }
            _ => {
                let body_text = if !item.note.trim().is_empty() {
                    format!("{}\n{}", item.note.trim(), truncate_chars(&item.plain_text, 240))
                } else {
                    truncate_chars(&item.plain_text, 280)
                };
                let lbl = make_multiline_label(
                    &body_text,
                    CGRect::new(CGPoint::new(12.0, body_y), CGSize::new(w - 24.0, body_h)),
                    12.5,
                    unsafe { NSFontWeightRegular },
                    &ThemePalette::color(pal.text_primary),
                    6,
                    mtm,
                );
                card.addSubview(&lbl);
            }
        }

        let foot_text = if item.kind == ClipKind::Image {
            if !item.ocr_text.trim().is_empty() {
                format!(
                    "{}×{} · {}",
                    item.width,
                    item.height,
                    lang.t("已识别文字", "OCR Indexed")
                )
            } else {
                format!("{}×{} · {}", item.width, item.height, format_byte_size(item.byte_size))
            }
        } else {
            match lang {
                Lang::Zh => format!("{} 字符", item.plain_text.chars().count()),
                Lang::En => format!("{} chars", item.plain_text.chars().count()),
            }
        };
        let fl = make_label(
            &foot_text,
            CGRect::new(CGPoint::new(12.0, h - 22.0), CGSize::new(w - 52.0, 16.0)),
            10.5,
            unsafe { NSFontWeightRegular },
            &ThemePalette::color(pal.text_tertiary),
            mtm,
        );
        card.addSubview(&fl);

        if idx < 9 {
            let kb = make_label(
                &format!("⌘{}", idx + 1),
                CGRect::new(CGPoint::new(w - 38.0, h - 22.0), CGSize::new(28.0, 16.0)),
                10.5,
                unsafe { NSFontWeightMedium },
                &ThemePalette::color(pal.text_tertiary),
                mtm,
            );
            kb.setAlignment(NSTextAlignment::Right);
            card.addSubview(&kb);
        }
    }

    fn rebuild_preview(&self, mtm: MainThreadMarker) {
        self.dispatch_table.borrow_mut().clear(ButtonRegion::Preview);
        if self.edit_mode.get() {
            if let Some(tv) = self.inline_text_view.borrow().as_ref() {
                *self.draft.borrow_mut() = Some(tv.string().to_string());
            }
        } else {
            self.draft.borrow_mut().take();
        }
        clear_subviews(&self.preview_pane);
        *self.inline_text_view.borrow_mut() = None;

        if self.layout_mode.get() != LayoutMode::VerticalSplit {
            return;
        }
        let lang = self.lang.get();
        let pal = self.palette(mtm);
        let w = self.preview_pane.frame().size.width;
        let h = self.preview_pane.frame().size.height;

        let Some(item) = self.selected_item() else {
            // Balanced preview empty state instead of a blank void box
            let cy = (h * 0.40).max(60.0);
            if let Some(img) = sf_symbol("sparkles.rectangle.stack", 28.0) {
                img.setTemplate(true);
                let iv = NSImageView::initWithFrame(
                    mtm.alloc::<NSImageView>(),
                    CGRect::new(CGPoint::new((w - 32.0) * 0.5, cy - 38.0), CGSize::new(32.0, 32.0)),
                );
                iv.setContentTintColor(Some(&ThemePalette::color(pal.text_tertiary)));
                iv.setImage(Some(&img));
                self.preview_pane.addSubview(&iv);
            }
            let t = make_label(
                lang.t("详情与预览区", "Preview & Actions"),
                CGRect::new(CGPoint::new(20.0, cy + 2.0), CGSize::new(w - 40.0, 20.0)),
                13.5,
                unsafe { NSFontWeightSemibold },
                &ThemePalette::color(pal.text_secondary),
                mtm,
            );
            t.setAlignment(NSTextAlignment::Center);
            self.preview_pane.addSubview(&t);

            let desc = make_multiline_label(
                lang.t(
                    "单击左侧条目可在此查看全文、大图与 Vision 离线 OCR 文字\n双击条目或按 ⏎ 立即粘贴 · 按住条目可直接拖出到其他应用",
                    "Click an item on the left to inspect text, images & Vision OCR\nDouble-click or press ⏎ to paste · Drag cards into any app",
                ),
                CGRect::new(CGPoint::new(24.0, cy + 28.0), CGSize::new(w - 48.0, 42.0)),
                11.5,
                unsafe { NSFontWeightRegular },
                &ThemePalette::color(pal.text_tertiary),
                3,
                mtm,
            );
            desc.setAlignment(NSTextAlignment::Center);
            self.preview_pane.addSubview(&desc);
            return;
        };

        let draft = self.draft.borrow().clone();
        let editor_text = draft.as_deref().unwrap_or(&item.plain_text);
        let pad = 14.0;
        let now = now_unix_secs();
        let mut y = 12.0;

        if let Some(icon) = self.load_app_icon(&item.source_bundle_id) {
            let iv = NSImageView::initWithFrame(
                mtm.alloc::<NSImageView>(),
                CGRect::new(CGPoint::new(pad, y), CGSize::new(22.0, 22.0)),
            );
            iv.setImage(Some(&icon));
            self.preview_pane.addSubview(&iv);
        }
        let header_title = format!(
            "{} · {}",
            if item.source_app_name.is_empty() {
                lang.kind_label(item.kind)
            } else {
                &item.source_app_name
            },
            lang.format_relative_time(item.last_used_at, now)
        );
        let hl = make_label(
            &header_title,
            CGRect::new(CGPoint::new(pad + 28.0, y + 2.0), CGSize::new((w - 258.0).max(80.0), 18.0)),
            12.0,
            unsafe { NSFontWeightSemibold },
            &ThemePalette::color(pal.text_primary),
            mtm,
        );
        self.preview_pane.addSubview(&hl);

        // Header action buttons (right to left)
        let mut rx = w - pad;
        if self.edit_mode.get() {
            let cancel = make_pill_button(
                lang.t("取消", "Cancel"),
                CGRect::new(CGPoint::new(rx - 48.0, y), CGSize::new(48.0, 24.0)),
                pal.surface_pill,
                &ThemePalette::color(pal.text_primary),
                11.0,
                unsafe { NSFontWeightMedium },
                6.0,
                mtm,
            );
            self.bind_btn(ButtonRegion::Preview, &cancel, TargetPayload::CancelInlineEdit);
            self.preview_pane.addSubview(&cancel);
            rx -= 54.0;

            let save = make_pill_button(
                lang.t("保存", "Save"),
                CGRect::new(CGPoint::new(rx - 48.0, y), CGSize::new(48.0, 24.0)),
                pal.surface_pill,
                &ThemePalette::color(pal.text_primary),
                11.0,
                unsafe { NSFontWeightSemibold },
                6.0,
                mtm,
            );
            self.bind_btn(ButtonRegion::Preview, &save, TargetPayload::SaveInlineEdit { and_paste: false });
            self.preview_pane.addSubview(&save);
            rx -= 54.0;

            let sp_w = match lang {
                Lang::Zh => 76.0,
                Lang::En => 88.0,
            };
            let save_paste = make_pill_button(
                lang.t("保存并粘贴", "Save & Paste"),
                CGRect::new(CGPoint::new(rx - sp_w, y), CGSize::new(sp_w, 24.0)),
                pal.accent_bg,
                &NSColor::whiteColor(),
                11.0,
                unsafe { NSFontWeightSemibold },
                6.0,
                mtm,
            );
            self.bind_btn(ButtonRegion::Preview, &save_paste, TargetPayload::SaveInlineEdit { and_paste: true });
            self.preview_pane.addSubview(&save_paste);
        } else {
            // Primary Paste / Copy CTA button
            let primary_lbl = if self.auto_paste_enabled.get() && self.tcc_trusted.get() {
                lang.t("粘贴", "Paste")
            } else {
                lang.t("复制", "Copy")
            };
            let primary_btn = make_pill_button(
                primary_lbl,
                CGRect::new(CGPoint::new(rx - 52.0, y), CGSize::new(52.0, 24.0)),
                pal.accent_bg,
                &NSColor::whiteColor(),
                11.0,
                unsafe { NSFontWeightSemibold },
                6.0,
                mtm,
            );
            self.bind_btn(ButtonRegion::Preview,
                &primary_btn,
                TargetPayload::Action(HistoryAction::ActivateItem {
                    id: item.id,
                    shift_pressed: false,
                    copy_only: false,
                }),
            );
            self.preview_pane.addSubview(&primary_btn);
            rx -= 58.0;

            let note_lbl = if item.note.trim().is_empty() {
                lang.t("备注", "Note")
            } else {
                lang.t("改备注", "Note")
            };
            let note_btn = make_pill_button(
                note_lbl,
                CGRect::new(CGPoint::new(rx - 48.0, y), CGSize::new(48.0, 24.0)),
                pal.surface_pill,
                &ThemePalette::color(pal.text_primary),
                11.0,
                unsafe { NSFontWeightMedium },
                6.0,
                mtm,
            );
            self.bind_btn(ButtonRegion::Preview,
                &note_btn,
                TargetPayload::Action(HistoryAction::PromptNote(item.id)),
            );
            self.preview_pane.addSubview(&note_btn);
            rx -= 54.0;

            if item.is_text_editable() {
                let edit_btn = make_pill_button(
                    lang.t("编辑", "Edit"),
                    CGRect::new(CGPoint::new(rx - 46.0, y), CGSize::new(46.0, 24.0)),
                    pal.surface_pill,
                    &ThemePalette::color(pal.text_primary),
                    11.0,
                    unsafe { NSFontWeightMedium },
                    6.0,
                    mtm,
                );
                self.bind_btn(ButtonRegion::Preview, &edit_btn, TargetPayload::EnterInlineEdit);
                self.preview_pane.addSubview(&edit_btn);
                rx -= 52.0;
            } else if item.kind == ClipKind::Image {
                let save_btn = make_pill_button(
                    lang.t("另存为", "Save"),
                    CGRect::new(CGPoint::new(rx - 52.0, y), CGSize::new(52.0, 24.0)),
                    pal.surface_pill,
                    &ThemePalette::color(pal.text_primary),
                    11.0,
                    unsafe { NSFontWeightMedium },
                    6.0,
                    mtm,
                );
                self.bind_btn(ButtonRegion::Preview,
                    &save_btn,
                    TargetPayload::Action(HistoryAction::SaveImageAs(item.id)),
                );
                self.preview_pane.addSubview(&save_btn);
                rx -= 58.0;
            } else if item.kind == ClipKind::File
                && let Some(first) = item.file_paths.first() {
                    let reveal = make_pill_button(
                        lang.t("Finder", "Reveal"),
                        CGRect::new(CGPoint::new(rx - 56.0, y), CGSize::new(56.0, 24.0)),
                        pal.surface_pill,
                        &ThemePalette::color(pal.text_primary),
                        11.0,
                        unsafe { NSFontWeightMedium },
                        6.0,
                        mtm,
                    );
                    self.bind_btn(ButtonRegion::Preview,
                        &reveal,
                        TargetPayload::Action(HistoryAction::RevealInFinder(first.clone())),
                    );
                    self.preview_pane.addSubview(&reveal);
                    rx -= 62.0;
                }

            let pin_fg = if item.is_pinned {
                ThemePalette::color(pal.amber_text)
            } else {
                ThemePalette::color(pal.text_primary)
            };
            let pin_btn = make_pill_button(
                if item.is_pinned {
                    lang.t("已置顶", "Pinned")
                } else {
                    lang.t("置顶", "Pin")
                },
                CGRect::new(CGPoint::new(rx - 50.0, y), CGSize::new(50.0, 24.0)),
                if item.is_pinned {
                    pal.amber_bg
                } else {
                    pal.surface_pill
                },
                &pin_fg,
                11.0,
                unsafe { NSFontWeightMedium },
                6.0,
                mtm,
            );
            self.bind_btn(ButtonRegion::Preview,
                &pin_btn,
                TargetPayload::Action(HistoryAction::TogglePinItem(item.id)),
            );
            self.preview_pane.addSubview(&pin_btn);
        }

        y += 32.0;

        if !item.note.trim().is_empty() {
            let note_bar = FlippedView::new(
                CGRect::new(CGPoint::new(pad, y), CGSize::new(w - pad * 2.0, 26.0)),
                mtm,
            );
            set_view_bg(
                &note_bar,
                pal.accent_soft_bg.0,
                pal.accent_soft_bg.1,
                pal.accent_soft_bg.2,
                pal.accent_soft_bg.3,
                7.0,
            );
            let nl = make_label(
                &format!("{}{}", lang.t("备注：", "Note: "), item.note.trim()),
                CGRect::new(CGPoint::new(10.0, 4.0), CGSize::new(w - pad * 2.0 - 20.0, 18.0)),
                12.0,
                unsafe { NSFontWeightMedium },
                &ThemePalette::color(pal.accent_text),
                mtm,
            );
            note_bar.addSubview(&nl);
            self.preview_pane.addSubview(&note_bar);
            y += 32.0;
        }

        let footer_reserve = 28.0;
        let body_h = (h - y - footer_reserve - 6.0).max(80.0);

        match item.kind {
            ClipKind::Image => {
                let ocr_box_h = 114.0_f64.min(body_h * 0.40);
                let img_h = (body_h - ocr_box_h - 10.0).max(80.0);

                let iv = NSImageView::initWithFrame(
                    mtm.alloc::<NSImageView>(),
                    CGRect::new(CGPoint::new(pad, y), CGSize::new(w - pad * 2.0, img_h)),
                );
                iv.setImageScaling(NSImageScaling::ScaleProportionallyDown);
                iv.setWantsLayer(true);
                if let Some(l) = iv.layer() {
                    l.setCornerRadius(8.0);
                    l.setMasksToBounds(true);
                }
                if let Some(img) = self.load_full_image(&item) {
                    iv.setImage(Some(&img));
                }
                self.preview_pane.addSubview(&iv);

                let ocr_y = y + img_h + 8.0;
                let ocr_box = FlippedView::new(
                    CGRect::new(CGPoint::new(pad, ocr_y), CGSize::new(w - pad * 2.0, ocr_box_h)),
                    mtm,
                );
                set_view_bg(
                    &ocr_box,
                    pal.surface_subtle.0,
                    pal.surface_subtle.1,
                    pal.surface_subtle.2,
                    pal.surface_subtle.3,
                    8.0,
                );
                set_view_border(
                    &ocr_box,
                    pal.surface_card_border.0,
                    pal.surface_card_border.1,
                    pal.surface_card_border.2,
                    pal.surface_card_border.3,
                    0.5,
                );

                let ocr_header_txt = match item.ocr_status {
                    OcrStatus::Pending => lang.t("Vision 离线 OCR：后台识别中…", "Vision OCR: Recognizing…"),
                    OcrStatus::Done if !item.ocr_text.trim().is_empty() => lang.t(
                        "Vision 离线 OCR（可直接框选复制）",
                        "Vision OCR (Selectable Text)",
                    ),
                    OcrStatus::Done => lang.t("Vision 离线 OCR：未检测到文字", "Vision OCR: No text detected"),
                    OcrStatus::Failed => lang.t("Vision 离线 OCR：识别失败", "Vision OCR: Failed"),
                    OcrStatus::NotApplicable => lang.t("Vision 离线 OCR：已关闭", "Vision OCR: Disabled"),
                };
                let ohl = make_label(
                    ocr_header_txt,
                    CGRect::new(CGPoint::new(10.0, 6.0), CGSize::new(w - pad * 2.0 - 118.0, 16.0)),
                    10.5,
                    unsafe { NSFontWeightSemibold },
                    &ThemePalette::color(pal.accent_text),
                    mtm,
                );
                ocr_box.addSubview(&ohl);

                if !item.ocr_text.trim().is_empty() {
                    let copy_ocr = make_pill_button(
                        lang.t("复制图中文字", "Copy OCR Text"),
                        CGRect::new(
                            CGPoint::new(w - pad * 2.0 - 98.0, 4.0),
                            CGSize::new(90.0, 20.0),
                        ),
                        pal.accent_bg,
                        &NSColor::whiteColor(),
                        10.5,
                        unsafe { NSFontWeightMedium },
                        5.0,
                        mtm,
                    );
                    self.bind_btn(ButtonRegion::Preview,
                        &copy_ocr,
                        TargetPayload::Action(HistoryAction::CopyOcrText(item.id)),
                    );
                    ocr_box.addSubview(&copy_ocr);

                    let ocr_sv = make_scrollable_text_view(
                        CGRect::new(
                            CGPoint::new(6.0, 26.0),
                            CGSize::new(w - pad * 2.0 - 12.0, (ocr_box_h - 32.0).max(32.0)),
                        ),
                        &item.ocr_text,
                        false,
                        pal,
                        mtm,
                    );
                    ocr_box.addSubview(&ocr_sv.0);
                }
                self.preview_pane.addSubview(&ocr_box);
            }
            ClipKind::Color => {
                if let Some(c) = item.parsed_color() {
                    let swatch = FlippedView::new(
                        CGRect::new(CGPoint::new(pad, y), CGSize::new(w - pad * 2.0, 110.0)),
                        mtm,
                    );
                    swatch.setWantsLayer(true);
                    if let Some(l) = swatch.layer() {
                        l.setBackgroundColor(Some(&ns_color_from_parsed(c).CGColor()));
                        l.setCornerRadius(12.0);
                        l.setMasksToBounds(true);
                    }
                    set_view_border(
                        &swatch,
                        pal.window_border.0,
                        pal.window_border.1,
                        pal.window_border.2,
                        0.28,
                        1.0,
                    );
                    self.preview_pane.addSubview(&swatch);

                    let info = format!(
                        "{}{}\nHEX: {}\nRGB: rgb({}, {}, {})",
                        lang.t("原始值：", "Value: "),
                        item.plain_text.trim(),
                        c.hex_string(),
                        c.r,
                        c.g,
                        c.b
                    );
                    let (sv, tv) = make_scrollable_text_view(
                        CGRect::new(
                            CGPoint::new(pad, y + 122.0),
                            CGSize::new(w - pad * 2.0, (body_h - 122.0).max(60.0)),
                        ),
                        if self.edit_mode.get() {
                            editor_text
                        } else {
                            &info
                        },
                        self.edit_mode.get(),
                        pal,
                        mtm,
                    );
                    self.preview_pane.addSubview(&sv);
                    if self.edit_mode.get() {
                        if let Some(win) = tv.window() { win.makeFirstResponder(Some(&tv)); }
                        *self.inline_text_view.borrow_mut() = Some(tv);
                    }
                }
            }
            _ => {
                let mut text_y = y;
                let mut text_h = body_h;
                if item.kind == ClipKind::Link && !self.edit_mode.get() {
                    let open_btn = make_pill_button(
                        lang.t("在默认浏览器中打开链接 ↗", "Open in Browser ↗"),
                        CGRect::new(CGPoint::new(pad, text_y), CGSize::new(186.0, 24.0)),
                        pal.green_bg,
                        &ThemePalette::color(pal.green_text),
                        11.5,
                        unsafe { NSFontWeightMedium },
                        7.0,
                        mtm,
                    );
                    self.bind_btn(ButtonRegion::Preview,
                        &open_btn,
                        TargetPayload::Action(HistoryAction::OpenUrl(item.plain_text.clone())),
                    );
                    self.preview_pane.addSubview(&open_btn);
                    text_y += 32.0;
                    text_h = (text_h - 32.0).max(60.0);
                }

                let (sv, tv) = make_scrollable_text_view(
                    CGRect::new(CGPoint::new(pad, text_y), CGSize::new(w - pad * 2.0, text_h)),
                    editor_text,
                    self.edit_mode.get(),
                    pal,
                    mtm,
                );
                self.preview_pane.addSubview(&sv);
                if self.edit_mode.get() {
                    set_view_border(
                        &sv,
                        pal.surface_selected_border.0,
                        pal.surface_selected_border.1,
                        pal.surface_selected_border.2,
                        pal.surface_selected_border.3,
                        1.5,
                    );
                    if let Some(win) = self.preview_pane.window() {
                        win.makeFirstResponder(Some(&tv));
                    }
                    *self.inline_text_view.borrow_mut() = Some(tv);
                }
            }
        }

        let meta_str = match (lang, item.kind) {
            (Lang::Zh, ClipKind::Image) => format!(
                "{} × {} px · {} · 复制 {} 次",
                item.width,
                item.height,
                format_byte_size(item.byte_size),
                item.copy_count
            ),
            (Lang::En, ClipKind::Image) => format!(
                "{} × {} px · {} · {}× copied",
                item.width,
                item.height,
                format_byte_size(item.byte_size),
                item.copy_count
            ),
            (Lang::Zh, ClipKind::File) => format!(
                "{} 个路径{} · 复制 {} 次",
                item.file_paths.len(),
                if item.missing_files_count() > 0 {
                    "（部分已失效）"
                } else {
                    ""
                },
                item.copy_count
            ),
            (Lang::En, ClipKind::File) => format!(
                "{} path(s){} · {}× copied",
                item.file_paths.len(),
                if item.missing_files_count() > 0 {
                    " (missing)"
                } else {
                    ""
                },
                item.copy_count
            ),
            (Lang::Zh, _) => format!(
                "{} 字符 · {} 行 · {} · 复制 {} 次",
                item.plain_text.chars().count(),
                item.plain_text.lines().count().max(1),
                format_byte_size(item.byte_size),
                item.copy_count
            ),
            (Lang::En, _) => format!(
                "{} chars · {} lines · {} · {}× copied",
                item.plain_text.chars().count(),
                item.plain_text.lines().count().max(1),
                format_byte_size(item.byte_size),
                item.copy_count
            ),
        };
        let ml = make_label(
            &meta_str,
            CGRect::new(CGPoint::new(pad, h - 24.0), CGSize::new(w - pad * 2.0, 16.0)),
            10.5,
            unsafe { NSFontWeightRegular },
            &ThemePalette::color(pal.text_tertiary),
            mtm,
        );
        self.preview_pane.addSubview(&ml);
    }

    fn build_context_menu(&self, item_id: i64, mtm: MainThreadMarker) -> Retained<NSMenu> {
        let menu = NSMenu::initWithTitle(mtm.alloc::<NSMenu>(), &NSString::from_str(""));
        let Some(item) = self.items.borrow().iter().find(|i| i.id == item_id).cloned() else {
            return menu;
        };
        let lang = self.lang.get();
        self.menu_table.borrow_mut().clear();

        let add_item = |m: &NSMenu, title: &str, action: HistoryAction| {
            let mut tbl = self.menu_table.borrow_mut();
            let tag = tbl.len() as isize;
            tbl.push(action);
            drop(tbl);
            let mi = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    mtm.alloc::<NSMenuItem>(),
                    &NSString::from_str(title),
                    Some(sel!(onTagAction:)),
                    &NSString::from_str(""),
                )
            };
            mi.setTag(tag);
            unsafe {
                mi.setTarget(Some(&self.menu_target));
            }
            m.addItem(&mi);
        };

        add_item(
            &menu,
            lang.t("粘贴 / 选用", "Paste / Use"),
            HistoryAction::ActivateItem {
                id: item.id,
                shift_pressed: false,
                copy_only: false,
            },
        );
        if item.kind == ClipKind::Rtf {
            let alt_title = if self.plain_text_default.get() {
                lang.t("保留富文本格式粘贴", "Paste with Rich Formatting")
            } else {
                lang.t("以纯文本粘贴", "Paste as Plain Text")
            };
            add_item(
                &menu,
                alt_title,
                HistoryAction::ActivateItem {
                    id: item.id,
                    shift_pressed: true,
                    copy_only: false,
                },
            );
        }
        add_item(
            &menu,
            lang.t("仅复制到剪贴板", "Copy Only"),
            HistoryAction::ActivateItem {
                id: item.id,
                shift_pressed: false,
                copy_only: true,
            },
        );
        menu.addItem(&NSMenuItem::separatorItem(mtm));

        if item.is_text_editable() {
            add_item(
                &menu,
                lang.t("在线编辑文本…", "Edit Text…"),
                HistoryAction::PromptEditDialog(item.id),
            );

            let qa_parent = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    mtm.alloc::<NSMenuItem>(),
                    &NSString::from_str(lang.t("快捷加工并粘贴", "Quick Actions")),
                    None,
                    &NSString::from_str(""),
                )
            };
            let qa_sub = NSMenu::initWithTitle(mtm.alloc::<NSMenu>(), &NSString::from_str(""));
            for &qa in TextQuickAction::ALL {
                add_item(
                    &qa_sub,
                    qa.label_i18n(lang),
                    HistoryAction::ApplyQuickAction {
                        id: item.id,
                        action: qa,
                    },
                );
            }
            qa_parent.setSubmenu(Some(&qa_sub));
            menu.addItem(&qa_parent);
        }

        if item.kind == ClipKind::Image {
            add_item(
                &menu,
                lang.t("提取并复制图中文字 (OCR)", "Copy Text from Image (OCR)"),
                HistoryAction::CopyOcrText(item.id),
            );
            add_item(
                &menu,
                lang.t("图片另存为…", "Save Image As…"),
                HistoryAction::SaveImageAs(item.id),
            );
        }
        if item.kind == ClipKind::Link {
            add_item(
                &menu,
                lang.t("在默认浏览器中打开", "Open in Default Browser"),
                HistoryAction::OpenUrl(item.plain_text.clone()),
            );
        }
        if item.kind == ClipKind::File
            && let Some(first) = item.file_paths.first() {
                add_item(
                    &menu,
                    lang.t("在 Finder 中显示", "Reveal in Finder"),
                    HistoryAction::RevealInFinder(first.clone()),
                );
            }

        menu.addItem(&NSMenuItem::separatorItem(mtm));
        add_item(
            &menu,
            lang.t("添加 / 修改备注…", "Add / Edit Note…"),
            HistoryAction::PromptNote(item.id),
        );
        add_item(
            &menu,
            if item.is_pinned {
                lang.t("取消置顶", "Unpin")
            } else {
                lang.t("置顶此条", "Pin Item")
            },
            HistoryAction::TogglePinItem(item.id),
        );
        add_item(
            &menu,
            lang.t("加入连续粘贴队列", "Add to Paste Stack"),
            HistoryAction::AddToPasteStack(item.id),
        );

        let pb_parent = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                mtm.alloc::<NSMenuItem>(),
                &NSString::from_str(lang.t("加入分组收藏夹", "Add to Pinboard")),
                None,
                &NSString::from_str(""),
            )
        };
        let pb_sub = NSMenu::initWithTitle(mtm.alloc::<NSMenu>(), &NSString::from_str(""));
        for pb in self.pinboards.borrow().iter() {
            let member = item.pinboard_ids.contains(&pb.id);
            let title = if member {
                format!("✓ {}", pb.name)
            } else {
                pb.name.clone()
            };
            add_item(
                &pb_sub,
                &title,
                HistoryAction::ToggleItemPinboard {
                    item_id: item.id,
                    pinboard_id: pb.id,
                    currently_member: member,
                },
            );
        }
        if !self.pinboards.borrow().is_empty() {
            pb_sub.addItem(&NSMenuItem::separatorItem(mtm));
        }
        add_item(
            &pb_sub,
            lang.t("新建分组…", "New Pinboard…"),
            HistoryAction::PromptCreatePinboard,
        );
        pb_parent.setSubmenu(Some(&pb_sub));
        menu.addItem(&pb_parent);

        menu.addItem(&NSMenuItem::separatorItem(mtm));
        if !item.source_bundle_id.is_empty() {
            let app_label = if item.source_app_name.is_empty() {
                &item.source_bundle_id
            } else {
                &item.source_app_name
            };
            let ig_title = match lang {
                Lang::Zh => format!("忽略来自「{app_label}」的复制"),
                Lang::En => format!("Ignore copies from “{app_label}”"),
            };
            add_item(
                &menu,
                &ig_title,
                HistoryAction::IgnoreSourceApp {
                    bundle_id: item.source_bundle_id.clone(),
                    app_name: app_label.to_string(),
                },
            );
        }
        add_item(
            &menu,
            lang.t("删除此条", "Delete Item"),
            HistoryAction::DeleteItem(item.id),
        );
        menu
    }

    fn drag_payload_for(&self, item: &ClipItem) -> (Option<String>, Vec<String>) {
        match item.kind {
            ClipKind::Image => {
                let path = item.blob_hash.as_deref().and_then(|hash| {
                    let ext = item.blob_ext.as_deref().unwrap_or("png");
                    self.blobs.blob_path(hash, ext).ok().map(|path| path.to_string_lossy().into_owned())
                });
                let ocr = if item.ocr_text.trim().is_empty() {
                    None
                } else {
                    Some(item.ocr_text.clone())
                };
                (ocr, path.into_iter().collect())
            }
            ClipKind::File => (
                Some(item.plain_text.clone()),
                item.file_paths.clone(),
            ),
            _ => (Some(item.plain_text.clone()), Vec::new()),
        }
    }

    fn load_thumbnail_image(&self, item: &ClipItem) -> Option<Retained<NSImage>> {
        let hash = item.blob_hash.as_deref()?;
        let key = format!("t:{hash}");
        if let Some(img) = self.image_cache.borrow().get(&key) {
            return Some(img.clone());
        }
        let bytes = self
            .blobs
            .read_thumb(hash)
            .ok()
            .or_else(|| {
                let ext = item.blob_ext.as_deref().unwrap_or("png");
                self.blobs.read_blob(hash, ext).ok()
            })?;
        let data = NSData::with_bytes(&bytes);
        let img = NSImage::initWithData(NSImage::alloc(), &data)?;
        let mut cache = self.image_cache.borrow_mut();
        if cache.len() > 80 {
            cache.clear();
        }
        cache.insert(key, img.clone());
        Some(img)
    }

    fn load_full_image(&self, item: &ClipItem) -> Option<Retained<NSImage>> {
        let hash = item.blob_hash.as_deref()?;
        let ext = item.blob_ext.as_deref().unwrap_or("png");
        let bytes = self.blobs.read_blob(hash, ext).ok()?;
        let data = NSData::with_bytes(&bytes);
        NSImage::initWithData(NSImage::alloc(), &data)
    }

    fn load_app_icon(&self, bundle_id: &str) -> Option<Retained<NSImage>> {
        if bundle_id.is_empty() {
            return None;
        }
        if let Some(img) = self.icon_cache.borrow().get(bundle_id) {
            return Some(img.clone());
        }
        let icon = icon_for_bundle_id(bundle_id)?;
        let mut cache = self.icon_cache.borrow_mut();
        if cache.len() > 64 {
            cache.clear();
        }
        cache.insert(bundle_id.to_string(), icon.clone());
        Some(icon)
    }
}

fn clear_subviews(view: &NSView) {
    let subs = view.subviews();
    for i in (0..subs.count()).rev() {
        subs.objectAtIndex(i).removeFromSuperview();
    }
}

fn make_scrollable_text_view(
    frame: CGRect,
    text: &str,
    editable: bool,
    pal: ThemePalette,
    mtm: MainThreadMarker,
) -> (Retained<NSScrollView>, Retained<NSTextView>) {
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
    (sv, tv)
}
