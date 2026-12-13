use std::path::{Path, PathBuf};
use std::sync::Arc;

use block2::RcBlock;
use objc2::{DefinedClass, MainThreadMarker, Message};
use objc2_app_kit::{NSApplication, NSEvent, NSScreen, NSWindowStyleMask};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_media::CMTime;
use objc2_foundation::{NSString, NSTimer};
use objc2_quartz_core::{
    CATransaction, CATransform3D, kCAFilterLinear, kCAFilterNearest, kCAFilterTrilinear,
};

use crate::core::formats::{format_duration, format_file_size};
use crate::core::gallery::Gallery;
use crate::core::i18n::{current_lang, tr};
use crate::core::viewport::{Viewport, compute_initial_window_size};
use crate::ui::{
    copy_image_to_pasteboard, copy_path_to_pasteboard, open_image_panel, open_with_default_app,
    reveal_in_finder, trash_file,
};

use super::{PresentedMedia, VeloCanvasView};

impl VeloCanvasView {
    pub fn current_file_path(&self) -> Option<PathBuf> {
        self.ivars()
            .state
            .borrow()
            .selected_path()
            .map(Path::to_path_buf)
    }

    pub(super) fn file_action_path(&self) -> Option<PathBuf> {
        let st = self.ivars().state.borrow();
        let path = st
            .presented
            .file_for_action(st.selected_path()?)
            .map(Path::to_path_buf);
        drop(st);
        if path.is_none() {
            self.show_toast(tr("正在载入，请稍候", "Loading, please wait…"));
        }
        path
    }

    pub fn is_empty(&self) -> bool {
        let st = self.ivars().state.borrow();
        st.gallery.is_none() && !st.has_media()
    }

    /// Immediately stops timers, video playback, and releases GPU/cache references when closing a window.
    pub fn cleanup_for_close(&self) {
        self.stop_animation_timer();
        self.stop_video_player();
        let (hud_timer, toast_timer, loader, req_id) = {
            let mut st = self.ivars().state.borrow_mut();
            st.presented = PresentedMedia::Empty;
            st.open_seq = st.open_seq.wrapping_add(1);
            st.gallery = None;
            st.viewport = Viewport::default();
            (
                st.hud_hide_timer.take(),
                st.toast_hide_timer.take(),
                Arc::clone(&st.loader),
                st.requester_id,
            )
        };
        if let Some(t) = hud_timer {
            t.invalidate();
        }
        if let Some(t) = toast_timer {
            t.invalidate();
        }
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        unsafe {
            self.ivars().image_layer.setContents(None);
        }
        CATransaction::commit();
        loader.unregister_requester(req_id);
    }

    pub fn open_path(&self, path: &Path) {
        self.open_path_with_prefetch(path, true);
    }

    pub fn open_path_with_prefetch(&self, path: &Path, should_prefetch: bool) {
        Self::open_batch(
            vec![(
                self.retain(),
                crate::core::gallery::entry_path(path),
                should_prefetch,
            )],
            MainThreadMarker::from(self),
        );
    }

