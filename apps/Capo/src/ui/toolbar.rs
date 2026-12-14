//! Floating Liquid Glass annotation & action toolbar built on Capo's bespoke uniform 18x18pt
//! Retina vector icon set with instant `level = 1005` hover tooltips on every control.

use std::cell::{Cell, RefCell};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{NSBezelStyle, NSButton, NSColor, NSEvent, NSFont, NSView};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGColor;
use objc2_foundation::{NSObjectProtocol, NSString};

use crate::core::annotation::{AnnotationTool, RedactMode, RgbaColor, SpotlightShape};
use crate::core::geometry::Size;
use crate::core::settings::current_lang;
use crate::ui::glass::{
    create_floating_capsule_backdrop, is_dark_effective, set_glass_content_view,
};
use crate::ui::icons::{
    CapoColorSwatchButton, CapoIcon, CapoIconButton, IconButtonStyle, hide_tooltip,
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ToolbarEvent {
    SelectTool(AnnotationTool),
    SelectColor(RgbaColor),
    SelectStrokeWidth(f64),
    SelectRedactMode(RedactMode),
    SelectSpotlightShape(SpotlightShape),
    Undo,
    Redo,
    ToggleOcr,
    OcrCopy,
    OcrSelectAll,
    OcrOpenPanel,
    StartScrollCapture,
    StartRecording,
    Pin,
    Save,
    Copy,
    Cancel,
}

const TAG_TOOL_RECT: isize = 101;
const TAG_TOOL_ELLIPSE: isize = 102;
const TAG_TOOL_ARROW: isize = 103;
const TAG_TOOL_PEN: isize = 104;
const TAG_TOOL_MOSAIC: isize = 105;
const TAG_TOOL_BLUR: isize = 106;
const TAG_TOOL_SPOTLIGHT: isize = 107;
const TAG_TOOL_STEP: isize = 108;
const TAG_TOOL_TEXT: isize = 109;

const TAG_UNDO: isize = 201;
const TAG_REDO: isize = 202;
const TAG_OCR: isize = 203;
const TAG_SCROLL: isize = 204;
const TAG_RECORD: isize = 205;
const TAG_PIN: isize = 206;
const TAG_SAVE: isize = 207;
const TAG_CANCEL: isize = 208;
const TAG_COPY: isize = 209;

const TAG_COLOR_BASE: isize = 300;
const TAG_WIDTH_BASE: isize = 400;
const TAG_REDACT_BRUSH: isize = 501;
const TAG_REDACT_RECT: isize = 502;
const TAG_REDACT_STRENGTH_BASE: isize = 510;
const TAG_SPOTLIGHT_RECT: isize = 601;
const TAG_SPOTLIGHT_ELLIPSE: isize = 602;
const TAG_SPOTLIGHT_DIM_BASE: isize = 610;
const TAG_OCR_COPY: isize = 701;
const TAG_OCR_SELECT_ALL: isize = 702;
const TAG_OCR_OPEN_PANEL: isize = 703;
const TAG_OCR_EXIT: isize = 704;

/// Exact symmetric width for 18 uniform 32x30pt icon pills (plus 38pt accent Done pill) + 3 hairline dividers + 8pt side margins.
pub const TOOLBAR_WIDTH: f64 = 666.0;
pub const TOOLBAR_PRIMARY_HEIGHT: f64 = 42.0;
pub const TOOLBAR_ATTR_HEIGHT: f64 = 36.0;
pub const TOOLBAR_GAP: f64 = 6.0;

const COLOR_NAMES_ZH: [&str; 8] = [
    "红色", "橙色", "黄色", "绿色", "蓝色", "紫色", "白色", "黑色",
];
const COLOR_NAMES_EN: [&str; 8] = [
    "Red", "Orange", "Yellow", "Green", "Blue", "Purple", "White", "Black",
];

type ToolbarEventCallback = RefCell<Option<Box<dyn Fn(ToolbarEvent)>>>;

pub struct ToolbarIvars {
    on_event: ToolbarEventCallback,
    style_attr_capsule: RefCell<Option<Retained<NSView>>>,
    redact_attr_capsule: RefCell<Option<Retained<NSView>>>,
    spotlight_attr_capsule: RefCell<Option<Retained<NSView>>>,
    ocr_attr_capsule: RefCell<Option<Retained<NSView>>>,
    tool_buttons: RefCell<Vec<(AnnotationTool, Retained<CapoIconButton>)>>,
    color_buttons: RefCell<Vec<(RgbaColor, Retained<CapoColorSwatchButton>)>>,
    width_buttons: RefCell<Vec<(f64, Retained<CapoIconButton>)>>,
    redact_mode_buttons: RefCell<Vec<(RedactMode, Retained<CapoIconButton>)>>,
    redact_strength_buttons: RefCell<Vec<(f64, Retained<CapoIconButton>)>>,
    spotlight_shape_buttons: RefCell<Vec<(SpotlightShape, Retained<CapoIconButton>)>>,
    spotlight_dim_buttons: RefCell<Vec<(f64, Retained<CapoIconButton>)>>,
    undo_button: RefCell<Option<Retained<CapoIconButton>>>,
    redo_button: RefCell<Option<Retained<CapoIconButton>>>,
    ocr_button: RefCell<Option<Retained<CapoIconButton>>>,
    done_button: RefCell<Option<Retained<CapoIconButton>>>,
    ocr_result_buttons: RefCell<Vec<Retained<NSButton>>>,
    ocr_has_result: Cell<bool>,
    ocr_has_selection: Cell<bool>,
    history_enabled: Cell<(bool, bool)>,
    active_tool: RefCell<AnnotationTool>,
    active_color: RefCell<RgbaColor>,
    active_width: RefCell<f64>,
    active_redact_mode: RefCell<RedactMode>,
    active_spotlight_shape: RefCell<SpotlightShape>,
    ocr_active: Cell<bool>,
}

define_class!(
    /// Flipped container placed as `contentView` inside `NSGlassEffectView` / `NSVisualEffectView`
    /// so macOS 26/27 Liquid Glass never intercepts or mis-layers interactive controls.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ()]
    struct FlippedCapsuleContent;

    unsafe impl NSObjectProtocol for FlippedCapsuleContent {}

    impl FlippedCapsuleContent {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }
    }
);

