use objc2::DeclaredClass;
use objc2_core_foundation::{CGRect, CGSize};

use super::{RecordingPreviewController, rect};

const INSET: f64 = 12.0;
const GAP: f64 = 6.0;
const DISCARD_GAP: f64 = 16.0;
const SPINNER: f64 = 16.0;
/// Keep narrow/portrait previews wide enough for comfortable AVPlayerView scrubbing and action buttons.
const MIN_PREVIEW_WIDTH: f64 = 360.0;

struct Footer {
    buttons: [CGRect; 3],
    reveal: CGRect,
    metadata: CGRect,
    status: CGRect,
    spinner: CGRect,
    height: f64,
}

impl Footer {
    fn new(
        width: f64,
        sizes: [CGSize; 3],
        reveal_size: Option<CGSize>,
        meta: CGSize,
        status_height: f64,
        busy: bool,
    ) -> Self {
        let inside = (width - 2.0 * INSET).max(1.0);
        let mut buttons = [CGRect::ZERO; 3];
        let mut reveal = CGRect::ZERO;
        let mut right = width - INSET;
        let mut y = 8.0;
        let mut row_height = sizes.iter().map(|s| s.height).fold(0.0, f64::max);
        if let Some(rs) = reveal_size {
            row_height = row_height.max(rs.height);
        }

        let mut place_btn = |size: CGSize, extra_leading_gap: f64| -> CGRect {
            let need = size.width
                + if right < width - INSET {
                    extra_leading_gap
                } else {
                    0.0
                };
            if right < width - INSET && right - need < INSET {
                y += row_height + GAP;
                right = width - INSET;
            } else if right < width - INSET {
                right -= extra_leading_gap;
            }
            let w = size.width.min(inside);
            let frame = rect(
                right - w,
                y + ((row_height - size.height) * 0.5).floor(),
                w,
                size.height,
            );
            right -= w;
            frame
        };

        // Right-to-left: Copy (primary), Save As, optional Reveal-in-Finder, then Discard/Close with safety gap.
        buttons[0] = place_btn(sizes[0], 0.0);
        buttons[1] = place_btn(sizes[1], GAP);
        if let Some(rs) = reveal_size {
            reveal = place_btn(rs, GAP);
        }
        buttons[2] = place_btn(sizes[2], DISCARD_GAP);

        let inline = y == 8.0 && meta.width <= right - INSET - GAP;
        if !inline {
            // Keep the dismissal action on the far left away from Copy and Save As.
            if buttons[2].origin.y == 8.0 {
                buttons[2].origin.x = INSET;
            }
        }
        let mut top = y + row_height;
        let mut status = CGRect::ZERO;
        let mut spinner = CGRect::ZERO;
        if status_height > 0.0 {
            let indent = if busy { SPINNER + GAP } else { 0.0 };
            let h = if busy {
                status_height.max(SPINNER)
            } else {
                status_height
            };
            status = rect(
                INSET + indent,
                top + GAP + (h - status_height) / 2.0,
                (inside - indent).max(1.0),
                status_height,
            );
            spinner = rect(INSET, top + GAP + (h - SPINNER) / 2.0, SPINNER, SPINNER);
            top += GAP + h;
        }
        let metadata = if inline {
            rect(
                INSET,
                8.0 + ((row_height - meta.height) / 2.0).floor(),
                (right - INSET - GAP).max(1.0),
                meta.height,
            )
        } else {
            let frame = rect(INSET, top + GAP, inside, meta.height);
            top += GAP + meta.height;
            frame
        };
        Self {
            buttons,
            reveal,
            metadata,
            status,
            spinner,
            height: top + 8.0,
        }
    }
}

/// Use a bounded media canvas and leave enough width for comfortable scrubbing and localized actions.
fn panel_width(aspect: f64, max_width: f64, max_media_height: f64, buttons: &[CGSize; 3]) -> f64 {
    let row = buttons.iter().map(|s| s.width).sum::<f64>() + 2.0 * INSET + GAP + DISCARD_GAP;
    (max_media_height * aspect)
        .round()
        .max(row)
        .max(MIN_PREVIEW_WIDTH)
        .min(max_width)
}

