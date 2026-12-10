use std::cell::{Cell, RefCell};
use std::path::PathBuf;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{
    DeclaredClass, MainThreadMarker, MainThreadOnly, ProtocolType, define_class, msg_send,
};
use objc2::runtime::Bool;
use objc2_app_kit::{
    NSAlert, NSAlertStyle, NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua,
    NSAppearanceNameDarkAqua, NSApplication, NSBezelStyle, NSButton, NSButtonType, NSColor,
    NSControlSize, NSDragOperation, NSDraggingDestination, NSDraggingInfo, NSFont, NSImage,
    NSImageScaling, NSImageSymbolConfiguration, NSImageView, NSPasteboardTypeFileURL,
    NSProgressIndicator, NSProgressIndicatorStyle, NSTextAlignment, NSTextField, NSView, NSWindow,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSObjectProtocol, NSString, NSURL};

use zipo::core::config::ThemePref;

use crate::ui::dispatch_main_after;

pub fn is_dark_appearance(view: &NSView) -> bool {
    let appearance: Retained<NSAppearance> = view.effectiveAppearance();
    let name = appearance.name();
    let is_dark_aqua = unsafe { name.isEqualToString(NSAppearanceNameDarkAqua) };
    is_dark_aqua || name.to_string().to_ascii_lowercase().contains("dark")
}

pub fn apply_app_appearance(theme: ThemePref, mtm: MainThreadMarker) {
    let app = NSApplication::sharedApplication(mtm);
    match theme {
        ThemePref::Auto => app.setAppearance(None),
        ThemePref::Light => {
            if let Some(aqua) = NSAppearance::appearanceNamed(unsafe { NSAppearanceNameAqua }) {
                app.setAppearance(Some(&aqua));
            }
        }
        ThemePref::Dark => {
            if let Some(dark) = NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }) {
                app.setAppearance(Some(&dark));
            }
        }
    }
}

pub fn sf_symbol(
    name: &str,
    point_size: f64,
    weight: f64,
    tint: Option<&NSColor>,
) -> Option<Retained<NSImage>> {
    let sym = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(name),
        None,
    )?;
    let size_cfg = NSImageSymbolConfiguration::configurationWithPointSize_weight(point_size, weight);
    let final_cfg = if let Some(color) = tint {
        let tint_cfg = NSImageSymbolConfiguration::configurationWithHierarchicalColor(color);
        size_cfg.configurationByApplyingConfiguration(&tint_cfg)
    } else {
        size_cfg
    };
    Some(sym.imageWithSymbolConfiguration(&final_cfg).unwrap_or(sym))
}

pub fn make_label(
    text: &str,
    frame: CGRect,
    font: &NSFont,
    color: &NSColor,
    align: NSTextAlignment,
    mtm: MainThreadMarker,
) -> Retained<NSTextField> {
    let label = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    label.setFrame(frame);
    label.setFont(Some(font));
    label.setTextColor(Some(color));
    label.setAlignment(align);
    label.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByTruncatingTail);
    label
}

pub fn make_push_button(
    title: &str,
    frame: CGRect,
    target: &AnyObject,
    action: objc2::runtime::Sel,
    primary: bool,
    mtm: MainThreadMarker,
) -> Retained<NSButton> {
    let btn = NSButton::initWithFrame(NSButton::alloc(mtm), frame);
    btn.setTitle(&NSString::from_str(title));
    btn.setBezelStyle(NSBezelStyle::Push);
    btn.setButtonType(NSButtonType::MomentaryPushIn);
    btn.setFont(Some(&NSFont::systemFontOfSize_weight(12.5, 0.2)));
    unsafe {
        btn.setTarget(Some(target));
        btn.setAction(Some(action));
    }
    if primary {
        btn.setKeyEquivalent(&NSString::from_str("\r"));
        btn.setBezelColor(Some(&NSColor::controlAccentColor()));
    }
    btn
}

