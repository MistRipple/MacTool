use std::cell::{Cell, RefCell};
use std::ptr::NonNull;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSBackingStoreType, NSButton, NSColor, NSFontWeightMedium, NSFontWeightSemibold, NSPanel,
    NSScreen, NSTextAlignment, NSTextField, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSObject, NSObjectProtocol, NSString, NSTimer};

use crate::core::i18n::Lang;
use crate::core::model::{StackOrder, ThemeMode};
use crate::ui::glass::{
    FlippedView, GlassStyle, create_backdrop_view, make_label, make_pill_button,
    set_button_title_color, set_glass_content_view, set_view_bg, set_view_border,
};
use crate::ui::theme::{ThemePalette, apply_window_appearance};

/// Lightweight transient frosted-glass toast pill (never steals focus).
pub struct RekoHud {
    panel: Retained<NSPanel>,
    content: Retained<FlippedView>,
    label: Retained<NSTextField>,
    hide_timer: RefCell<Option<Retained<NSTimer>>>,
}

impl RekoHud {
    pub fn new(mtm: MainThreadMarker) -> Self {
        let frame = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(280.0, 40.0));
        let panel: Retained<NSPanel> = unsafe {
            msg_send![
                mtm.alloc::<NSPanel>(),
                initWithContentRect: frame,
                styleMask: NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
                backing: NSBackingStoreType::Buffered,
                defer: false
            ]
        };
        panel.setOpaque(false);
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setHasShadow(true);
        panel.setIgnoresMouseEvents(true);
        panel.setFloatingPanel(true);
        panel.setHidesOnDeactivate(false);
        panel.setLevel(27);
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );
        apply_window_appearance(&panel, ThemeMode::System);

        let local = CGRect::new(CGPoint::new(0.0, 0.0), frame.size);
        let backdrop = create_backdrop_view(local, 20.0, GlassStyle::Regular, mtm);
        let content = FlippedView::new(local, mtm);
        let pal = ThemePalette::resolve(ThemeMode::System, mtm);
        set_view_border(
            &content,
            pal.window_border.0,
            pal.window_border.1,
            pal.window_border.2,
            pal.window_border.3,
            1.0,
        );
        if let Some(layer) = content.layer() {
            layer.setCornerRadius(20.0);
        }

        let label = make_label(
            "",
            CGRect::new(CGPoint::new(16.0, 10.0), CGSize::new(248.0, 20.0)),
            13.0,
            unsafe { NSFontWeightMedium },
            &ThemePalette::color(pal.text_primary),
            mtm,
        );
        label.setAlignment(NSTextAlignment::Center);
        content.addSubview(&label);

        set_glass_content_view(&backdrop, &content);
        panel.setContentView(Some(&backdrop));

        Self {
            panel,
            content,
            label,
            hide_timer: RefCell::new(None),
        }
    }

    pub fn show(&self, message: &str, duration_secs: f64, theme: ThemeMode, mtm: MainThreadMarker) {
        if let Some(t) = self.hide_timer.borrow_mut().take() {
            t.invalidate();
        }
        apply_window_appearance(&self.panel, theme);
        let pal = ThemePalette::resolve(theme, mtm);
        self.label
            .setTextColor(Some(&ThemePalette::color(pal.text_primary)));
        set_view_border(
            &self.content,
            pal.window_border.0,
            pal.window_border.1,
            pal.window_border.2,
            pal.window_border.3,
            1.0,
        );

        let width = (message.chars().count() as f64 * 12.0 + 48.0).clamp(180.0, 440.0);
        let height = 40.0;

        let screen_frame = active_screen_visible_frame(mtm);
        let x = screen_frame.origin.x + (screen_frame.size.width - width) * 0.5;
        let y = screen_frame.origin.y + 72.0;
        self.panel.setFrame_display(
            CGRect::new(CGPoint::new(x, y), CGSize::new(width, height)),
            true,
        );
        self.content.setFrame(CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new(width, height),
        ));
        self.label.setFrame(CGRect::new(
            CGPoint::new(14.0, 10.0),
            CGSize::new(width - 28.0, 20.0),
        ));
        self.label.setStringValue(&NSString::from_str(message));
        self.panel.setAlphaValue(1.0);
        self.panel.orderFrontRegardless();

        let panel_ref = self.panel.clone();
        let block = RcBlock::new(move |_timer: NonNull<NSTimer>| {
            panel_ref.orderOut(None);
        });
        let timer = unsafe {
            NSTimer::scheduledTimerWithTimeInterval_repeats_block(duration_secs, false, &block)
        };
        *self.hide_timer.borrow_mut() = Some(timer);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StackBarEvent {
    PopNext,
    ToggleOrder,
    ClearAndClose,
}