fn window_frame(screen: CGRect, size: CGSize, previous: Option<CGRect>) -> CGRect {
    // Keep a dragged window where the user put it when a notice appears or disappears.
    let max_x = screen.origin.x + (screen.size.width - size.width).max(0.0);
    let max_y = screen.origin.y + (screen.size.height - size.height).max(0.0);
    let x = previous.map_or(max_x - 16.0, |frame| frame.origin.x);
    let y = previous.map_or(screen.origin.y + 16.0, |frame| frame.origin.y);
    rect(
        x.clamp(screen.origin.x, max_x),
        y.clamp(screen.origin.y, max_y),
        size.width,
        size.height,
    )
}

impl RecordingPreviewController {
    fn measured_button_sizes(&self) -> ([CGSize; 3], Option<CGSize>) {
        let iv = self.ivars();
        let sizes = [
            iv.copy_size,
            iv.save_size,
            iv.close_button.sizeThatFits(CGSize::new(1000.0, 1000.0)),
        ];
        let reveal_size = if iv.saved_path.borrow().is_some() {
            let s = iv.reveal_button.sizeThatFits(CGSize::new(1000.0, 1000.0));
            Some(CGSize::new(
                s.width.max(30.0),
                sizes[1].height.max(s.height),
            ))
        } else {
            None
        };
        (sizes, reveal_size)
    }

    fn apply_subviews(&self, width: f64, media_height: f64, footer: &Footer, has_status: bool) {
        let iv = self.ivars();
        iv.media_host
            .setFrame(rect(0.0, footer.height, width, media_height));
        iv.metadata.setFrame(footer.metadata);
        iv.status.setHidden(!has_status);
        iv.status.setFrame(footer.status);
        iv.spinner.setFrame(footer.spinner);
        let buttons = [&iv.copy_button, &iv.save_button, &iv.close_button];
        for (button, frame) in buttons.into_iter().zip(footer.buttons) {
            button.setFrame(frame);
        }
        let show_reveal = iv.saved_path.borrow().is_some();
        iv.reveal_button.setHidden(!show_reveal);
        if show_reveal {
            iv.reveal_button.setFrame(footer.reveal);
        }
    }

    pub(super) fn layout_to_current_content(&self) {
        let iv = self.ivars();
        let Some(root) = iv.panel.contentView() else {
            return;
        };
        let bounds = root.bounds().size;
        let width = bounds.width.max(1.0);
        let (sizes, reveal_size) = self.measured_button_sizes();
        let busy = iv.operation.get() != super::Operation::Idle;
        let text_width = (width - 2.0 * INSET - if busy { SPINNER + GAP } else { 0.0 }).max(1.0);
        let status_height = if iv.status.stringValue().is_empty() {
            0.0
        } else {
            iv.status
                .sizeThatFits(CGSize::new(text_width, 1000.0))
                .height
                .ceil()
        };
        let meta = iv.metadata.sizeThatFits(CGSize::new(10000.0, 1000.0));
        let footer = Footer::new(width, sizes, reveal_size, meta, status_height, busy);
        let media_height = (bounds.height - footer.height).max(1.0);
        self.apply_subviews(width, media_height, &footer, status_height > 0.0);
    }