impl FlippedCapsuleContent {
    fn new(size: CGSize, mtm: MainThreadMarker) -> Retained<Self> {
        let frame = CGRect::new(CGPoint::new(0.0, 0.0), size);
        let this = mtm.alloc::<Self>().set_ivars(());
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ToolbarIvars]
    pub struct CapoToolbarView;

    unsafe impl NSObjectProtocol for CapoToolbarView {}

    impl CapoToolbarView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method_id(hitTest:))]
        fn hit_test(&self, point: CGPoint) -> Option<Retained<NSView>> {
            let hit: Option<Retained<NSView>> = unsafe { msg_send![super(self), hitTest: point] };
            // Only the capsules occupy the canvas. Their spacing and the rest of the
            // shorter property row must still accept drawing and text selection.
            hit.filter(|view| !view.isEqual(Some(self)))
        }

        // Consume stray mouse events anywhere on the toolbar capsule so clicks beside a button
        // NEVER bubble up to `CapoOverlayView` and disturb or clear existing annotations!
        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {}

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, _event: &NSEvent) {}

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _event: &NSEvent) {}

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, _event: &NSEvent) {}

        #[unsafe(method(buttonClicked:))]
        fn button_clicked(&self, sender: &AnyObject) {
            hide_tooltip();
            let tag: isize = unsafe { msg_send![sender, tag] };
            let ev = match tag {
                TAG_TOOL_RECT => Some(ToolbarEvent::SelectTool(AnnotationTool::Rect)),
                TAG_TOOL_ELLIPSE => Some(ToolbarEvent::SelectTool(AnnotationTool::Ellipse)),
                TAG_TOOL_ARROW => Some(ToolbarEvent::SelectTool(AnnotationTool::Arrow)),
                TAG_TOOL_PEN => Some(ToolbarEvent::SelectTool(AnnotationTool::Pen)),
                TAG_TOOL_MOSAIC => Some(ToolbarEvent::SelectTool(AnnotationTool::Mosaic)),
                TAG_TOOL_BLUR => Some(ToolbarEvent::SelectTool(AnnotationTool::Blur)),
                TAG_TOOL_SPOTLIGHT => Some(ToolbarEvent::SelectTool(AnnotationTool::Spotlight)),
                TAG_TOOL_STEP => Some(ToolbarEvent::SelectTool(AnnotationTool::StepCounter)),
                TAG_TOOL_TEXT => Some(ToolbarEvent::SelectTool(AnnotationTool::Text)),
                TAG_UNDO => Some(ToolbarEvent::Undo),
                TAG_REDO => Some(ToolbarEvent::Redo),
                TAG_OCR | TAG_OCR_EXIT => Some(ToolbarEvent::ToggleOcr),
                TAG_OCR_COPY => Some(ToolbarEvent::OcrCopy),
                TAG_OCR_SELECT_ALL => Some(ToolbarEvent::OcrSelectAll),
                TAG_OCR_OPEN_PANEL => Some(ToolbarEvent::OcrOpenPanel),
                TAG_SCROLL => Some(ToolbarEvent::StartScrollCapture),
                TAG_RECORD => Some(ToolbarEvent::StartRecording),
                TAG_PIN => Some(ToolbarEvent::Pin),
                TAG_SAVE => Some(ToolbarEvent::Save),
                TAG_CANCEL => Some(ToolbarEvent::Cancel),
                TAG_COPY if self.ivars().ocr_active.get() => Some(ToolbarEvent::OcrCopy),
                TAG_COPY => Some(ToolbarEvent::Copy),
                TAG_REDACT_BRUSH => Some(ToolbarEvent::SelectRedactMode(RedactMode::Brush)),
                TAG_REDACT_RECT => Some(ToolbarEvent::SelectRedactMode(RedactMode::Rect)),
                TAG_SPOTLIGHT_RECT => Some(ToolbarEvent::SelectSpotlightShape(SpotlightShape::Rect)),
                TAG_SPOTLIGHT_ELLIPSE => {
                    Some(ToolbarEvent::SelectSpotlightShape(SpotlightShape::Ellipse))
                }
                t if (TAG_COLOR_BASE..TAG_COLOR_BASE + 8).contains(&t) => {
                    let idx = (t - TAG_COLOR_BASE) as usize;
                    Some(ToolbarEvent::SelectColor(RgbaColor::PALETTE[idx]))
                }
                t if (TAG_WIDTH_BASE..TAG_WIDTH_BASE + 3).contains(&t) => {
                    let widths = [2.0, 3.5, 6.0];
                    Some(ToolbarEvent::SelectStrokeWidth(
                        widths[(t - TAG_WIDTH_BASE) as usize],
                    ))
                }
                t if (TAG_REDACT_STRENGTH_BASE..TAG_REDACT_STRENGTH_BASE + 3).contains(&t) => {
                    let widths = [2.0, 3.5, 6.0];
                    Some(ToolbarEvent::SelectStrokeWidth(
                        widths[(t - TAG_REDACT_STRENGTH_BASE) as usize],
                    ))
                }
                t if (TAG_SPOTLIGHT_DIM_BASE..TAG_SPOTLIGHT_DIM_BASE + 3).contains(&t) => {
                    let widths = [2.0, 3.5, 6.0];
                    Some(ToolbarEvent::SelectStrokeWidth(
                        widths[(t - TAG_SPOTLIGHT_DIM_BASE) as usize],
                    ))
                }
                _ => None,
            };
            if let Some(event) = ev {
                match event {
                    ToolbarEvent::SelectTool(t) => {
                        self.set_ocr_active(false, false, false);
                        let cur = *self.ivars().active_tool.borrow();
                        let next = if cur == t { AnnotationTool::Select } else { t };
                        *self.ivars().active_tool.borrow_mut() = next;
                        self.refresh_highlights();
                        if let Some(ref cb) = *self.ivars().on_event.borrow() {
                            cb(ToolbarEvent::SelectTool(next));
                        }
                        return;
                    }
                    ToolbarEvent::SelectColor(c) => {
                        *self.ivars().active_color.borrow_mut() = c;
                        self.refresh_highlights();
                    }
                    ToolbarEvent::SelectStrokeWidth(w) => {
                        *self.ivars().active_width.borrow_mut() = w;
                        self.refresh_highlights();
                    }
                    ToolbarEvent::SelectRedactMode(m) => {
                        *self.ivars().active_redact_mode.borrow_mut() = m;
                        self.refresh_highlights();
                    }
                    ToolbarEvent::SelectSpotlightShape(s) => {
                        *self.ivars().active_spotlight_shape.borrow_mut() = s;
                        self.refresh_highlights();
                    }
                    _ => {}
                }
                if let Some(ref cb) = *self.ivars().on_event.borrow() {
                    cb(event);
                }
            }
        }
    }
);

