use std::cell::Cell;

use objc2::AnyThread;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSBezelStyle, NSBitmapImageRep, NSButton, NSCalibratedRGBColorSpace, NSCellImagePosition,
    NSColor, NSCursor, NSEvent, NSFont, NSGraphicsContext, NSImage, NSImageView, NSTextField,
    NSView,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGColor, CGContext, CGPath};
use objc2_foundation::{NSObjectProtocol, NSString};
use objc2_quartz_core::CALayer;

use crate::core::geometry::Rect;
use crate::core::settings::{Lang, RecordingFormat};
use crate::ui::glass::create_floating_capsule_backdrop;
use crate::ui::icons::{CapoIcon, CapoIconButton, IconButtonStyle};

define_class!(
    /// Transparent hit target over the status and elapsed time. Buttons are siblings.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ()]
    struct RecordingHudDragArea;

    unsafe impl NSObjectProtocol for RecordingHudDragArea {}

    impl RecordingHudDragArea {
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool { true }

        #[unsafe(method(resetCursorRects))]
        fn reset_cursor_rects(&self) {
            let _: () = unsafe { msg_send![super(self), resetCursorRects] };
            self.addCursorRect_cursor(self.bounds(), &NSCursor::openHandCursor());
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            if let Some(window) = self.window() {
                window.performWindowDragWithEvent(event);
            }
        }
    }
);

fn elapsed_text(secs: u64, lang: Lang) -> String {
    let hours = secs / 3600;
    match hours {
        0 => format!("{:02}:{:02}", secs / 60, secs % 60),
        1..1000 => format!("{hours}:{:02}:{:02}", secs / 60 % 60, secs % 60),
        _ => {
            let days = hours / 24;
            let day_unit = lang.pick("天", "d");
            if days < 1000 {
                format!("{days}{day_unit} {:02}{}", hours % 24, lang.pick("时", "h"))
            } else {
                format!("{days}{day_unit}")
            }
        }
    }
}

fn status_text(format: RecordingFormat, lang: Lang, paused: bool) -> String {
    let format = match format {
        RecordingFormat::Mp4 => "MP4",
        RecordingFormat::Gif => "GIF",
    };
    let state = if paused {
        lang.pick("已暂停", "Paused")
    } else {
        lang.pick("录制中", "Recording")
    };
    format!("{format} · {state}")
}

fn pause_title(lang: Lang, paused: bool) -> &'static str {
    if paused {
        lang.pick("继续录制", "Resume")
    } else {
        lang.pick("暂停", "Pause")
    }
}

fn push_button(title: &str, mtm: MainThreadMarker) -> Retained<NSButton> {
    let button = NSButton::initWithFrame(mtm.alloc(), CGRect::ZERO);
    button.setBezelStyle(NSBezelStyle::Push);
    button.setTitle(&NSString::from_str(title));
    button.sizeToFit();
    button
}

fn frame(x: f64, y: f64, width: f64, height: f64) -> CGRect {
    CGRect::new(CGPoint::new(x, y), CGSize::new(width, height))
}

fn drag_grip_view(rect: CGRect, mtm: MainThreadMarker) -> Retained<NSView> {
    let grip = NSView::initWithFrame(mtm.alloc(), rect);
    grip.setWantsLayer(true);
    if let Some(parent) = grip.layer() {
        let dot_color = CGColor::new_srgb(0.5, 0.5, 0.5, 0.55);
        for col in 0..2 {
            for row in 0..3 {
                let dot = CALayer::layer();
                dot.setFrame(frame(
                    1.0 + col as f64 * 4.0,
                    2.0 + row as f64 * 4.5,
                    2.2,
                    2.2,
                ));
                dot.setCornerRadius(1.1);
                dot.setBackgroundColor(Some(&dot_color));
                parent.addSublayer(&dot);
            }
        }
    }
    grip
}

