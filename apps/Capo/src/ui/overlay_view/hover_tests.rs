use super::*;
use crate::platform::pasteboard::{cgimage_to_rgba, display_p3_colorspace};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGImageAlphaInfo, CGImageByteOrderInfo,
};

const SCREEN: Rect = Rect::new(-512.0, 48.0, 512.0, 320.0);

fn candidate(id: CGWindowID, rect: Rect) -> SnapCandidate {
    SnapCandidate {
        window_id: id,
        label: format!("Window {id}"),
        local_rect: rect,
    }
}

fn picker(scale: u32, candidates: Vec<SnapCandidate>) -> SharedOverlayState {
    let width = SCREEN.width as u32 * scale;
    let height = SCREEN.height as u32 * scale;
    let image = RgbaBuffer::from_rgba(
        width,
        height,
        [128, 128, 128, 255].repeat((width * height) as usize),
    )
    .unwrap();
    let capture = DisplayCapture {
        display_id: 2,
        cg_bounds: Rect::new(-512.0, -48.0, 512.0, 320.0),
        pixel_width: width as usize,
        pixel_height: height as usize,
        backing_scale: f64::from(scale),
        image: rgba_to_cgimage(&image, None).unwrap(),
    };
    SharedOverlayState::new(
        &capture,
        SCREEN,
        candidates,
        OverlayInitialMode::Snapshot,
        true,
    )
}

fn render_chrome(state: &mut SharedOverlayState) -> RgbaBuffer {
    let scale = state.backing_scale;
    let width = (SCREEN.width * scale) as usize;
    let height = (SCREEN.height * scale) as usize;
    let cs = display_p3_colorspace();
    let ctx = unsafe {
        CGBitmapContextCreate(
            std::ptr::null_mut(),
            width,
            height,
            8,
            width * 4,
            Some(&cs),
            CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0,
        )
    }
    .unwrap();
    CGContext::translate_ctm(Some(&ctx), 0.0, height as f64);
    CGContext::scale_ctm(Some(&ctx), scale, -scale);
    let previous = NSGraphicsContext::currentContext();
    let ns = NSGraphicsContext::graphicsContextWithCGContext_flipped(&ctx, true);
    NSGraphicsContext::setCurrentContext(Some(&ns));
    draw_overlay_chrome(&ctx, state);
    NSGraphicsContext::setCurrentContext(previous.as_deref());
    cgimage_to_rgba(&CGBitmapContextCreateImage(Some(&ctx)).unwrap()).unwrap()
}

#[test]
fn stationary_first_frame_paints_a_crisp_inset_outline_for_window_and_display() {
    let screen = Rect::new(0.0, 0.0, SCREEN.width, SCREEN.height);
    let window = Rect::new(24.4, 80.4, 280.0, 224.0);
    for scale in [1, 2] {
        // Empty desktop, fullscreen window, then a window occluding another window.
        for candidates in [
            vec![],
            vec![candidate(1, screen)],
            vec![candidate(2, window), candidate(1, screen)],
        ] {
            let rect = candidates.first().map_or(screen, |top| top.local_rect);
            let mut state = picker(scale, candidates);
            assert!(state.initialize_cursor(Point::new(-464.0, 268.0)));
            assert_eq!(state.capture_rect(), rect);
            let pixels = render_chrome(&mut state);
            let at = |x: usize, y: usize| {
                let i = (y * pixels.width as usize + x) * 4;
                &pixels.data[i..i + 4]
            };
            let s = f64::from(scale);
            let left = (rect.x * s).round() as usize;
            let top = (rect.y * s).round() as usize;
            let right = (rect.max_x() * s).round() as usize - 1;
            let bottom = (rect.max_y() * s).round() as usize - 1;
            let x = (240.0 * s) as usize;
            let y = (210.0 * s) as usize;
            for (x, y) in [(left, y), (right, y), (x, top), (x, bottom)] {
                let edge = at(x, y);
                assert!(
                    edge[2] > 225 && edge[1] > edge[0] && edge[3] > 235,
                    "edge at {x},{y}: {edge:?}"
                );
            }
            let keyline = at(left + 2 * scale as usize, y);
            assert_eq!(&keyline[..3], &[0, 0, 0]);
            assert!(keyline[3] >= 200, "inner keyline: {keyline:?}");
            assert_eq!(at(left + 2 * scale as usize + 1, y), &[0, 0, 0, 0]);
            if left != 0 {
                assert!((105..=109).contains(&at(left - 1, y)[3]));
            }
        }
    }
}