#[allow(clippy::too_many_arguments)]
pub fn make_toolbar_button(
    title: &str,
    symbol_name: &str,
    tooltip: &str,
    frame: CGRect,
    target: &AnyObject,
    action: objc2::runtime::Sel,
    accent: bool,
    mtm: MainThreadMarker,
) -> Retained<NSButton> {
    let btn = NSButton::initWithFrame(NSButton::alloc(mtm), frame);
    btn.setTitle(&NSString::from_str(title));
    btn.setToolTip(Some(&NSString::from_str(tooltip)));
    btn.setBezelStyle(NSBezelStyle::Push);
    btn.setButtonType(NSButtonType::MomentaryPushIn);
    btn.setFont(Some(&NSFont::systemFontOfSize_weight(12.0, 0.2)));
    let tint = if accent {
        NSColor::whiteColor()
    } else {
        NSColor::secondaryLabelColor()
    };
    if let Some(img) = sf_symbol(symbol_name, 13.5, 0.15, Some(&tint)) {
        btn.setImage(Some(&img));
        if title.is_empty() {
            btn.setImagePosition(objc2_app_kit::NSCellImagePosition::ImageOnly);
        } else {
            btn.setImagePosition(objc2_app_kit::NSCellImagePosition::ImageLeft);
            btn.setImageHugsTitle(true);
        }
    }
    if accent {
        btn.setBezelColor(Some(&NSColor::controlAccentColor()));
    }
    unsafe {
        btn.setTarget(Some(target));
        btn.setAction(Some(action));
    }
    btn
}

pub fn show_alert(
    window: Option<&NSWindow>,
    title: &str,
    message: &str,
    warning: bool,
    mtm: MainThreadMarker,
) {
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(if warning {
        NSAlertStyle::Warning
    } else {
        NSAlertStyle::Informational
    });
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(message));
    if let Some(win) = window {
        alert.beginSheetModalForWindow_completionHandler(win, None);
    } else {
        alert.runModal();
    }
}

// ---------------------------------------------------------------------------
// Flipped View
// ---------------------------------------------------------------------------

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    pub struct ZipoFlippedView;

    unsafe impl NSObjectProtocol for ZipoFlippedView {}

    impl ZipoFlippedView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
    }
);

impl ZipoFlippedView {
    pub fn new(frame: CGRect, mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(());
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }
}

// ---------------------------------------------------------------------------
// Appearance-Reactive Surface View (`ZipoCardView`)
// ---------------------------------------------------------------------------

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SurfaceStyle {
    Canvas,
    Card,
    RowEven,
    RowOdd,
    RowSelected,
    PillBadge,
    LockBadge,
    TagChip,
    StatusDot { active: bool },
    Hairline,
    DropHighlight { active: bool },
}

pub struct SurfaceIvars {
    style: Cell<SurfaceStyle>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SurfaceIvars]
    pub struct ZipoCardView;

    unsafe impl NSObjectProtocol for ZipoCardView {}

    impl ZipoCardView {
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
            self.apply_layer_style();
        }

        #[unsafe(method(viewDidMoveToWindow))]
        fn did_move_to_window(&self) {
            self.apply_layer_style();
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn did_change_effective_appearance(&self) {
            self.setNeedsDisplay(true);
            self.apply_layer_style();
        }
    }
);