    pub(super) fn layout(&self, visible: CGRect, opening: bool) {
        let iv = self.ivars();
        let panel = &iv.panel;
        let (sizes, reveal_size) = self.measured_button_sizes();
        let chrome = panel.frameRectForContentRect(CGRect::ZERO).size.height;
        let max_width = (visible.size.width - 24.0).clamp(1.0, 544.0);
        let available_height = (visible.size.height - chrome - 24.0).max(1.0);
        let max_media_height = (available_height * 0.78).min(440.0);
        let width = if !opening && iv.user_resized.get() {
            panel
                .contentView()
                .map(|v| v.bounds().size.width)
                .unwrap_or(max_width)
                .clamp(MIN_PREVIEW_WIDTH.min(max_width), visible.size.width - 24.0)
        } else {
            panel_width(iv.aspect, max_width, max_media_height, &sizes)
        };
        let busy = iv.operation.get() != super::Operation::Idle;
        let text_width = (width - 2.0 * INSET - if busy { SPINNER + GAP } else { 0.0 }).max(1.0);
        let status_height = if iv.status.stringValue().is_empty() {
            0.0
        } else {
            iv.status
                .sizeThatFits(CGSize::new(text_width, 1000.0))
                .height
                .ceil()
        };
        let meta = iv.metadata.sizeThatFits(CGSize::new(10000.0, 1000.0));
        let footer = Footer::new(width, sizes, reveal_size, meta, status_height, busy);
        let media_height = if !opening && iv.user_resized.get() {
            iv.media_host
                .frame()
                .size
                .height
                .min((available_height - footer.height).max(1.0))
                .max(120.0)
        } else {
            (width / iv.aspect)
                .round()
                .min(max_media_height)
                .min(available_height - footer.height)
                .max(1.0)
        };
        let content = rect(0.0, 0.0, width, media_height + footer.height);
        let frame_size = panel.frameRectForContentRect(content).size;
        if opening {
            let min_w = MIN_PREVIEW_WIDTH.min(max_width);
            let min_h = (160.0 + footer.height).min(content.size.height);
            panel.setContentMinSize(CGSize::new(min_w, min_h));
        }
        if opening || panel.frame().size != frame_size {
            let frame = window_frame(visible, frame_size, (!opening).then(|| panel.frame()));
            iv.applying_layout.set(true);
            panel.setFrame_display(frame, true);
            iv.applying_layout.set(false);
        }
        self.apply_subviews(width, media_height, &footer, status_height > 0.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buttons() -> [CGSize; 3] {
        [94.0, 83.0, 81.0].map(|w| CGSize::new(w, 24.0))
    }

    #[test]
    fn wide_idle_footer_shares_one_row_and_feedback_grows_on_demand() {
        let meta = CGSize::new(180.0, 15.0);
        let idle = Footer::new(520.0, buttons(), None, meta, 0.0, false);
        let busy = Footer::new(520.0, buttons(), None, meta, 15.0, true);
        assert_eq!(idle.height, 40.0);
        assert_eq!(idle.status, CGRect::ZERO);
        assert!(idle.metadata.origin.x + idle.metadata.size.width <= idle.buttons[2].origin.x);
        assert!(
            idle.buttons[1].origin.x - (idle.buttons[2].origin.x + idle.buttons[2].size.width)
                >= DISCARD_GAP
        );
        assert_eq!(busy.buttons, idle.buttons);
        assert_eq!(busy.height - idle.height, GAP + SPINNER);
        assert!(busy.spinner.origin.x + SPINNER < busy.status.origin.x);
    }

    #[test]
    fn narrow_previews_wrap_text_and_actions_without_overlaps() {
        for width in [360.0, 294.0, 270.0, 230.0, 180.0] {
            let f = Footer::new(
                width,
                buttons(),
                Some(CGSize::new(30.0, 24.0)),
                CGSize::new(200.0, 15.0),
                45.0,
                false,
            );
            for (i, b) in f.buttons.iter().enumerate() {
                assert!(b.origin.x >= INSET && b.origin.x + b.size.width <= width - INSET);
                assert!(b.origin.y + b.size.height <= f.status.origin.y);
                for other in &f.buttons[..i] {
                    assert!(
                        b.origin.y != other.origin.y || b.origin.x + b.size.width <= other.origin.x
                    );
                }
            }
            assert!(f.status.origin.y + f.status.size.height <= f.metadata.origin.y);
        }
    }

    #[test]
    fn portrait_and_landscape_fit_the_display_and_preserve_a_moved_origin() {
        assert_eq!(panel_width(16.0 / 9.0, 544.0, 440.0, &buttons()), 544.0);
        assert_eq!(panel_width(9.0 / 16.0, 544.0, 440.0, &buttons()), 360.0);
        let screen = rect(-800.0, 120.0, 800.0, 600.0);
        let old = rect(-660.0, 180.0, 360.0, 350.0);
        assert_eq!(
            window_frame(screen, CGSize::new(360.0, 390.0), Some(old)).origin,
            old.origin
        );
        let near_top = rect(-660.0, 420.0, 360.0, 280.0);
        let constrained = window_frame(screen, CGSize::new(360.0, 390.0), Some(near_top));
        assert_eq!(constrained.origin.x, near_top.origin.x);
        assert_eq!(constrained.origin.y + constrained.size.height, 720.0);
    }
}