fn red_stop_icon() -> Option<Retained<NSImage>> {
    const PT: f64 = 11.0;
    const SCALE: f64 = 2.0;
    let px = (PT * SCALE) as isize;
    let rep = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            px,
            px,
            8,
            4,
            true,
            false,
            NSCalibratedRGBColorSpace,
            0,
            0,
        )
    }?;
    rep.setSize(CGSize::new(PT, PT));
    let gctx = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep)?;
    NSGraphicsContext::saveGraphicsState_class();
    NSGraphicsContext::setCurrentContext(Some(&gctx));
    let cg = gctx.CGContext();
    let red = CGColor::new_srgb(0.95, 0.24, 0.22, 1.0);
    CGContext::set_fill_color_with_color(Some(&cg), Some(&red));
    let r = CGRect::new(CGPoint::new(1.0, 1.0), CGSize::new(9.0, 9.0));
    let path = unsafe { CGPath::with_rounded_rect(r, 2.2, 2.2, std::ptr::null()) };
    CGContext::add_path(Some(&cg), Some(&path));
    CGContext::fill_path(Some(&cg));
    NSGraphicsContext::restoreGraphicsState_class();
    let img = NSImage::initWithSize(NSImage::alloc(), CGSize::new(PT, PT));
    img.addRepresentation(&rep);
    img.setTemplate(false);
    Some(img)
}

fn vertical_divider(rect: CGRect, mtm: MainThreadMarker) -> Retained<NSView> {
    let divider = NSView::initWithFrame(mtm.alloc(), rect);
    divider.setWantsLayer(true);
    if let Some(layer) = divider.layer() {
        let color = CGColor::new_srgb(0.5, 0.5, 0.5, 0.32);
        layer.setBackgroundColor(Some(&color));
    }
    divider
}

pub(super) struct RecordingControls {
    pub(super) root: Retained<NSView>,
    status: Retained<NSTextField>,
    elapsed: Retained<NSTextField>,
    last_elapsed: Cell<u64>,
    indicator: Retained<NSImageView>,
    pause: Retained<NSButton>,
    stop: Retained<NSButton>,
    hide_frame: CGRect,
    cancel_frame: CGRect,
    format: RecordingFormat,
    lang: Lang,
}