#[test]
fn adjacent_displays_share_no_hover_pixels_and_only_dim_the_inactive_screen() {
    let mut above = picker(1, vec![]);
    above.screen_appkit_frame.y += SCREEN.height;
    let mut below = picker(1, vec![]);
    for (y, above_active) in [(SCREEN.max_y() + 1.0, true), (SCREEN.max_y(), false)] {
        let global = Point::new(-256.0, y);
        assert_eq!(above.initialize_cursor(global), above_active);
        assert_eq!(below.initialize_cursor(global), !above_active);
        let inactive = if above_active { &mut below } else { &mut above };
        assert_eq!(inactive.highlighted_rect(), None);
        let chrome = render_chrome(inactive);
        assert!(
            chrome
                .data
                .chunks_exact(4)
                .all(|p| p[..3] == [0, 0, 0] && (105..=109).contains(&p[3]))
        );
    }
    assert_eq!(below.cursor, Point::new(256.0, 0.0));
    assert!(!below.initialize_cursor(Point::new(SCREEN.max_x(), SCREEN.mid_y())));
}

#[test]
fn late_candidates_follow_front_window_and_preserve_explicit_tab_targets() {
    let front = candidate(1, Rect::new(12.0, 16.0, 316.0, 188.0));
    let back = candidate(2, Rect::new(5.0, 5.0, 455.0, 292.0));
    let popup = candidate(3, Rect::new(40.0, 84.0, 40.0, 48.0));
    let mut state = picker(1, vec![front.clone(), back.clone()]);
    state.initialize_cursor(Point::new(-464.0, 268.0));
    let base = vec![front.clone(), back.clone()];
    let enriched = vec![popup.clone(), front.clone(), back.clone()];
    assert!(state.replace_snap_candidates(enriched.clone()));
    assert_eq!(state.capture_rect(), popup.local_rect);
    state.replace_snap_candidates(base);
    state.cycle_hover_snap();
    assert_eq!(state.capture_rect(), back.local_rect);
    state.replace_snap_candidates(enriched);
    assert_eq!(state.capture_rect(), back.local_rect);
    state.update_pointer(Point::new(49.0, 101.0));
    assert_eq!(state.capture_rect(), back.local_rect);
    state.cycle_hover_snap();
    assert_eq!(state.capture_rect(), state.display_local_bounds);
    state.replace_snap_candidates(vec![popup.clone(), back.clone()]);
    assert_eq!(state.capture_rect(), state.display_local_bounds);
    state.cycle_hover_snap();
    assert_eq!(state.capture_rect(), popup.local_rect);
    state.cycle_hover_snap();
    state.replace_snap_candidates(vec![popup.clone()]);
    assert_eq!(state.capture_rect(), popup.local_rect);

    // The pixel immediately to the right belongs to the window underneath the popup.
    state.replace_snap_candidates(vec![popup.clone(), back.clone()]);
    state.update_pointer(Point::new(popup.local_rect.max_x(), 100.0));
    assert_eq!(state.capture_rect(), back.local_rect);
}

#[test]
fn late_candidates_leave_click_drag_and_edit_in_progress_intact() {
    let window = Rect::new(24.0, 80.0, 280.0, 220.0);
    let popup = candidate(2, Rect::new(40.0, 84.0, 40.0, 48.0));
    let mut state = picker(1, vec![candidate(1, window)]);
    state.initialize_cursor(Point::new(-464.0, 268.0));
    state.drag = DragOperation::Selecting {
        origin: state.cursor,
        moved: false,
    };
    assert!(!state.replace_snap_candidates(vec![popup.clone()]));
    assert_eq!(state.capture_rect(), window);
    state.selection = Some(window);
    state.active_text_origin_rel = Some(Point::new(10.0, 10.0));
    state.drag = DragOperation::None;
    assert!(!state.replace_snap_candidates(vec![]));
    assert_eq!(state.capture_rect(), window);
    assert_eq!(state.active_text_origin_rel, Some(Point::new(10.0, 10.0)));
    state.selection = None;
    state.active_text_origin_rel = None;
    state.initialize_cursor(Point::new(SCREEN.max_x(), SCREEN.mid_y()));
    assert!(!state.replace_snap_candidates(vec![popup.clone()]));
    assert!(state.highlighted_rect().is_none());
    state.initialize_cursor(Point::new(-464.0, 268.0));
    assert_eq!(state.capture_rect(), popup.local_rect);
}