    pub(crate) fn open_batch(
        requests: Vec<(objc2::rc::Retained<Self>, PathBuf, bool)>,
        mtm: MainThreadMarker,
    ) {
        if requests.is_empty() {
            return;
        }
        let mut paths = Vec::with_capacity(requests.len());
        let mut windows = Vec::with_capacity(requests.len());
        for (view, path, prefetch) in requests {
            let immediate = path.is_file();
            if immediate {
                view.open_gallery_with_prefetch(Ok(Some(Gallery::single(&path))), false)
            }
            let seq = {
                let mut st = view.ivars().state.borrow_mut();
                st.open_seq = st.open_seq.wrapping_add(1);
                st.open_seq
            };
            paths.push(path);
            windows.push((view, seq, immediate, prefetch));
        }
        mistkit::app::background(
            mtm,
            move || {
                let mut batch = crate::core::gallery::GalleryBatch::default();
                paths
                    .iter()
                    .map(|p| batch.open_resolved(p))
                    .collect::<Vec<_>>()
            },
            move |results, _| {
                for ((view, seq, immediate, prefetch), result) in windows.into_iter().zip(results) {
                    if view.ivars().state.borrow().open_seq != seq {
                        continue;
                    }
                    if !immediate {
                        view.open_gallery_with_prefetch(result, prefetch);
                        continue;
                    }
                    if let Ok(Some(gallery)) = result {
                        let mut st = view.ivars().state.borrow_mut();
                        if gallery.current_path().map(PathBuf::as_path) != st.selected_path() {
                            continue;
                        }
                        if prefetch && let Some(path) = gallery.current_path() {
                            st.loader.prefetch(
                                st.requester_id,
                                path,
                                gallery.prefetch_paths(super::PREFETCH_RADIUS),
                            );
                        }
                        st.gallery = Some(gallery);
                        drop(st);
                        view.setNeedsDisplay(true);
                    }
                }
            },
        );
    }
    fn open_gallery_with_prefetch(
        &self,
        gallery: std::io::Result<Option<Gallery>>,
        should_prefetch: bool,
    ) {
        match gallery {
            Ok(Some(gallery)) => {
                let first_path = gallery.current_path().cloned();
                {
                    let mut st = self.ivars().state.borrow_mut();
                    if !st.has_media() {
                        st.needs_window_fit = true;
                    }
                    st.gallery = Some(gallery);
                    if let Some(ref hud) = st.hud {
                        hud.set_empty_state(false, None);
                    }
                }
                if let Some(p) = first_path {
                    self.load_path_with_prefetch(&p, should_prefetch);
                }
            }
            Ok(None) => {
                self.clear_media(Some(tr(
                    "该目录中没有可显示的图片或视频",
                    "No supported images or videos in this folder",
                )));
            }
            Err(err) => {
                let msg = match current_lang() {
                    crate::core::i18n::Lang::Zh => format!("无法打开: {err}"),
                    crate::core::i18n::Lang::En => format!("Unable to open: {err}"),
                };
                self.show_toast(&msg);
            }
        }
    }

    pub fn open_file_dialog(&self) {
        let mtm = MainThreadMarker::from(self);
        if let Some(path) = open_image_panel(mtm) {
            self.open_path(&path);
        }
    }

    pub fn next_image(&self) {
        let next = {
            let mut st = self.ivars().state.borrow_mut();
            st.gallery.as_mut().and_then(|g| g.next().cloned())
        };
        if let Some(path) = next {
            self.load_path(&path);
        }
    }

    pub fn prev_image(&self) {
        let prev = {
            let mut st = self.ivars().state.borrow_mut();
            st.gallery.as_mut().and_then(|g| g.prev().cloned())
        };
        if let Some(path) = prev {
            self.load_path(&path);
        }
    }

    pub fn first_image(&self) {
        let first = {
            let mut st = self.ivars().state.borrow_mut();
            st.gallery.as_mut().and_then(|g| g.first().cloned())
        };
        if let Some(path) = first {
            self.load_path(&path);
        }
    }

    pub fn last_image(&self) {
        let last = {
            let mut st = self.ivars().state.borrow_mut();
            st.gallery.as_mut().and_then(|g| g.last().cloned())
        };
        if let Some(path) = last {
            self.load_path(&path);
        }
    }

    pub fn zoom_step(&self, factor: f64, anchor: Option<(f64, f64)>) {
        let bounds = self.bounds();
        let bs = self.backing_scale();
        {
            let mut st = self.ivars().state.borrow_mut();
            if st.presented.is_video() || !st.viewport.has_image() {
                return;
            }
            st.viewport
                .zoom_by(factor, bounds.size.width, bounds.size.height, bs, anchor);
        }
        self.sync_layer_geometry();
        self.refresh_hud_info();
        self.flash_top_pill();
    }

    pub fn reset_fit(&self) {
        {
            let mut st = self.ivars().state.borrow_mut();
            if st.presented.is_video() || !st.viewport.has_image() {
                return;
            }
            st.viewport.set_fit();
        }
        self.sync_layer_geometry();
        self.refresh_hud_info();
        self.flash_top_pill();
    }