impl RecordingControls {
    pub(super) fn new(format: RecordingFormat, lang: Lang, mtm: MainThreadMarker) -> Self {
        let status = NSTextField::labelWithString(
            &NSString::from_str(&status_text(format, lang, true)),
            mtm,
        );
        status.setFont(Some(&NSFont::systemFontOfSize_weight(11.0, 0.23)));
        status.setTextColor(Some(&NSColor::labelColor()));
        status.sizeToFit();
        let paused_status = status.frame().size;
        status.setStringValue(&NSString::from_str(&status_text(format, lang, false)));
        status.sizeToFit();
        let status_width = status.frame().size.width.max(paused_status.width).ceil();
        let status_height = status.frame().size.height.max(paused_status.height).ceil();

        // The clock switches to days after 999:59:59. Measure both formats with the actual font.
        let elapsed = NSTextField::labelWithString(&NSString::from_str("999:59:59"), mtm);
        elapsed.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(
            12.5, 0.30,
        )));
        elapsed.setTextColor(Some(&NSColor::labelColor()));
        elapsed.sizeToFit();
        let clock_size = elapsed.frame().size;
        elapsed.setStringValue(&NSString::from_str(&elapsed_text(
            (999 * 24 + 23) * 3600,
            lang,
        )));
        elapsed.sizeToFit();
        let elapsed_size = CGSize::new(
            clock_size.width.max(elapsed.frame().size.width),
            clock_size.height.max(elapsed.frame().size.height),
        );
        elapsed.setStringValue(&NSString::from_str("00:00"));

        let pause = push_button(pause_title(lang, true), mtm);
        let resume_size = pause.frame().size;
        pause.setTitle(&NSString::from_str(pause_title(lang, false)));
        pause.sizeToFit();
        let pause_size = CGSize::new(
            pause.frame().size.width.max(resume_size.width).ceil(),
            pause.frame().size.height.max(resume_size.height).ceil(),
        );
        let stop = push_button(lang.pick("结束并预览", "End & Preview"), mtm);
        if let Some(icon) = red_stop_icon() {
            stop.setImage(Some(&icon));
            stop.setImagePosition(NSCellImagePosition::ImageLeading);
        }
        stop.sizeToFit();
        let stop_size = stop.frame().size;

        let text_width = status_width.max(elapsed_size.width.ceil());
        let text_height = status_height + elapsed_size.height.ceil();
        let height = 44.0_f64
            .max(text_height + 8.0)
            .max(pause_size.height + 8.0)
            .max(stop_size.height + 8.0);
        let center_y = |h: f64| ((height - h) * 0.5).floor();
        let grip_x = 10.0;
        let indicator_x = grip_x + 12.0;
        let text_x = indicator_x + 18.0;
        let pause_x = text_x + text_width + 8.0;
        let stop_x = pause_x + pause_size.width + 4.0;
        let hide_x = stop_x + stop_size.width.ceil() + 6.0;
        let divider_x = hide_x + 30.0 + 6.0;
        let cancel_x = divider_x + 1.0 + 6.0;
        let hide_frame = frame(hide_x, center_y(30.0), 30.0, 30.0);
        let cancel_frame = frame(cancel_x, center_y(30.0), 30.0, 30.0);
        let bounds = frame(0.0, 0.0, cancel_x + 30.0 + 8.0, height);
        let root = NSView::initWithFrame(mtm.alloc(), bounds);
        root.addSubview(&create_floating_capsule_backdrop(bounds, 13.0, mtm));

        root.addSubview(&drag_grip_view(
            frame(grip_x, center_y(16.0), 8.0, 16.0),
            mtm,
        ));
        let indicator = NSImageView::initWithFrame(
            mtm.alloc(),
            frame(indicator_x, center_y(14.0), 14.0, 14.0),
        );
        root.addSubview(&indicator);
        status.setFrame(frame(
            text_x,
            center_y(text_height) + elapsed_size.height.ceil(),
            text_width,
            status_height,
        ));
        elapsed.setFrame(frame(
            text_x,
            center_y(text_height),
            text_width,
            elapsed_size.height.ceil(),
        ));
        root.addSubview(&status);
        root.addSubview(&elapsed);
        root.addSubview(&vertical_divider(
            frame(divider_x, center_y(18.0), 1.0, 18.0),
            mtm,
        ));

        // Full-capsule drag surface behind interactive buttons: any non-button area moves the HUD.
        let drag: Retained<RecordingHudDragArea> = unsafe {
            msg_send![super(mtm.alloc::<RecordingHudDragArea>().set_ivars(())), initWithFrame: bounds]
        };
        drag.setToolTip(Some(&NSString::from_str(
            lang.pick("拖动以移动录制控件", "Drag to move recording controls"),
        )));
        root.addSubview(&drag);

        pause.setFrame(frame(
            pause_x,
            center_y(pause_size.height),
            pause_size.width,
            pause_size.height,
        ));
        stop.setFrame(frame(
            stop_x,
            center_y(stop_size.height),
            stop_size.width.ceil(),
            stop_size.height.ceil(),
        ));
        root.addSubview(&pause);
        root.addSubview(&stop);

        let controls = Self {
            root,
            status,
            elapsed,
            last_elapsed: Cell::new(0),
            indicator,
            pause,
            stop,
            hide_frame,
            cancel_frame,
            format,
            lang,
        };
        controls.set_paused(false);
        controls
    }

    pub(super) fn connect(&self, target: &AnyObject, mtm: MainThreadMarker) {
        unsafe {
            self.pause.setTarget(Some(target));
            self.pause.setAction(Some(sel!(togglePause:)));
            self.stop.setTarget(Some(target));
            self.stop.setAction(Some(sel!(stopRecording:)));
        }
        let hide = CapoIconButton::new_sf_symbol(
            "eye.slash",
            self.lang.pick(
                "隐藏录制工具条（可从顶部菜单栏恢复）",
                "Hide Recording Controls (restore from menu bar)",
            ),
            self.hide_frame,
            0,
            IconButtonStyle::Normal,
            target,
            sel!(hideControls:),
            mtm,
        );
        self.root.addSubview(&hide);
        let cancel = CapoIconButton::new(
            CapoIcon::Cancel,
            self.lang.pick("放弃录制", "Discard Recording"),
            self.cancel_frame,
            0,
            IconButtonStyle::Normal,
            target,
            sel!(cancelRecording:),
            mtm,
        );
        self.root.addSubview(&cancel);
    }

    pub(super) fn set_paused(&self, paused: bool) {
        self.status.setStringValue(&NSString::from_str(&status_text(
            self.format,
            self.lang,
            paused,
        )));
        self.pause
            .setTitle(&NSString::from_str(pause_title(self.lang, paused)));
        let (symbol, tint) = if paused {
            ("pause.fill", NSColor::systemOrangeColor())
        } else {
            ("circle.fill", NSColor::systemRedColor())
        };
        let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str(symbol),
            None,
        );
        self.indicator.setImage(image.as_deref());
        self.indicator.setContentTintColor(Some(&tint));
    }

    pub(super) fn set_elapsed(&self, secs: u64) {
        if self.last_elapsed.replace(secs) != secs {
            self.elapsed
                .setStringValue(&NSString::from_str(&elapsed_text(secs, self.lang)));
        }
    }
}