type StackBarCallback = Box<dyn Fn(StackBarEvent)>;

pub struct StackBarTargetIvars {
    on_event: RefCell<Option<StackBarCallback>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = StackBarTargetIvars]
    pub struct StackBarTarget;

    unsafe impl NSObjectProtocol for StackBarTarget {}

    impl StackBarTarget {
        #[unsafe(method(onPopNext:))]
        fn on_pop_next(&self, _sender: Option<&AnyObject>) {
            if let Some(ref cb) = *self.ivars().on_event.borrow() {
                cb(StackBarEvent::PopNext);
            }
        }

        #[unsafe(method(onToggleOrder:))]
        fn on_toggle_order(&self, _sender: Option<&AnyObject>) {
            if let Some(ref cb) = *self.ivars().on_event.borrow() {
                cb(StackBarEvent::ToggleOrder);
            }
        }

        #[unsafe(method(onClearStack:))]
        fn on_clear_stack(&self, _sender: Option<&AnyObject>) {
            if let Some(ref cb) = *self.ivars().on_event.borrow() {
                cb(StackBarEvent::ClearAndClose);
            }
        }
    }
);

/// Floating non-activating status bar displayed whenever Paste Stack mode is active.
pub struct PasteStackBar {
    panel: Retained<NSPanel>,
    status_label: Retained<NSTextField>,
    order_btn: Retained<NSButton>,
    pop_btn: Retained<NSButton>,
    close_btn: Retained<NSButton>,
    _target: Retained<StackBarTarget>,
    visible: Cell<bool>,
}

impl PasteStackBar {
    pub fn new<F: Fn(StackBarEvent) + 'static>(on_event: F, mtm: MainThreadMarker) -> Self {
        let target_alloc = mtm
            .alloc::<StackBarTarget>()
            .set_ivars(StackBarTargetIvars {
                on_event: RefCell::new(Some(Box::new(on_event))),
            });
        let target: Retained<StackBarTarget> = unsafe { msg_send![super(target_alloc), init] };