    pub fn zoom_actual_size(&self, anchor: Option<(f64, f64)>) {
        let bounds = self.bounds();
        let bs = self.backing_scale();
        {
            let mut st = self.ivars().state.borrow_mut();
            if st.presented.is_video() || !st.viewport.has_image() {
                return;
            }
            st.viewport
                .set_actual_size(bounds.size.width, bounds.size.height, bs, anchor);
        }
        self.sync_layer_geometry();
        self.refresh_hud_info();
        self.flash_top_pill();
    }

    pub fn toggle_fit_or_actual(&self, anchor: Option<(f64, f64)>) {
        let bounds = self.bounds();
        let bs = self.backing_scale();
        {
            let mut st = self.ivars().state.borrow_mut();
            if st.presented.is_video() || !st.viewport.has_image() {
                return;
            }
            st.viewport
                .toggle_fit_or_actual(bounds.size.width, bounds.size.height, bs, anchor);
        }
        self.sync_layer_geometry();
        self.refresh_hud_info();
        self.flash_top_pill();
    }

    pub fn rotate_cw(&self) {
        let bounds = self.bounds();
        let bs = self.backing_scale();
        {
            let mut st = self.ivars().state.borrow_mut();
            if st.presented.is_video() || !st.viewport.has_image() {
                return;
            }
            st.viewport
                .rotate_cw(bounds.size.width, bounds.size.height, bs);
        }
        self.sync_layer_geometry();
        self.refresh_hud_info();
    }

    pub fn rotate_ccw(&self) {
        let bounds = self.bounds();
        let bs = self.backing_scale();
        {
            let mut st = self.ivars().state.borrow_mut();
            if st.presented.is_video() || !st.viewport.has_image() {
                return;
            }
            st.viewport
                .rotate_ccw(bounds.size.width, bounds.size.height, bs);
        }
        self.sync_layer_geometry();
        self.refresh_hud_info();
    }

    pub fn toggle_play_pause(&self) {
        let player = self
            .ivars()
            .state
            .borrow()
            .video_player
            .as_ref()
            .map(|p| p.retain());
        let Some(player) = player else {
            return;
        };

        let started_playing = unsafe {
            if player.rate() > 0.001 {
                player.pause();
                false
            } else {
                let cur = player.currentTime().seconds();
                let dur = player
                    .currentItem()
                    .map(|item| item.duration().seconds())
                    .unwrap_or(0.0);
                if dur.is_finite() && dur > 0.0 && cur.is_finite() && cur >= (dur - 0.15).max(0.0) {
                    player.seekToTime(CMTime::with_seconds(0.0, 600));
                }
                player.play();
                true
            }
        };
        if started_playing {
            self.start_video_progress_timer();
        } else {
            self.stop_video_progress_timer();
        }
        self.tick_video_progress();
    }

    pub fn toggle_mute(&self) {
        let (muted, player) = {
            let mut st = self.ivars().state.borrow_mut();
            if !st.presented.is_video() {
                return;
            }
            st.video_is_muted = !st.video_is_muted;
            (
                st.video_is_muted,
                st.video_player.as_ref().map(|p| p.retain()),
            )
        };
        if let Some(player) = player {
            unsafe { player.setMuted(muted) };
        }
        self.show_toast(if muted {
            tr("已静音 (M)", "Muted (M)")
        } else {
            tr("已取消静音 (M)", "Unmuted (M)")
        });
        self.tick_video_progress();
    }

    pub fn seek_video_from_slider(&self) {
        let (target_secs, player) = {
            let st = self.ivars().state.borrow();
            let secs = st
                .hud
                .as_ref()
                .map(|h| h.video_slider.doubleValue())
                .unwrap_or(0.0);
            (secs, st.video_player.as_ref().map(|p| p.retain()))
        };
        if let Some(player) = player {
            unsafe {
                player.seekToTime(CMTime::with_seconds(target_secs.max(0.0), 600));
            }
            self.tick_video_progress();
        }
    }