impl CapoToolbarView {
    pub fn new<F: Fn(ToolbarEvent) + 'static>(
        on_event: F,
        available_width: f64,
        allow_live_capture: bool,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let btn_w = 32.0;
        let gap = 2.0;
        let primary_width = if allow_live_capture {
            TOOLBAR_WIDTH
        } else {
            TOOLBAR_WIDTH - 2. * (btn_w + gap)
        };
        let width = available_width.clamp(1., primary_width);
        let total_h = TOOLBAR_PRIMARY_HEIGHT + TOOLBAR_GAP + TOOLBAR_ATTR_HEIGHT;
        let frame = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(width, total_h));
        let this = mtm.alloc::<Self>().set_ivars(ToolbarIvars {
            on_event: RefCell::new(Some(Box::new(on_event))),
            style_attr_capsule: RefCell::new(None),
            redact_attr_capsule: RefCell::new(None),
            spotlight_attr_capsule: RefCell::new(None),
            ocr_attr_capsule: RefCell::new(None),
            tool_buttons: RefCell::new(Vec::new()),
            color_buttons: RefCell::new(Vec::new()),
            width_buttons: RefCell::new(Vec::new()),
            redact_mode_buttons: RefCell::new(Vec::new()),
            redact_strength_buttons: RefCell::new(Vec::new()),
            spotlight_shape_buttons: RefCell::new(Vec::new()),
            spotlight_dim_buttons: RefCell::new(Vec::new()),
            undo_button: RefCell::new(None),
            redo_button: RefCell::new(None),
            ocr_button: RefCell::new(None),
            done_button: RefCell::new(None),
            ocr_result_buttons: RefCell::new(Vec::new()),
            ocr_has_result: Cell::new(false),
            ocr_has_selection: Cell::new(false),
            history_enabled: Cell::new((false, false)),
            active_tool: RefCell::new(AnnotationTool::Select),
            active_color: RefCell::new(RgbaColor::RED),
            active_width: RefCell::new(3.5),
            active_redact_mode: RefCell::new(RedactMode::Brush),
            active_spotlight_shape: RefCell::new(SpotlightShape::Rect),
            ocr_active: Cell::new(false),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);

        let primary_rect = CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new(primary_width, TOOLBAR_PRIMARY_HEIGHT),
        );
        let primary_bg = create_floating_capsule_backdrop(primary_rect, 13.0, mtm);
        let primary_content = FlippedCapsuleContent::new(primary_rect.size, mtm);
        set_glass_content_view(&primary_bg, &primary_content);
        view.addSubview(&primary_bg);

        let lang = current_lang();
        let target: &AnyObject = &view;
        let action = sel!(buttonClicked:);

        let mut x = 8.0;
        let btn_y = 6.0;
        let btn_h = 30.0;

        // Group 1: 9 Uniform Annotation, Redaction & Spotlight Tools
        let tool_specs = [
            (
                CapoIcon::Rect,
                lang.pick("矩形标注 (1)", "Rectangle (1)"),
                AnnotationTool::Rect,
                TAG_TOOL_RECT,
            ),
            (
                CapoIcon::Ellipse,
                lang.pick("椭圆标注 (2)", "Ellipse (2)"),
                AnnotationTool::Ellipse,
                TAG_TOOL_ELLIPSE,
            ),
            (
                CapoIcon::Arrow,
                lang.pick("箭头标注 (3)", "Arrow (3)"),
                AnnotationTool::Arrow,
                TAG_TOOL_ARROW,
            ),
            (
                CapoIcon::Pen,
                lang.pick("画笔涂鸦 (4)", "Freehand Pen (4)"),
                AnnotationTool::Pen,
                TAG_TOOL_PEN,
            ),
            (
                CapoIcon::Mosaic,
                lang.pick("马赛克打码 (5)", "Mosaic Redact (5)"),
                AnnotationTool::Mosaic,
                TAG_TOOL_MOSAIC,
            ),
            (
                CapoIcon::Blur,
                lang.pick("高斯模糊打码 (6)", "Gaussian Blur (6)"),
                AnnotationTool::Blur,
                TAG_TOOL_BLUR,
            ),
            (
                CapoIcon::Spotlight,
                lang.pick("局部高亮聚焦 (7)", "Spotlight Highlight (7)"),
                AnnotationTool::Spotlight,
                TAG_TOOL_SPOTLIGHT,
            ),
            (
                CapoIcon::StepCounter,
                lang.pick("递增序号 (8)", "Step Counter (8)"),
                AnnotationTool::StepCounter,
                TAG_TOOL_STEP,
            ),
            (
                CapoIcon::Text,
                lang.pick("文字标注 · 支持中文输入法 (9)", "Text Annotation (9)"),
                AnnotationTool::Text,
                TAG_TOOL_TEXT,
            ),
        ];

        for (icon, tip, tool, tag) in tool_specs {
            let btn = CapoIconButton::new(
                icon,
                tip,
                CGRect::new(CGPoint::new(x, btn_y), CGSize::new(btn_w, btn_h)),
                tag,
                IconButtonStyle::Normal,
                target,
                action,
                mtm,
            );
            primary_content.addSubview(&btn);
            view.ivars().tool_buttons.borrow_mut().push((tool, btn));
            x += btn_w + gap;
        }

        x += 4.0;
        primary_content.addSubview(&make_hairline_divider(x, 11.0, 20.0, mtm));
        x += 7.0;

        // Group 2: Undo / Redo (with live enabled/disabled dimming)
        let undo_btn = CapoIconButton::new(
            CapoIcon::Undo,
            lang.pick("撤销 (⌘Z)", "Undo (⌘Z)"),
            CGRect::new(CGPoint::new(x, btn_y), CGSize::new(btn_w, btn_h)),
            TAG_UNDO,
            IconButtonStyle::Normal,
            target,
            action,
            mtm,
        );
        undo_btn.set_enabled(false);
        primary_content.addSubview(&undo_btn);
        *view.ivars().undo_button.borrow_mut() = Some(undo_btn);
        x += btn_w + gap;

        let redo_btn = CapoIconButton::new(
            CapoIcon::Redo,
            lang.pick("重做 (⇧⌘Z)", "Redo (⇧⌘Z)"),
            CGRect::new(CGPoint::new(x, btn_y), CGSize::new(btn_w, btn_h)),
            TAG_REDO,
            IconButtonStyle::Normal,
            target,
            action,
            mtm,
        );
        redo_btn.set_enabled(false);
        primary_content.addSubview(&redo_btn);
        *view.ivars().redo_button.borrow_mut() = Some(redo_btn);
        x += btn_w + gap;

        x += 4.0;
        primary_content.addSubview(&make_hairline_divider(x, 11.0, 20.0, mtm));
        x += 7.0;

        // Group 3: In-Screenshot Live-Text OCR, Scrolling Capture & Screen/GIF Recording
        let ocr_btn = CapoIconButton::new(
            CapoIcon::Ocr,
            lang.pick("截图划字识别 OCR (⌘O)", "Live Text OCR (⌘O)"),
            CGRect::new(CGPoint::new(x, btn_y), CGSize::new(btn_w, btn_h)),
            TAG_OCR,
            IconButtonStyle::Normal,
            target,
            action,
            mtm,
        );
        primary_content.addSubview(&ocr_btn);
        *view.ivars().ocr_button.borrow_mut() = Some(ocr_btn);
        x += btn_w + gap;

        if allow_live_capture {
            for (icon, tip, tag, style) in [
                (
                    CapoIcon::ScrollCapture,
                    lang.pick("滚动长截图", "Scrolling Capture"),
                    TAG_SCROLL,
                    IconButtonStyle::Normal,
                ),
                (
                    CapoIcon::Record,
                    lang.pick("录制视频 / GIF", "Record Video / GIF"),
                    TAG_RECORD,
                    IconButtonStyle::DestructiveTint,
                ),
            ] {
                let btn = CapoIconButton::new(
                    icon,
                    tip,
                    CGRect::new(CGPoint::new(x, btn_y), CGSize::new(btn_w, btn_h)),
                    tag,
                    style,
                    target,
                    action,
                    mtm,
                );
                primary_content.addSubview(&btn);
                x += btn_w + gap;
            }
        }
        x += 4.0;
        primary_content.addSubview(&make_hairline_divider(x, 11.0, 20.0, mtm));
        x += 7.0;

        // Group 4: Pin, Save, Cancel, Done/Copy (accent pill)
        for (icon, tip, tag, w, style) in [
            (
                CapoIcon::Pin,
                lang.pick("贴图到桌面置顶 (⌘P)", "Pin to Desktop (⌘P)"),
                TAG_PIN,
                32.0,
                IconButtonStyle::Normal,
            ),
            (
                CapoIcon::Save,
                lang.pick("保存到文件 (⌘S)", "Save to File (⌘S)"),
                TAG_SAVE,
                32.0,
                IconButtonStyle::Normal,
            ),
            (
                CapoIcon::Cancel,
                lang.pick("取消截图 (Esc)", "Cancel (Esc)"),
                TAG_CANCEL,
                32.0,
                IconButtonStyle::Normal,
            ),
            (
                CapoIcon::Done,
                lang.pick("复制到剪贴板并完成 (Enter)", "Copy & Done (Enter)"),
                TAG_COPY,
                38.0,
                IconButtonStyle::PrimaryAccent,
            ),
        ] {
            let btn = CapoIconButton::new(
                icon,
                tip,
                CGRect::new(CGPoint::new(x, btn_y), CGSize::new(w, btn_h)),
                tag,
                style,
                target,
                action,
                mtm,
            );
            primary_content.addSubview(&btn);
            if tag == TAG_COPY {
                *view.ivars().done_button.borrow_mut() = Some(btn);
            }
            x += w + gap;
        }

        fit_capsule(&primary_bg, &primary_content, width);
        let attr_y = primary_bg.frame().size.height + TOOLBAR_GAP;

        // Secondary Bar A: Style Bar for Vector / Pen / Step / Text (8 color swatches + 3 stroke sizes)
        let attr_w = 324.0;
        let style_bg = create_floating_capsule_backdrop(
            CGRect::new(
                CGPoint::new(0.0, attr_y),
                CGSize::new(attr_w, TOOLBAR_ATTR_HEIGHT),
            ),
            11.0,
            mtm,
        );
        let style_content =
            FlippedCapsuleContent::new(CGSize::new(attr_w, TOOLBAR_ATTR_HEIGHT), mtm);
        set_glass_content_view(&style_bg, &style_content);
        style_bg.setHidden(true);

        let mut sx = 8.0;
        for (idx, col) in RgbaColor::PALETTE.iter().enumerate() {
            let cname = lang.pick(COLOR_NAMES_ZH[idx], COLOR_NAMES_EN[idx]);
            let sw = CapoColorSwatchButton::new(
                *col,
                cname,
                CGRect::new(CGPoint::new(sx, 6.0), CGSize::new(24.0, 24.0)),
                TAG_COLOR_BASE + idx as isize,
                target,
                action,
                mtm,
            );
            style_content.addSubview(&sw);
            view.ivars().color_buttons.borrow_mut().push((*col, sw));
            sx += 25.0;
        }

        sx += 4.0;
        style_content.addSubview(&make_hairline_divider(sx, 9.0, 18.0, mtm));
        sx += 8.0;

        for (idx, (stroke_w, icon, tip)) in [
            (
                2.0,
                CapoIcon::DotSmall,
                lang.pick("细线条 / 小字号", "Thin Stroke / Small Text"),
            ),
            (
                3.5,
                CapoIcon::DotMedium,
                lang.pick("中等线条 / 标准字号", "Medium Stroke / Normal Text"),
            ),
            (
                6.0,
                CapoIcon::DotLarge,
                lang.pick("粗线条 / 大字号", "Thick Stroke / Large Text"),
            ),
        ]
        .iter()
        .enumerate()
        {
            let wb = CapoIconButton::new(
                *icon,
                tip,
                CGRect::new(CGPoint::new(sx, 5.0), CGSize::new(28.0, 26.0)),
                TAG_WIDTH_BASE + idx as isize,
                IconButtonStyle::Normal,
                target,
                action,
                mtm,
            );
            style_content.addSubview(&wb);
            view.ivars()
                .width_buttons
                .borrow_mut()
                .push((*stroke_w, wb));
            sx += 31.0;
        }

        fit_capsule(&style_bg, &style_content, width);
        view.addSubview(&style_bg);
        *view.ivars().style_attr_capsule.borrow_mut() = Some(style_bg);

        // Secondary Bar B: Dedicated Redaction Bar for Mosaic & Gaussian Blur (Brush / Rect + 3 Strengths)
        let redact_w = 192.0;
        let redact_bg = create_floating_capsule_backdrop(
            CGRect::new(
                CGPoint::new(112.0, attr_y),
                CGSize::new(redact_w, TOOLBAR_ATTR_HEIGHT),
            ),
            11.0,
            mtm,
        );
        let redact_content =
            FlippedCapsuleContent::new(CGSize::new(redact_w, TOOLBAR_ATTR_HEIGHT), mtm);
        set_glass_content_view(&redact_bg, &redact_content);
        redact_bg.setHidden(true);

        let mut rx = 8.0;
        for (mode, icon, tip, tag) in [
            (
                RedactMode::Brush,
                CapoIcon::Brush,
                lang.pick(
                    "涂抹画笔模式（按住 Shift 临时切换）",
                    "Brush Mode (hold Shift to toggle)",
                ),
                TAG_REDACT_BRUSH,
            ),
            (
                RedactMode::Rect,
                CapoIcon::Rect,
                lang.pick(
                    "矩形区域打码（按住 Shift 临时切换）",
                    "Rectangle Redact (hold Shift to toggle)",
                ),
                TAG_REDACT_RECT,
            ),
        ] {
            let mb = CapoIconButton::new(
                icon,
                tip,
                CGRect::new(CGPoint::new(rx, 5.0), CGSize::new(30.0, 26.0)),
                tag,
                IconButtonStyle::Normal,
                target,
                action,
                mtm,
            );
            redact_content.addSubview(&mb);
            view.ivars()
                .redact_mode_buttons
                .borrow_mut()
                .push((mode, mb));
            rx += 34.0;
        }

        rx += 4.0;
        redact_content.addSubview(&make_hairline_divider(rx, 9.0, 18.0, mtm));
        rx += 9.0;

        for (idx, (stroke_w, icon, tip)) in [
            (
                2.0,
                CapoIcon::DotSmall,
                lang.pick("细腻打码 / 小画笔", "Fine Redact / Small Brush"),
            ),
            (
                3.5,
                CapoIcon::DotMedium,
                lang.pick("标准打码 / 中画笔", "Medium Redact / Normal Brush"),
            ),
            (
                6.0,
                CapoIcon::DotLarge,
                lang.pick("强力打码 / 大画笔", "Strong Redact / Large Brush"),
            ),
        ]
        .iter()
        .enumerate()
        {
            let rb = CapoIconButton::new(
                *icon,
                tip,
                CGRect::new(CGPoint::new(rx, 5.0), CGSize::new(28.0, 26.0)),
                TAG_REDACT_STRENGTH_BASE + idx as isize,
                IconButtonStyle::Normal,
                target,
                action,
                mtm,
            );
            redact_content.addSubview(&rb);
            view.ivars()
                .redact_strength_buttons
                .borrow_mut()
                .push((*stroke_w, rb));
            rx += 31.0;
        }

        fit_capsule(&redact_bg, &redact_content, width);
        view.addSubview(&redact_bg);
        *view.ivars().redact_attr_capsule.borrow_mut() = Some(redact_bg);

        // Secondary Bar C: Dedicated Spotlight Bar (Rect / Ellipse cutout + 3 Dim Intensities)
        let spot_w = 192.0;
        let spot_bg = create_floating_capsule_backdrop(
            CGRect::new(
                CGPoint::new(152.0, attr_y),
                CGSize::new(spot_w, TOOLBAR_ATTR_HEIGHT),
            ),
            11.0,
            mtm,
        );
        let spot_content =
            FlippedCapsuleContent::new(CGSize::new(spot_w, TOOLBAR_ATTR_HEIGHT), mtm);
        set_glass_content_view(&spot_bg, &spot_content);
        spot_bg.setHidden(true);

        let mut spx = 8.0;
        for (shape, icon, tip, tag) in [
            (
                SpotlightShape::Rect,
                CapoIcon::Rect,
                lang.pick(
                    "矩形局部高亮（按住 Shift 正方形）",
                    "Rectangle Spotlight (Shift for square)",
                ),
                TAG_SPOTLIGHT_RECT,
            ),
            (
                SpotlightShape::Ellipse,
                CapoIcon::Ellipse,
                lang.pick(
                    "椭圆局部高亮（按住 Shift 正圆）",
                    "Ellipse Spotlight (Shift for circle)",
                ),
                TAG_SPOTLIGHT_ELLIPSE,
            ),
        ] {
            let sb = CapoIconButton::new(
                icon,
                tip,
                CGRect::new(CGPoint::new(spx, 5.0), CGSize::new(30.0, 26.0)),
                tag,
                IconButtonStyle::Normal,
                target,
                action,
                mtm,
            );
            spot_content.addSubview(&sb);
            view.ivars()
                .spotlight_shape_buttons
                .borrow_mut()
                .push((shape, sb));
            spx += 34.0;
        }

        spx += 4.0;
        spot_content.addSubview(&make_hairline_divider(spx, 9.0, 18.0, mtm));
        spx += 9.0;

        for (idx, (stroke_w, icon, tip)) in [
            (
                2.0,
                CapoIcon::DotSmall,
                lang.pick("柔和背景压暗", "Soft Dim Veil"),
            ),
            (
                3.5,
                CapoIcon::DotMedium,
                lang.pick("标准聚光压暗", "Medium Spotlight Dim"),
            ),
            (
                6.0,
                CapoIcon::DotLarge,
                lang.pick("深色聚焦压暗", "Deep Focus Dim"),
            ),
        ]
        .iter()
        .enumerate()
        {
            let db = CapoIconButton::new(
                *icon,
                tip,
                CGRect::new(CGPoint::new(spx, 5.0), CGSize::new(28.0, 26.0)),
                TAG_SPOTLIGHT_DIM_BASE + idx as isize,
                IconButtonStyle::Normal,
                target,
                action,
                mtm,
            );
            spot_content.addSubview(&db);
            view.ivars()
                .spotlight_dim_buttons
                .borrow_mut()
                .push((*stroke_w, db));
            spx += 31.0;
        }

        fit_capsule(&spot_bg, &spot_content, width);
        view.addSubview(&spot_bg);
        *view.ivars().spotlight_attr_capsule.borrow_mut() = Some(spot_bg);

        // Secondary Bar D: In-Screenshot Live-Text OCR Action Bar
        let ocr_w = 342.0;
        let ocr_x = (width - ocr_w).max(0.0) * 0.5;
        let ocr_bg = create_floating_capsule_backdrop(
            CGRect::new(
                CGPoint::new(ocr_x, attr_y),
                CGSize::new(ocr_w, TOOLBAR_ATTR_HEIGHT),
            ),
            11.0,
            mtm,
        );
        let ocr_content = FlippedCapsuleContent::new(CGSize::new(ocr_w, TOOLBAR_ATTR_HEIGHT), mtm);
        set_glass_content_view(&ocr_bg, &ocr_content);
        ocr_bg.setHidden(true);

        let copy_btn = make_pill_text_button(
            lang.pick("复制全部", "Copy All"),
            CGRect::new(CGPoint::new(8.0, 5.0), CGSize::new(90.0, 26.0)),
            TAG_OCR_COPY,
            true,
            target,
            action,
            mtm,
        );
        ocr_content.addSubview(&copy_btn);
        view.ivars().ocr_result_buttons.borrow_mut().push(copy_btn);

        for (title, bx, bw, tag) in [
            (
                lang.pick("全选 ⌘A", "All ⌘A"),
                104.0,
                68.0,
                TAG_OCR_SELECT_ALL,
            ),
            (
                lang.pick("文本窗口", "Text Panel"),
                178.0,
                78.0,
                TAG_OCR_OPEN_PANEL,
            ),
            (lang.pick("退出划字", "Exit OCR"), 262.0, 72.0, TAG_OCR_EXIT),
        ] {
            let b = make_pill_text_button(
                title,
                CGRect::new(CGPoint::new(bx, 5.0), CGSize::new(bw, 26.0)),
                tag,
                false,
                target,
                action,
                mtm,
            );
            ocr_content.addSubview(&b);
            if tag != TAG_OCR_EXIT {
                view.ivars().ocr_result_buttons.borrow_mut().push(b);
            }
        }

        for button in view.ivars().ocr_result_buttons.borrow().iter() {
            set_result_button_enabled(button, false);
        }
        fit_capsule(&ocr_bg, &ocr_content, width);
        view.addSubview(&ocr_bg);
        *view.ivars().ocr_attr_capsule.borrow_mut() = Some(ocr_bg);

        view.refresh_highlights();
        view
    }

    pub fn set_active_tool(&self, tool: AnnotationTool) {
        if tool != AnnotationTool::Select {
            self.set_ocr_active(false, false, false);
        }
        *self.ivars().active_tool.borrow_mut() = tool;
        self.refresh_highlights();
    }

    pub fn set_ocr_active(&self, active: bool, has_result: bool, has_selected_text: bool) {
        let ready = active && has_result;
        let selected = ready && has_selected_text;
        let mode_changed = self.ivars().ocr_active.replace(active) != active;
        let ready_changed = self.ivars().ocr_has_result.replace(ready) != ready;
        let selection_changed = self.ivars().ocr_has_selection.replace(selected) != selected;
        if !mode_changed && !ready_changed && !selection_changed {
            return;
        }
        if mode_changed {
            if active {
                *self.ivars().active_tool.borrow_mut() = AnnotationTool::Select;
            }
            self.refresh_highlights();
            self.refresh_history_buttons();
        }
        let lang = current_lang();
        for button in self.ivars().ocr_result_buttons.borrow().iter() {
            if ready_changed {
                set_result_button_enabled(button, ready);
            }
            if button.tag() == TAG_OCR_COPY && selection_changed {
                let title = if selected {
                    lang.pick("复制选中", "Copy Text")
                } else {
                    lang.pick("复制全部", "Copy All")
                };
                button.setTitle(&NSString::from_str(title));
            }
        }
        if let Some(button) = self.ivars().done_button.borrow().as_ref() {
            if mode_changed || ready_changed {
                button.set_enabled(!active || ready);
            }
            let tip = match (active, selected) {
                (false, _) => lang.pick("复制到剪贴板并完成 (Enter)", "Copy & Done (Enter)"),
                (true, true) => lang.pick(
                    "复制选中文字并完成 (Enter)",
                    "Copy Selected Text & Done (Enter)",
                ),
                (true, false) => {
                    lang.pick("复制全部文字并完成 (Enter)", "Copy All Text & Done (Enter)")
                }
            };
            button.set_icon_and_tooltip(CapoIcon::Done, tip);
        }
    }

    pub fn set_undo_redo_enabled(&self, can_undo: bool, can_redo: bool) {
        if self.ivars().history_enabled.replace((can_undo, can_redo)) != (can_undo, can_redo) {
            self.refresh_history_buttons();
        }
    }

    fn refresh_history_buttons(&self) {
        let (can_undo, can_redo) = self.ivars().history_enabled.get();
        let enabled = !self.ivars().ocr_active.get();
        if let Some(ref btn) = *self.ivars().undo_button.borrow() {
            btn.set_enabled(enabled && can_undo);
        }
        if let Some(ref btn) = *self.ivars().redo_button.borrow() {
            btn.set_enabled(enabled && can_redo);
        }
    }

    fn palette_height(&self, include_hidden: bool) -> f64 {
        self.subviews()
            .iter()
            .filter(|bar| include_hidden || !bar.isHidden())
            .map(|bar| bar.frame().max().y)
            .fold(0.0, f64::max)
    }

    pub(super) fn maximum_height(&self) -> f64 {
        self.palette_height(true)
    }

    pub fn size_for_current_state(&self) -> Size {
        Size::new(self.frame().size.width, self.palette_height(false))
    }

    fn refresh_highlights(&self) {
        let ocr_active = self.ivars().ocr_active.get();
        let active_tool = *self.ivars().active_tool.borrow();
        let active_color = *self.ivars().active_color.borrow();
        let active_width = *self.ivars().active_width.borrow();
        let active_redact_mode = *self.ivars().active_redact_mode.borrow();
        let active_spot_shape = *self.ivars().active_spotlight_shape.borrow();

        for (tool, btn) in self.ivars().tool_buttons.borrow().iter() {
            btn.set_selected(!ocr_active && *tool == active_tool);
        }
        if let Some(ref ocr_btn) = *self.ivars().ocr_button.borrow() {
            ocr_btn.set_selected(ocr_active);
        }

        let is_redact =
            !ocr_active && matches!(active_tool, AnnotationTool::Mosaic | AnnotationTool::Blur);
        let is_spotlight = !ocr_active && active_tool == AnnotationTool::Spotlight;
        let is_style =
            !ocr_active && active_tool != AnnotationTool::Select && !is_redact && !is_spotlight;

        if let Some(ref bar) = *self.ivars().style_attr_capsule.borrow() {
            bar.setHidden(!is_style);
        }
        if let Some(ref bar) = *self.ivars().redact_attr_capsule.borrow() {
            bar.setHidden(!is_redact);
        }
        if let Some(ref bar) = *self.ivars().spotlight_attr_capsule.borrow() {
            bar.setHidden(!is_spotlight);
        }
        if let Some(ref bar) = *self.ivars().ocr_attr_capsule.borrow() {
            bar.setHidden(!ocr_active);
        }

        for (col, btn) in self.ivars().color_buttons.borrow().iter() {
            btn.set_selected(*col == active_color);
        }

        for (w, btn) in self.ivars().width_buttons.borrow().iter() {
            btn.set_selected((*w - active_width).abs() < 0.1);
        }
        for (m, btn) in self.ivars().redact_mode_buttons.borrow().iter() {
            btn.set_selected(*m == active_redact_mode);
        }
        for (w, btn) in self.ivars().redact_strength_buttons.borrow().iter() {
            btn.set_selected((*w - active_width).abs() < 0.1);
        }
        for (s, btn) in self.ivars().spotlight_shape_buttons.borrow().iter() {
            btn.set_selected(*s == active_spot_shape);
        }
        for (w, btn) in self.ivars().spotlight_dim_buttons.borrow().iter() {
            btn.set_selected((*w - active_width).abs() < 0.1);
        }
    }
}