        let width = 416.0;
        let height = 44.0;
        let frame = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(width, height));
        let panel: Retained<NSPanel> = unsafe {
            msg_send![
                mtm.alloc::<NSPanel>(),
                initWithContentRect: frame,
                styleMask: NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
                backing: NSBackingStoreType::Buffered,
                defer: false
            ]
        };
        panel.setOpaque(false);
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setHasShadow(true);
        panel.setFloatingPanel(true);
        panel.setHidesOnDeactivate(false);
        panel.setMovableByWindowBackground(true);
        panel.setLevel(26);
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );
        apply_window_appearance(&panel, ThemeMode::System);

        let local = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(width, height));
        let backdrop = create_backdrop_view(local, 14.0, GlassStyle::Regular, mtm);
        let content = FlippedView::new(local, mtm);
        set_view_border(&content, 0.25, 0.65, 1.0, 0.40, 1.0);
        if let Some(layer) = content.layer() {
            layer.setCornerRadius(14.0);
        }

        let dot = FlippedView::new(
            CGRect::new(CGPoint::new(14.0, 17.0), CGSize::new(10.0, 10.0)),
            mtm,
        );
        set_view_bg(&dot, 0.18, 0.78, 0.52, 1.0, 5.0);
        content.addSubview(&dot);

        let pal = ThemePalette::resolve(ThemeMode::System, mtm);
        let status_label = make_label(
            "粘贴队列 · 0 项",
            CGRect::new(CGPoint::new(30.0, 12.0), CGSize::new(158.0, 20.0)),
            12.5,
            unsafe { NSFontWeightSemibold },
            &ThemePalette::color(pal.text_primary),
            mtm,
        );
        content.addSubview(&status_label);

        let order_btn = make_pill_button(
            "FIFO",
            CGRect::new(CGPoint::new(192.0, 10.0), CGSize::new(56.0, 24.0)),
            pal.surface_pill,
            &ThemePalette::color(pal.text_primary),
            11.0,
            unsafe { NSFontWeightMedium },
            7.0,
            mtm,
        );
        unsafe {
            order_btn.setTarget(Some(&target));
            order_btn.setAction(Some(sel!(onToggleOrder:)));
        }
        content.addSubview(&order_btn);

        let pop_btn = make_pill_button(
            "粘贴下一项",
            CGRect::new(CGPoint::new(254.0, 10.0), CGSize::new(92.0, 24.0)),
            pal.accent_bg,
            &NSColor::whiteColor(),
            11.5,
            unsafe { NSFontWeightSemibold },
            7.0,
            mtm,
        );
        unsafe {
            pop_btn.setTarget(Some(&target));
            pop_btn.setAction(Some(sel!(onPopNext:)));
        }
        content.addSubview(&pop_btn);

        let close_btn = make_pill_button(
            "退出",
            CGRect::new(CGPoint::new(352.0, 10.0), CGSize::new(52.0, 24.0)),
            pal.surface_pill,
            &ThemePalette::color(pal.danger_text),
            11.5,
            unsafe { NSFontWeightMedium },
            7.0,
            mtm,
        );
        unsafe {
            close_btn.setTarget(Some(&target));
            close_btn.setAction(Some(sel!(onClearStack:)));
        }
        content.addSubview(&close_btn);

        set_glass_content_view(&backdrop, &content);
        panel.setContentView(Some(&backdrop));

        Self {
            panel,
            status_label,
            order_btn,
            pop_btn,
            close_btn,
            _target: target,
            visible: Cell::new(false),
        }
    }

    pub fn update(
        &self,
        active: bool,
        count: usize,
        order: StackOrder,
        lang: Lang,
        theme: ThemeMode,
        mtm: MainThreadMarker,
    ) {
        if !active {
            if self.visible.get() {
                self.panel.orderOut(None);
                self.visible.set(false);
            }
            return;
        }
        apply_window_appearance(&self.panel, theme);
        let pal = ThemePalette::resolve(theme, mtm);
        let text = if count == 0 {
            lang.t("粘贴队列 · 等待复制", "Paste Stack · Waiting")
                .to_string()
        } else {
            match lang {
                Lang::Zh => format!("粘贴队列 · 待出队 {count} 项"),
                Lang::En => format!("Paste Stack · {count} queued"),
            }
        };
        self.status_label.setStringValue(&NSString::from_str(&text));
        self.status_label
            .setTextColor(Some(&ThemePalette::color(pal.text_primary)));

        let order_lbl = match (lang, order) {
            (Lang::Zh, StackOrder::Fifo) => "顺序",
            (Lang::Zh, StackOrder::Lifo) => "倒序",
            (Lang::En, StackOrder::Fifo) => "FIFO",
            (Lang::En, StackOrder::Lifo) => "LIFO",
        };
        set_view_bg(
            &self.order_btn,
            pal.surface_pill.0,
            pal.surface_pill.1,
            pal.surface_pill.2,
            pal.surface_pill.3,
            7.0,
        );
        set_button_title_color(
            &self.order_btn,
            order_lbl,
            11.0,
            unsafe { NSFontWeightMedium },
            &ThemePalette::color(pal.text_primary),
        );
        set_button_title_color(
            &self.pop_btn,
            lang.t("粘贴下一项", "Paste Next"),
            11.5,
            unsafe { NSFontWeightSemibold },
            &NSColor::whiteColor(),
        );
        set_view_bg(
            &self.close_btn,
            pal.surface_pill.0,
            pal.surface_pill.1,
            pal.surface_pill.2,
            pal.surface_pill.3,
            7.0,
        );
        set_button_title_color(
            &self.close_btn,
            lang.t("退出", "Stop"),
            11.5,
            unsafe { NSFontWeightMedium },
            &ThemePalette::color(pal.danger_text),
        );

        if !self.visible.get() {
            let screen = active_screen_visible_frame(mtm);
            let x = screen.origin.x + (screen.size.width - 416.0) * 0.5;
            let y = screen.origin.y + screen.size.height - 64.0;
            self.panel.setFrame_display(
                CGRect::new(CGPoint::new(x, y), CGSize::new(416.0, 44.0)),
                true,
            );
            self.panel.orderFrontRegardless();
            self.visible.set(true);
        }
    }
}

pub fn active_screen_visible_frame(mtm: MainThreadMarker) -> CGRect {
    let mouse = objc2_app_kit::NSEvent::mouseLocation();
    for screen in NSScreen::screens(mtm).iter() {
        let f = screen.frame();
        if mouse.x >= f.origin.x
            && mouse.x <= f.origin.x + f.size.width
            && mouse.y >= f.origin.y
            && mouse.y <= f.origin.y + f.size.height
        {
            return screen.visibleFrame();
        }
    }
    NSScreen::mainScreen(mtm)
        .map(|s| s.visibleFrame())
        .unwrap_or_else(|| CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(1440.0, 900.0)))
}