    pub(super) fn is_video_playing(&self) -> bool {
        let st = self.ivars().state.borrow();
        if !st.presented.is_video() {
            return false;
        }
        st.video_player
            .as_ref()
            .map(|p| unsafe { p.rate() > 0.001 })
            .unwrap_or(false)
    }

    pub fn seek_video_by(&self, delta_secs: f64) {
        let player = self
            .ivars()
            .state
            .borrow()
            .video_player
            .as_ref()
            .map(|p| p.retain());
        let Some(player) = player else {
            return;
        };

        let target = unsafe {
            let cur = player.currentTime().seconds();
            let cur_clean = if cur.is_finite() && cur > 0.0 {
                cur
            } else {
                0.0
            };
            let dur = player
                .currentItem()
                .map(|item| item.duration().seconds())
                .unwrap_or(0.0);
            let raw_target = (cur_clean + delta_secs).max(0.0);
            let clamped = if dur.is_finite() && dur > 0.0 {
                raw_target.min(dur)
            } else {
                raw_target
            };
            player.seekToTime(CMTime::with_seconds(clamped, 600));
            clamped
        };

        self.tick_video_progress();
        self.flash_top_pill();
        let label = if delta_secs >= 0.0 {
            format!(
                "+{}s  {}",
                delta_secs.round() as i32,
                format_duration(target)
            )
        } else {
            format!(
                "{}s  {}",
                delta_secs.round() as i32,
                format_duration(target)
            )
        };
        self.show_toast(&label);
    }

    pub fn trash_current(&self) {
        let Some(path) = self.file_action_path() else {
            return;
        };

        let entry = self.ivars().state.borrow().entry;
        if entry.is_none() || entry != crate::core::gallery::PresentedEntry::read(&path) {
            self.show_toast(tr(
                "文件已变更，请重新打开",
                "File changed. Reopen it first.",
            ));
            return;
        }
        let was_video = self.ivars().state.borrow().presented.is_video();
        if was_video {
            self.stop_video_player();
        }

        match trash_file(&path) {
            Ok(()) => {
                let next_path = {
                    let mut st = self.ivars().state.borrow_mut();
                    st.loader.invalidate(&path);
                    st.gallery
                        .as_mut()
                        .and_then(|g| g.remove_current().cloned())
                };
                self.show_toast(tr("已移到废纸篓", "Moved to Trash"));
                if let Some(next) = next_path {
                    self.load_path(&next);
                } else {
                    self.clear_media(Some(tr(
                        "文件夹已无剩余图片或视频",
                        "No remaining images or videos in folder",
                    )));
                }
            }
            Err(err) => {
                if was_video {
                    self.load_video(&path);
                }
                let msg = match current_lang() {
                    crate::core::i18n::Lang::Zh => format!("移到废纸篓失败: {err}"),
                    crate::core::i18n::Lang::En => format!("Failed to move to Trash: {err}"),
                };
                self.show_toast(&msg);
            }
        }
    }

    pub fn reveal_current_in_finder(&self) {
        if let Some(path) = self.file_action_path() {
            reveal_in_finder(&path);
        }
    }

    pub fn open_current_externally(&self) {
        if let Some(path) = self.file_action_path() {
            if self.ivars().state.borrow().presented.is_video()
                && let Some(player) = self.ivars().state.borrow().video_player.as_ref()
            {
                unsafe { player.pause() };
            }
            open_with_default_app(&path);
        }
    }

    pub fn copy_current_image(&self) {
        if let Some(path) = self.file_action_path() {
            if copy_image_to_pasteboard(&path) {
                self.show_toast(tr("已复制图片", "Image Copied"));
            } else {
                self.show_toast(tr("复制图片失败", "Failed to Copy Image"));
            }
        }
    }

    pub fn copy_current_path(&self) {
        if let Some(path) = self.file_action_path()
            && copy_path_to_pasteboard(&path)
        {
            self.show_toast(tr("已复制文件路径", "Path Copied"));
        }
    }

    pub fn toggle_fullscreen(&self) {
        if let Some(win) = self.window() {
            win.toggleFullScreen(None);
        }
    }