/// Reflow a capsule once, using the fixed width of its display's capture overlay.
fn fit_capsule(bar: &NSView, content: &NSView, available: f64) {
    let mut frame = bar.frame();
    if frame.size.width <= available {
        frame.origin.x = frame.origin.x.min(available - frame.size.width);
        bar.setFrameOrigin(frame.origin);
        return;
    }
    let mut buttons = Vec::new();
    for child in content.subviews() {
        if let Some(button) = child.downcast_ref::<NSButton>() {
            buttons.push((child.clone(), button.frame()));
        } else {
            child.setHidden(true); // The wrapped rows use spacing in place of dividers.
        }
    }
    let inset = 8.0_f64.min((available - 1.0) * 0.5);
    let inner = available - 2.0 * inset;
    let total: f64 = buttons.iter().map(|(_, r)| r.size.width).sum();
    let gaps = buttons.len().saturating_sub(1) as f64;
    let gap = if total + 2.0 * gaps > inner && total + gaps <= inner {
        1.0
    } else {
        2.0
    };
    let widest = buttons
        .iter()
        .map(|(_, r)| r.size.width)
        .fold(1.0, f64::max);
    let columns = if total + gap * gaps <= inner {
        buttons.len()
    } else {
        ((inner + gap) / (widest + gap)).floor().max(1.0) as usize
    };
    let rows = buttons.len().div_ceil(columns);
    let row_height = frame.size.height;
    for (row_index, row) in buttons.chunks(buttons.len().div_ceil(rows)).enumerate() {
        let row_width = row
            .iter()
            .map(|(_, r)| r.size.width.min(inner))
            .sum::<f64>()
            + gap * row.len().saturating_sub(1) as f64;
        let mut x = ((available - row_width) * 0.5).floor();
        for (button, natural) in row {
            let mut r = *natural;
            r.origin.x = x;
            r.origin.y += row_index as f64 * row_height;
            r.size.width = r.size.width.min(inner);
            button.setFrame(r);
            x += r.size.width + gap;
        }
    }
    frame.origin.x = 0.0;
    frame.size = CGSize::new(available, row_height * rows as f64);
    bar.setFrame(frame);
    content.setFrameSize(frame.size);
}