impl ZipoCardView {
    pub fn new(frame: CGRect, style: SurfaceStyle, mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(SurfaceIvars {
            style: Cell::new(style),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);
        view.apply_layer_style();
        view
    }

    pub fn set_style(&self, style: SurfaceStyle) {
        self.ivars().style.set(style);
        self.setNeedsDisplay(true);
        self.apply_layer_style();
    }

    fn apply_layer_style(&self) {
        let Some(layer) = self.layer() else {
            return;
        };
        let dark = is_dark_appearance(self);
        match self.ivars().style.get() {
            SurfaceStyle::Canvas => {
                layer.setCornerRadius(0.0);
                layer.setBorderWidth(0.0);
                let bg = if dark {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.094, 0.098, 0.110, 1.0)
                } else {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.961, 0.965, 0.973, 1.0)
                };
                layer.setBackgroundColor(Some(&bg.CGColor()));
            }
            SurfaceStyle::Card => {
                layer.setCornerRadius(12.0);
                layer.setBorderWidth(0.5);
                let bg = if dark {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.137, 0.141, 0.153, 1.0)
                } else {
                    NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 1.0)
                };
                let border = if dark {
                    NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.09)
                } else {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.0, 0.0, 0.08)
                };
                layer.setBackgroundColor(Some(&bg.CGColor()));
                layer.setBorderColor(Some(&border.CGColor()));
            }
            SurfaceStyle::RowEven => {
                layer.setCornerRadius(6.0);
                layer.setBorderWidth(0.0);
                layer.setBackgroundColor(Some(&NSColor::clearColor().CGColor()));
            }
            SurfaceStyle::RowOdd => {
                layer.setCornerRadius(6.0);
                layer.setBorderWidth(0.0);
                let bg = if dark {
                    NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.025)
                } else {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.0, 0.0, 0.022)
                };
                layer.setBackgroundColor(Some(&bg.CGColor()));
            }
            SurfaceStyle::RowSelected => {
                layer.setCornerRadius(6.0);
                layer.setBorderWidth(0.0);
                let bg = NSColor::controlAccentColor().colorWithAlphaComponent(if dark {
                    0.26
                } else {
                    0.14
                });
                layer.setBackgroundColor(Some(&bg.CGColor()));
            }
            SurfaceStyle::PillBadge => {
                layer.setCornerRadius(9.0);
                layer.setBorderWidth(0.5);
                let bg = NSColor::controlAccentColor().colorWithAlphaComponent(if dark {
                    0.22
                } else {
                    0.12
                });
                let border = NSColor::controlAccentColor().colorWithAlphaComponent(0.32);
                layer.setBackgroundColor(Some(&bg.CGColor()));
                layer.setBorderColor(Some(&border.CGColor()));
            }
            SurfaceStyle::LockBadge => {
                layer.setCornerRadius(9.0);
                layer.setBorderWidth(0.5);
                let bg = NSColor::systemOrangeColor().colorWithAlphaComponent(if dark {
                    0.22
                } else {
                    0.14
                });
                let border = NSColor::systemOrangeColor().colorWithAlphaComponent(0.35);
                layer.setBackgroundColor(Some(&bg.CGColor()));
                layer.setBorderColor(Some(&border.CGColor()));
            }
            SurfaceStyle::TagChip => {
                layer.setCornerRadius(7.0);
                layer.setBorderWidth(0.5);
                let bg = if dark {
                    NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.06)
                } else {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.0, 0.0, 0.04)
                };
                let border = if dark {
                    NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.09)
                } else {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.0, 0.0, 0.07)
                };
                layer.setBackgroundColor(Some(&bg.CGColor()));
                layer.setBorderColor(Some(&border.CGColor()));
            }
            SurfaceStyle::StatusDot { active } => {
                layer.setCornerRadius(4.0);
                layer.setBorderWidth(0.0);
                let dot = if active {
                    NSColor::systemGreenColor()
                } else {
                    NSColor::systemOrangeColor()
                };
                layer.setBackgroundColor(Some(&dot.CGColor()));
            }
            SurfaceStyle::Hairline => {
                layer.setCornerRadius(0.0);
                layer.setBorderWidth(0.0);
                let bg = if dark {
                    NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.08)
                } else {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.0, 0.0, 0.08)
                };
                layer.setBackgroundColor(Some(&bg.CGColor()));
            }
            SurfaceStyle::DropHighlight { active } => {
                layer.setCornerRadius(16.0);
                layer.setBorderWidth(if active { 2.0 } else { 1.0 });
                let bg = if active {
                    NSColor::controlAccentColor().colorWithAlphaComponent(if dark {
                        0.16
                    } else {
                        0.09
                    })
                } else if dark {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.137, 0.141, 0.153, 1.0)
                } else {
                    NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 1.0)
                };
                let border = if active {
                    NSColor::controlAccentColor().colorWithAlphaComponent(0.75)
                } else if dark {
                    NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.12)
                } else {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.0, 0.0, 0.10)
                };
                layer.setBackgroundColor(Some(&bg.CGColor()));
                layer.setBorderColor(Some(&border.CGColor()));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Drag-and-Drop Receiver View (`ZipoDropView`)