    pub fn toggle_info_pin(&self) {
        let loc = {
            let mut st = self.ivars().state.borrow_mut();
            st.info_pinned = !st.info_pinned;
            st.last_mouse_loc
        };
        let pinned = self.ivars().state.borrow().info_pinned;
        self.show_toast(if pinned {
            tr("已固定信息栏 (I)", "Info Bar Pinned (I)")
        } else {
            tr("信息栏自动隐藏 (I)", "Info Bar Auto-Hide (I)")
        });
        self.update_hud_for_mouse(loc, false);
    }

    pub(super) fn handle_escape(&self) {
        if let Some(win) = self.window() {
            if win.styleMask().contains(NSWindowStyleMask::FullScreen) {
                win.toggleFullScreen(None);
                return;
            }
            win.close();
        } else {
            self.stop_video_player();
            let mtm = MainThreadMarker::from(self);
            NSApplication::sharedApplication(mtm).terminate(None);
        }
    }

    pub(super) fn sync_layer_geometry(&self) {
        let bounds = self.bounds();
        let bs = self.backing_scale();
        let st = self.ivars().state.borrow();

        if st.presented.is_video() {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            if let Some(ref vlayer) = st.video_layer {
                vlayer.setContentsScale(bs);
                vlayer.setFrame(bounds);
            }
            CATransaction::commit();
            return;
        }

        if !st.viewport.has_image() {
            return;
        }

        let (raw_w, raw_h) = st.viewport.raw_size();
        let scale = st
            .viewport
            .current_scale(bounds.size.width, bounds.size.height, bs);
        let (pan_x, pan_y) = st.viewport.pan();
        let (exif_sx, exif_sy, exif_rot) = st.viewport.exif_orientation().transform_components();
        let user_rot = -(st.viewport.rotation_quarters() as f64) * std::f64::consts::FRAC_PI_2;
        let total_rot = exif_rot + user_rot;

        let t_exif_flip = CATransform3D::new_scale(exif_sx, exif_sy, 1.0);
        let t_rot = CATransform3D::new_rotation(total_rot, 0.0, 0.0, 1.0);
        let t_scale = CATransform3D::new_scale(scale, scale, 1.0);
        let transform = t_exif_flip.concat(t_rot).concat(t_scale);

        let layer = &self.ivars().image_layer;
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        layer.setContentsScale(bs);
        layer.setBounds(CGRect::new(
            CGPoint::ZERO,
            CGSize::new(raw_w / bs, raw_h / bs),
        ));
        layer.setPosition(CGPoint::new(
            bounds.size.width * 0.5 + pan_x,
            bounds.size.height * 0.5 + pan_y,
        ));
        layer.setTransform(transform);
        unsafe {
            layer.setMinificationFilter(kCAFilterTrilinear);
            if scale >= 4.0 {
                layer.setMagnificationFilter(kCAFilterNearest);
            } else {
                layer.setMagnificationFilter(kCAFilterLinear);
            }
        }
        CATransaction::commit();
    }

    pub(super) fn refresh_hud_info(&self) {
        if self.ivars().state.borrow().presented.is_video() {
            self.tick_video_progress();
            return;
        }

        let bounds = self.bounds();
        let bs = self.backing_scale();
        let st = self.ivars().state.borrow();
        let Some(ref gallery) = st.gallery else {
            return;
        };
        let Some(path) = gallery.current_path() else {
            return;
        };

        let filename = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Velo".to_string());
        let idx = gallery.current_index() + 1;
        let total = gallery.len();

        let presented_path = st.presented.file_for_action(path);
        let (info_text, zoom_label) = if presented_path.is_none() {
            (
                format!(
                    "{filename}   |   {idx} / {total}   |   {}",
                    tr("正在载入…", "Loading…")
                ),
                "…".to_string(),
            )
        } else if let Some(img) = st.presented.image() {
            let (dw, dh) = st.viewport.exif_pixel_size();
            let scale = st
                .viewport
                .current_scale(bounds.size.width, bounds.size.height, bs);
            let pct = (scale * 100.0).round() as u32;
            let size_str = format_file_size(img.file_size);
            let info = format!(
                "{filename}   |   {idx} / {total}   |   {dw}×{dh}   |   {size_str}   |   {pct}%"
            );
            (info, format!("{pct}%"))
        } else {
            (
                format!(
                    "{filename}   |   {idx} / {total}   |   {}",
                    tr("无法显示", "Unable to Display")
                ),
                "—".to_string(),
            )
        };

        if let Some(ref hud) = st.hud {
            hud.set_info_text(&info_text, &zoom_label, bounds);
        }
        let desired_title = format!("{filename} ({idx}/{total})");
        let file_path = presented_path.map(Path::to_path_buf);
        drop(st);
        self.set_window_title_if_changed(&desired_title, file_path.as_deref());
    }

