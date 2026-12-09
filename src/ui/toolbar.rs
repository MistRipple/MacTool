//! Floating Liquid Glass annotation & action toolbar built on Capo's bespoke uniform 18x18pt
//! Retina vector icon set with instant `level = 1005` hover tooltips on every control.

use std::cell::RefCell;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DeclaredClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::NSView;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGColor;
use objc2_foundation::NSObjectProtocol;

use crate::core::annotation::{AnnotationTool, RgbaColor};
use crate::core::settings::current_lang;
use crate::ui::glass::{create_floating_capsule_backdrop, is_dark_effective};
use crate::ui::icons::{
    CapoColorSwatchButton, CapoIcon, CapoIconButton, IconButtonStyle, hide_tooltip,
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ToolbarEvent {
    SelectTool(AnnotationTool),
    SelectColor(RgbaColor),
    SelectStrokeWidth(f64),
    Undo,
    Redo,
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
const TAG_TOOL_MOSAIC: isize = 104;
const TAG_TOOL_BLUR: isize = 105;
const TAG_TOOL_STEP: isize = 106;
const TAG_TOOL_TEXT: isize = 107;
const TAG_UNDO: isize = 201;
const TAG_REDO: isize = 202;
const TAG_SCROLL: isize = 203;
const TAG_RECORD: isize = 204;
const TAG_PIN: isize = 205;
const TAG_SAVE: isize = 206;
const TAG_CANCEL: isize = 207;
const TAG_COPY: isize = 208;

const TAG_COLOR_BASE: isize = 300;
const TAG_WIDTH_BASE: isize = 400;

/// Exact symmetric width for 15 uniform 32x30pt icon pills + 3 hairline dividers + 8pt side margins.
pub const TOOLBAR_WIDTH: f64 = 564.0;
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
    primary_capsule: RefCell<Option<Retained<NSView>>>,
    attr_capsule: RefCell<Option<Retained<NSView>>>,
    tool_buttons: RefCell<Vec<(AnnotationTool, Retained<CapoIconButton>)>>,
    color_buttons: RefCell<Vec<(RgbaColor, Retained<CapoColorSwatchButton>)>>,
    width_buttons: RefCell<Vec<(f64, Retained<CapoIconButton>)>>,
    active_tool: RefCell<AnnotationTool>,
    active_color: RefCell<RgbaColor>,
    active_width: RefCell<f64>,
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

        #[unsafe(method(buttonClicked:))]
        fn button_clicked(&self, sender: &AnyObject) {
            hide_tooltip();
            let tag: isize = unsafe { msg_send![sender, tag] };
            let ev = match tag {
                TAG_TOOL_RECT => Some(ToolbarEvent::SelectTool(AnnotationTool::Rect)),
                TAG_TOOL_ELLIPSE => Some(ToolbarEvent::SelectTool(AnnotationTool::Ellipse)),
                TAG_TOOL_ARROW => Some(ToolbarEvent::SelectTool(AnnotationTool::Arrow)),
                TAG_TOOL_MOSAIC => Some(ToolbarEvent::SelectTool(AnnotationTool::Mosaic)),
                TAG_TOOL_BLUR => Some(ToolbarEvent::SelectTool(AnnotationTool::Blur)),
                TAG_TOOL_STEP => Some(ToolbarEvent::SelectTool(AnnotationTool::StepCounter)),
                TAG_TOOL_TEXT => Some(ToolbarEvent::SelectTool(AnnotationTool::Text)),
                TAG_UNDO => Some(ToolbarEvent::Undo),
                TAG_REDO => Some(ToolbarEvent::Redo),
                TAG_SCROLL => Some(ToolbarEvent::StartScrollCapture),
                TAG_RECORD => Some(ToolbarEvent::StartRecording),
                TAG_PIN => Some(ToolbarEvent::Pin),
                TAG_SAVE => Some(ToolbarEvent::Save),
                TAG_CANCEL => Some(ToolbarEvent::Cancel),
                TAG_COPY => Some(ToolbarEvent::Copy),
                t if (TAG_COLOR_BASE..TAG_COLOR_BASE + 8).contains(&t) => {
                    let idx = (t - TAG_COLOR_BASE) as usize;
                    Some(ToolbarEvent::SelectColor(RgbaColor::PALETTE[idx]))
                }
                t if (TAG_WIDTH_BASE..TAG_WIDTH_BASE + 3).contains(&t) => {
                    let widths = [2.0, 3.5, 6.0];
                    Some(ToolbarEvent::SelectStrokeWidth(widths[(t - TAG_WIDTH_BASE) as usize]))
                }
                _ => None,
            };
            if let Some(event) = ev {
                match event {
                    ToolbarEvent::SelectTool(t) => {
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
    pub fn new<F: Fn(ToolbarEvent) + 'static>(on_event: F, mtm: MainThreadMarker) -> Retained<Self> {
        let total_h = TOOLBAR_PRIMARY_HEIGHT + TOOLBAR_GAP + TOOLBAR_ATTR_HEIGHT;
        let frame = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(TOOLBAR_WIDTH, total_h));
        let this = mtm.alloc::<Self>().set_ivars(ToolbarIvars {
            on_event: RefCell::new(Some(Box::new(on_event))),
            primary_capsule: RefCell::new(None),
            attr_capsule: RefCell::new(None),
            tool_buttons: RefCell::new(Vec::new()),
            color_buttons: RefCell::new(Vec::new()),
            width_buttons: RefCell::new(Vec::new()),
            active_tool: RefCell::new(AnnotationTool::Select),
            active_color: RefCell::new(RgbaColor::RED),
            active_width: RefCell::new(3.5),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);

        let primary_rect = CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new(TOOLBAR_WIDTH, TOOLBAR_PRIMARY_HEIGHT),
        );
        let primary_bg = create_floating_capsule_backdrop(primary_rect, 13.0, mtm);
        view.addSubview(&primary_bg);
        *view.ivars().primary_capsule.borrow_mut() = Some(primary_bg);

        let lang = current_lang();
        let target: &AnyObject = &view;
        let action = sel!(buttonClicked:);

        let mut x = 8.0;
        let btn_y = 6.0;
        let btn_w = 32.0;
        let btn_h = 30.0;
        let gap = 2.0;

        // Group 1: 7 Uniform Vector Annotation Tools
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
                CapoIcon::Mosaic,
                lang.pick("马赛克打码 (4)", "Mosaic Redact (4)"),
                AnnotationTool::Mosaic,
                TAG_TOOL_MOSAIC,
            ),
            (
                CapoIcon::Blur,
                lang.pick("高斯模糊打码 (5)", "Gaussian Blur (5)"),
                AnnotationTool::Blur,
                TAG_TOOL_BLUR,
            ),
            (
                CapoIcon::StepCounter,
                lang.pick("递增序号 (6)", "Step Counter (6)"),
                AnnotationTool::StepCounter,
                TAG_TOOL_STEP,
            ),
            (
                CapoIcon::Text,
                lang.pick("文字标注 · 支持中文输入法 (7)", "Text Annotation (7)"),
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
            view.addSubview(&btn);
            view.ivars().tool_buttons.borrow_mut().push((tool, btn));
            x += btn_w + gap;
        }

        x += 4.0;
        view.addSubview(&make_hairline_divider(x, 11.0, 20.0, mtm));
        x += 7.0;

        // Group 2: Undo / Redo
        for (icon, tip, tag) in [
            (CapoIcon::Undo, lang.pick("撤销 (⌘Z)", "Undo (⌘Z)"), TAG_UNDO),
            (CapoIcon::Redo, lang.pick("重做 (⇧⌘Z)", "Redo (⇧⌘Z)"), TAG_REDO),
        ] {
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
            view.addSubview(&btn);
            x += btn_w + gap;
        }

        x += 4.0;
        view.addSubview(&make_hairline_divider(x, 11.0, 20.0, mtm));
        x += 7.0;

        // Group 3: Scrolling Capture & Screen/GIF Recording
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
            view.addSubview(&btn);
            x += btn_w + gap;
        }

        x += 4.0;
        view.addSubview(&make_hairline_divider(x, 11.0, 20.0, mtm));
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
            view.addSubview(&btn);
            x += w + gap;
        }

        // Secondary Style Bar (8 color swatches + hairline + 3 visual dot sizes)
        let attr_w = 308.0;
        let attr_y = TOOLBAR_PRIMARY_HEIGHT + TOOLBAR_GAP;
        let attr_rect = CGRect::new(
            CGPoint::new(0.0, attr_y),
            CGSize::new(attr_w, TOOLBAR_ATTR_HEIGHT),
        );
        let attr_container = NSView::initWithFrame(mtm.alloc::<NSView>(), attr_rect);
        attr_container.setWantsLayer(true);
        attr_container.setHidden(true);

        let attr_bg = create_floating_capsule_backdrop(
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(attr_w, TOOLBAR_ATTR_HEIGHT)),
            11.0,
            mtm,
        );
        attr_container.addSubview(&attr_bg);

        let mut sx = 10.0;
        for (idx, col) in RgbaColor::PALETTE.iter().enumerate() {
            let cname = lang.pick(COLOR_NAMES_ZH[idx], COLOR_NAMES_EN[idx]);
            let sw = CapoColorSwatchButton::new(
                *col,
                cname,
                CGRect::new(CGPoint::new(sx, 9.0), CGSize::new(18.0, 18.0)),
                TAG_COLOR_BASE + idx as isize,
                target,
                action,
                mtm,
            );
            attr_container.addSubview(&sw);
            view.ivars().color_buttons.borrow_mut().push((*col, sw));
            sx += 23.0;
        }

        sx += 4.0;
        attr_container.addSubview(&make_hairline_divider(sx, 9.0, 18.0, mtm));
        sx += 8.0;

        let dot_specs = [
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
        ];
        for (idx, (stroke_w, icon, tip)) in dot_specs.iter().enumerate() {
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
            attr_container.addSubview(&wb);
            view.ivars().width_buttons.borrow_mut().push((*stroke_w, wb));
            sx += 31.0;
        }

        view.addSubview(&attr_container);
        *view.ivars().attr_capsule.borrow_mut() = Some(attr_container);

        view.refresh_highlights();
        view
    }

    pub fn set_active_tool(&self, tool: AnnotationTool) {
        *self.ivars().active_tool.borrow_mut() = tool;
        self.refresh_highlights();
    }

    pub fn total_height_for_current_state(&self) -> f64 {
        if *self.ivars().active_tool.borrow() == AnnotationTool::Select {
            TOOLBAR_PRIMARY_HEIGHT
        } else {
            TOOLBAR_PRIMARY_HEIGHT + TOOLBAR_GAP + TOOLBAR_ATTR_HEIGHT
        }
    }

    fn refresh_highlights(&self) {
        let active_tool = *self.ivars().active_tool.borrow();
        let active_color = *self.ivars().active_color.borrow();
        let active_width = *self.ivars().active_width.borrow();

        for (tool, btn) in self.ivars().tool_buttons.borrow().iter() {
            btn.set_selected(*tool == active_tool);
        }

        if let Some(ref attr) = *self.ivars().attr_capsule.borrow() {
            attr.setHidden(active_tool == AnnotationTool::Select);
        }

        let sel_border = CGColor::new_srgb(1.0, 1.0, 1.0, 1.0);
        let dim_border = CGColor::new_srgb(1.0, 1.0, 1.0, 0.30);
        for (col, btn) in self.ivars().color_buttons.borrow().iter() {
            if let Some(layer) = btn.layer() {
                if *col == active_color {
                    layer.setBorderWidth(2.6);
                    layer.setBorderColor(Some(&sel_border));
                } else {
                    layer.setBorderWidth(1.2);
                    layer.setBorderColor(Some(&dim_border));
                }
            }
        }

        for (w, btn) in self.ivars().width_buttons.borrow().iter() {
            btn.set_selected((*w - active_width).abs() < 0.1);
        }
    }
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