// ---------------------------------------------------------------------------

type DropHandler = Box<dyn Fn(Vec<PathBuf>)>;

pub struct DropViewIvars {
    on_drop: RefCell<Option<DropHandler>>,
    highlight_view: RefCell<Option<Retained<ZipoCardView>>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = DropViewIvars]
    pub struct ZipoDropView;

    unsafe impl NSObjectProtocol for ZipoDropView {}

    unsafe impl NSDraggingDestination for ZipoDropView {
        #[unsafe(method(draggingEntered:))]
        fn dragging_entered(&self, sender: &objc2::runtime::ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            let paths = extract_dragged_file_paths(sender);
            if paths.is_empty() {
                return NSDragOperation::None;
            }
            if let Some(ref card) = *self.ivars().highlight_view.borrow() {
                card.set_style(SurfaceStyle::DropHighlight { active: true });
            }
            NSDragOperation::Copy
        }

        #[unsafe(method(draggingExited:))]
        fn dragging_exited(&self, _sender: Option<&objc2::runtime::ProtocolObject<dyn NSDraggingInfo>>) {
            if let Some(ref card) = *self.ivars().highlight_view.borrow() {
                card.set_style(SurfaceStyle::DropHighlight { active: false });
            }
        }

        #[unsafe(method(performDragOperation:))]
        fn perform_drag_operation(&self, sender: &objc2::runtime::ProtocolObject<dyn NSDraggingInfo>) -> Bool {
            if let Some(ref card) = *self.ivars().highlight_view.borrow() {
                card.set_style(SurfaceStyle::DropHighlight { active: false });
            }
            let paths = extract_dragged_file_paths(sender);
            if paths.is_empty() {
                return Bool::NO;
            }
            if let Some(ref cb) = *self.ivars().on_drop.borrow() {
                cb(paths);
                return Bool::YES;
            }
            Bool::NO
        }
    }

    impl ZipoDropView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
    }
);

impl ZipoDropView {
    pub fn new(
        frame: CGRect,
        highlight_view: Option<Retained<ZipoCardView>>,
        on_drop: impl Fn(Vec<PathBuf>) + 'static,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(DropViewIvars {
            on_drop: RefCell::new(Some(Box::new(on_drop))),
            highlight_view: RefCell::new(highlight_view),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        let types = NSArray::from_slice(&[unsafe { NSPasteboardTypeFileURL }]);
        view.registerForDraggedTypes(&types);
        view
    }
}

fn extract_dragged_file_paths(
    sender: &objc2::runtime::ProtocolObject<dyn NSDraggingInfo>,
) -> Vec<PathBuf> {
    let pb = sender.draggingPasteboard();
    let Some(items) = pb.pasteboardItems() else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    for item in items.iter() {
        if let Some(url_str) = item.stringForType(unsafe { NSPasteboardTypeFileURL })
            && let Some(url) = NSURL::URLWithString(&url_str)
            && let Some(path) = url.path()
        {
            let p = PathBuf::from(path.to_string());
            if p.exists() {
                paths.push(p);
            }
        }
    }
    paths
}

// ---------------------------------------------------------------------------
// macOS Inline 3-State Native Feedback Slot (`InlineFeedbackSlot`)
// Idle -> Spinning NSProgressIndicator -> Green checkmark.circle.fill -> Auto-restore
// ---------------------------------------------------------------------------

pub struct InlineFeedbackSlot {
    container: Retained<ZipoFlippedView>,
    idle_view: Retained<NSImageView>,
    spinner: Retained<NSProgressIndicator>,
    check_view: Retained<NSImageView>,
    seq: Cell<u64>,
}