    pub(super) fn set_window_title_if_changed(&self, title: &str, represented_path: Option<&Path>) {
        {
            let mut st = self.ivars().state.borrow_mut();
            if st.last_window_title == title
                && st.last_represented_path.as_deref() == represented_path
            {
                return;
            }
            st.last_window_title = title.to_string();
            st.last_represented_path = represented_path.map(Path::to_path_buf);
        }
        if let Some(win) = self.window() {
            win.setTitle(&NSString::from_str(title));
            if let Some(p) = represented_path {
                win.setRepresentedFilename(&NSString::from_str(&p.to_string_lossy()));
            } else {
                win.setRepresentedFilename(&NSString::from_str(""));
            }
        }
    }

    pub(super) fn update_hud_for_mouse(&self, loc: CGPoint, reschedule_hide: bool) {
        let bounds = self.bounds();
        let should_schedule_hide = {
            let mut st = self.ivars().state.borrow_mut();
            if !st.has_media() {
                return;
            }
            if let Some(t) = st.hud_hide_timer.take() {
                t.invalidate();
            }

            let is_video = st.presented.is_video();
            let is_error = st.presented.is_decode_error();
            let near_bottom = !is_error
                && (loc.y <= 115.0
                    || st
                        .hud
                        .as_ref()
                        .is_some_and(|h| h.point_in_bottom_bar(loc, is_video)));
            let near_top = loc.y >= bounds.size.height - 80.0;
            let has_multiple = st.gallery.as_ref().is_some_and(|g| g.len() > 1);
            let near_left =
                has_multiple && loc.x <= 88.0 && loc.y > 90.0 && loc.y < bounds.size.height - 70.0;
            let near_right = has_multiple
                && loc.x >= bounds.size.width - 88.0
                && loc.y > 90.0
                && loc.y < bounds.size.height - 70.0;

            let top_visible = st.info_pinned || near_top || near_bottom || reschedule_hide;
            if let Some(ref hud) = st.hud {
                hud.set_chrome_visibility(
                    top_visible,
                    near_bottom,
                    near_left,
                    near_right,
                    is_video,
                );
            }

            reschedule_hide && !near_bottom && !near_left && !near_right
        };

        if should_schedule_hide {
            let view_ref = self.retain();
            let block = RcBlock::new(move |_timer: std::ptr::NonNull<NSTimer>| {
                let mut st = view_ref.ivars().state.borrow_mut();
                st.hud_hide_timer = None;
                let pinned = st.info_pinned && st.has_media();
                let is_video = st.presented.is_video();
                if let Some(ref hud) = st.hud {
                    hud.set_chrome_visibility(pinned, false, false, false, is_video);
                }
            });
            let timer = unsafe {
                NSTimer::scheduledTimerWithTimeInterval_repeats_block(1.6, false, &block)
            };
            self.ivars().state.borrow_mut().hud_hide_timer = Some(timer);
        }
    }