fn set_result_button_enabled(button: &NSButton, enabled: bool) {
    button.setEnabled(enabled);
    button.setAlphaValue(if enabled { 1.0 } else { 0.45 });
}

fn make_pill_text_button(
    title: &str,
    frame: CGRect,
    tag: isize,
    primary: bool,
    target: &AnyObject,
    action: objc2::runtime::Sel,
    mtm: MainThreadMarker,
) -> Retained<NSButton> {
    let btn = NSButton::initWithFrame(mtm.alloc::<NSButton>(), frame);
    btn.setBordered(false);
    btn.setBezelStyle(NSBezelStyle::FlexiblePush);
    btn.setTag(tag);
    btn.setTitle(&NSString::from_str(title));
    btn.setFont(Some(&NSFont::systemFontOfSize_weight(12.0, 0.23)));
    unsafe {
        btn.setTarget(Some(target));
        btn.setAction(Some(action));
    }
    btn.setWantsLayer(true);
    let dark = is_dark_effective(mtm);
    if let Some(layer) = btn.layer() {
        layer.setCornerRadius(7.0);
        let bg = if primary {
            CGColor::new_srgb(0.06, 0.52, 1.0, 0.92)
        } else if dark {
            CGColor::new_srgb(1.0, 1.0, 1.0, 0.12)
        } else {
            CGColor::new_srgb(0.0, 0.0, 0.0, 0.07)
        };
        layer.setBackgroundColor(Some(&bg));
    }
    let fg = if primary || dark {
        NSColor::whiteColor()
    } else {
        NSColor::colorWithSRGBRed_green_blue_alpha(0.10, 0.11, 0.14, 0.95)
    };
    btn.setContentTintColor(Some(&fg));
    btn
}

fn make_hairline_divider(x: f64, y: f64, h: f64, mtm: MainThreadMarker) -> Retained<NSView> {
    let div = NSView::initWithFrame(
        mtm.alloc::<NSView>(),
        CGRect::new(CGPoint::new(x, y), CGSize::new(1.0, h)),
    );
    div.setWantsLayer(true);
    if let Some(l) = div.layer() {
        let dark = is_dark_effective(mtm);
        let col = if dark {
            CGColor::new_srgb(1.0, 1.0, 1.0, 0.18)
        } else {
            CGColor::new_srgb(0.0, 0.0, 0.0, 0.14)
        };
        l.setBackgroundColor(Some(&col));
    }
    div
}