impl InlineFeedbackSlot {
    pub fn new(frame: CGRect, idle_symbol: &str, mtm: MainThreadMarker) -> Self {
        let container = ZipoFlippedView::new(frame, mtm);
        let bounds = CGRect::new(CGPoint::new(0.0, 0.0), frame.size);

        let idle_view = NSImageView::initWithFrame(NSImageView::alloc(mtm), bounds);
        idle_view.setImageScaling(NSImageScaling::ScaleProportionallyDown);
        if let Some(img) = sf_symbol(
            idle_symbol,
            (frame.size.height - 2.0).max(11.0),
            0.15,
            Some(&NSColor::secondaryLabelColor()),
        ) {
            idle_view.setImage(Some(&img));
        }

        let spinner_size = 16.0f64.min(frame.size.height);
        let spinner_frame = CGRect::new(
            CGPoint::new(
                (frame.size.width - spinner_size) * 0.5,
                (frame.size.height - spinner_size) * 0.5,
            ),
            CGSize::new(spinner_size, spinner_size),
        );
        let spinner = NSProgressIndicator::initWithFrame(NSProgressIndicator::alloc(mtm), spinner_frame);
        spinner.setStyle(NSProgressIndicatorStyle::Spinning);
        spinner.setControlSize(if spinner_size <= 13.0 {
            NSControlSize::Mini
        } else {
            NSControlSize::Small
        });
        spinner.setIndeterminate(true);
        spinner.setDisplayedWhenStopped(false);
        spinner.setHidden(true);

        let check_view = NSImageView::initWithFrame(NSImageView::alloc(mtm), bounds);
        check_view.setImageScaling(NSImageScaling::ScaleProportionallyDown);
        if let Some(img) = sf_symbol(
            "checkmark.circle.fill",
            (frame.size.height - 1.0).max(12.0),
            0.25,
            Some(&NSColor::systemGreenColor()),
        ) {
            check_view.setImage(Some(&img));
        }
        check_view.setHidden(true);

        container.addSubview(&idle_view);
        container.addSubview(&spinner);
        container.addSubview(&check_view);

        Self {
            container,
            idle_view,
            spinner,
            check_view,
            seq: Cell::new(0),
        }
    }

    pub fn view(&self) -> &NSView {
        &self.container
    }

    pub fn set_loading(&self) -> u64 {
        let next = self.seq.get().wrapping_add(1);
        self.seq.set(next);
        self.idle_view.setHidden(true);
        self.check_view.setHidden(true);
        self.spinner.setHidden(false);
        unsafe { self.spinner.startAnimation(None) };
        next
    }

    pub fn set_confirmed_auto_restore(&self, expected_seq: u64, on_restore: impl FnOnce() + Send + 'static) {
        if self.seq.get() != expected_seq {
            return;
        }
        unsafe { self.spinner.stopAnimation(None) };
        self.spinner.setHidden(true);
        self.idle_view.setHidden(true);
        self.check_view.setHidden(false);
        dispatch_main_after(1300, on_restore);
    }

    pub fn set_idle_if_seq(&self, expected_seq: u64) {
        if self.seq.get() != expected_seq {
            return;
        }
        unsafe { self.spinner.stopAnimation(None) };
        self.spinner.setHidden(true);
        self.check_view.setHidden(true);
        self.idle_view.setHidden(false);
    }

    pub fn set_idle(&self) {
        let next = self.seq.get().wrapping_add(1);
        self.seq.set(next);
        unsafe { self.spinner.stopAnimation(None) };
        self.spinner.setHidden(true);
        self.check_view.setHidden(true);
        self.idle_view.setHidden(false);
    }
}

// Keep unused ProtocolType import clean if needed
#[allow(dead_code)]
fn _assert_dragging_protocol() {
    let _ = <dyn NSDraggingInfo as ProtocolType>::NAME;
}