    pub(super) fn flash_top_pill(&self) {
        let should_schedule = {
            let mut st = self.ivars().state.borrow_mut();
            if !st.has_media() {
                return;
            }
            if let Some(t) = st.hud_hide_timer.take() {
                t.invalidate();
            }
            let is_video = st.presented.is_video();
            let is_error = st.presented.is_decode_error();
            let near_bottom = !is_error
                && st.mouse_in_view
                && (st.last_mouse_loc.y <= 115.0
                    || st
                        .hud
                        .as_ref()
                        .is_some_and(|h| h.point_in_bottom_bar(st.last_mouse_loc, is_video)));
            if let Some(ref hud) = st.hud {
                hud.set_chrome_visibility(true, near_bottom, false, false, is_video);
            }
            !st.info_pinned && !near_bottom
        };

        if should_schedule {
            let view_ref = self.retain();
            let block = RcBlock::new(move |_timer: std::ptr::NonNull<NSTimer>| {
                let mut st = view_ref.ivars().state.borrow_mut();
                st.hud_hide_timer = None;
                let pinned = st.info_pinned && st.has_media();
                let is_video = st.presented.is_video();
                if let Some(ref hud) = st.hud {
                    hud.set_chrome_visibility(pinned, false, false, false, is_video);
                }
            });
            let timer = unsafe {
                NSTimer::scheduledTimerWithTimeInterval_repeats_block(1.4, false, &block)
            };
            self.ivars().state.borrow_mut().hud_hide_timer = Some(timer);
        }
    }

    pub(super) fn show_toast(&self, msg: &str) {
        let bounds = self.bounds();
        {
            let mut st = self.ivars().state.borrow_mut();
            if let Some(t) = st.toast_hide_timer.take() {
                t.invalidate();
            }
            if let Some(ref hud) = st.hud {
                hud.show_toast(msg, bounds);
            }
        }
        let view_ref = self.retain();
        let block = RcBlock::new(move |_timer: std::ptr::NonNull<NSTimer>| {
            let mut st = view_ref.ivars().state.borrow_mut();
            st.toast_hide_timer = None;
            if let Some(ref hud) = st.hud {
                hud.hide_toast();
            }
        });
        let timer =
            unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(1.2, false, &block) };
        self.ivars().state.borrow_mut().toast_hide_timer = Some(timer);
    }

    pub(super) fn backing_scale(&self) -> f64 {
        self.window()
            .map(|w| w.backingScaleFactor())
            .filter(|&s| s >= 1.0)
            .unwrap_or(2.0)
    }

    pub(super) fn fit_window_to_image(&self, img_px_w: f64, img_px_h: f64) {
        let Some(win) = self.window() else {
            return;
        };
        if win.styleMask().contains(NSWindowStyleMask::FullScreen) {
            return;
        }
        let mtm = MainThreadMarker::from(self);
        let Some(screen) = win.screen().or_else(|| NSScreen::mainScreen(mtm)) else {
            return;
        };
        let vf = screen.visibleFrame();
        let bs = self.backing_scale();
        let (target_w, target_h) =
            compute_initial_window_size(img_px_w, img_px_h, bs, vf.size.width, vf.size.height);
        let cascade_step = (self.ivars().state.borrow().cascade_index % 6) as f64;
        let offset = cascade_step * 28.0;
        let base_x = vf.origin.x + (vf.size.width - target_w) * 0.5;
        let base_y = vf.origin.y + (vf.size.height - target_h) * 0.5;
        let max_x = (vf.origin.x + vf.size.width - target_w).max(vf.origin.x);
        let new_x = (base_x + offset).clamp(vf.origin.x, max_x).round();
        let new_y = (base_y - offset)
            .clamp(
                vf.origin.y,
                (vf.origin.y + vf.size.height - target_h).max(vf.origin.y),
            )
            .round();
        let frame = CGRect::new(CGPoint::new(new_x, new_y), CGSize::new(target_w, target_h));
        win.setFrame_display(frame, true);
    }

    pub(super) fn cursor_offset_from_center(&self, event: &NSEvent) -> (f64, f64) {
        let loc = self.convertPoint_fromView(event.locationInWindow(), None);
        let bounds = self.bounds();
        (
            loc.x - bounds.size.width * 0.5,
            loc.y - bounds.size.height * 0.5,
        )
    }
}