pub(super) fn place_controls(selection: Rect, visible: Rect, size: CGSize) -> Rect {
    let scale = (visible.width / size.width)
        .min(visible.height / size.height)
        .min(1.0);
    let (w, h) = (size.width * scale, size.height * scale);
    let gap = 10.0;
    let center_x = selection.mid_x() - w * 0.5;
    let center_y = selection.mid_y() - h * 0.5;
    for (x, y) in [
        (center_x, selection.y - h - gap),
        (center_x, selection.max_y() + gap),
        (selection.max_x() + gap, center_y),
        (selection.x - w - gap, center_y),
    ] {
        let candidate = Rect::new(x, y, w, h).clamp_within(visible);
        if candidate.intersect(selection).is_none() {
            return candidate;
        }
    }
    // Fullscreen: keep the center clear and leave room next to the Dock and menu bar.
    let inside = selection.intersect(visible).unwrap_or(visible);
    Rect::new(inside.max_x() - w - gap, inside.max_y() - h - gap, w, h).clamp_within(visible)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_rolls_over_to_hours_and_compact_days() {
        for lang in [Lang::Zh, Lang::En] {
            assert_eq!(elapsed_text(0, lang), "00:00");
            assert_eq!(elapsed_text(3599, lang), "59:59");
            assert_eq!(elapsed_text(3600, lang), "1:00:00");
            assert_eq!(elapsed_text(123 * 3600 + 4 * 60 + 5, lang), "123:04:05");
            assert_eq!(elapsed_text(1000 * 3600 - 1, lang), "999:59:59");
            assert_eq!(
                elapsed_text(1000 * 3600, lang),
                lang.pick("41天 16时", "41d 16h")
            );
        }
    }

    #[test]
    fn controls_clear_each_display_edge_and_fit_an_exact_gap() {
        // Secondary display with a Dock and menu bar outside its visible frame.
        let screen = Rect::new(-1280.0, -770.0, 1280.0, 740.0);
        let size = CGSize::new(340.0, 44.0);
        for selection in [
            Rect::new(-1280.0, -800.0, 1280.0, 500.0), // only above
            Rect::new(-1280.0, -700.0, 1280.0, 700.0), // only below
            Rect::new(-1280.0, -800.0, 920.0, 800.0),  // only right
            Rect::new(-940.0, -800.0, 940.0, 800.0),   // only left, no room for a margin
            Rect::new(-1280.0, -726.0, 1280.0, 726.0), // only below, no room for a margin
        ] {
            let panel = place_controls(selection, screen, size);
            assert_eq!(panel.intersect(selection), None, "{selection:?}");
            assert_eq!(panel.intersect(screen), Some(panel));
            assert_eq!((panel.width, panel.height), (size.width, size.height));
        }
    }

    #[test]
    fn panel_preserves_its_aspect_ratio_on_a_narrow_display() {
        let visible = Rect::new(800.0, 20.0, 304.0, 800.0);
        let panel = place_controls(visible, visible, CGSize::new(380.0, 45.0));
        assert_eq!(panel.width, 304.0);
        assert_eq!(panel.height, 36.0);
        assert_eq!(panel.intersect(visible), Some(panel));
    }

    #[test]
    fn fullscreen_fallback_is_inset_from_the_visible_corner() {
        let screen = Rect::new(-100.0, 800.0, 1440.0, 820.0);
        let visible = Rect::new(-100.0, 850.0, 1440.0, 740.0);
        let panel = place_controls(screen, visible, CGSize::new(340.0, 44.0));
        assert_eq!(panel.max_x(), visible.max_x() - 10.0);
        assert_eq!(panel.max_y(), visible.max_y() - 10.0);
        assert_eq!(panel.intersect(visible), Some(panel));
    }
}
