use std::fs;
use std::path::Path;
use std::sync::Arc;

use block2::RcBlock;
use dispatch2::MainThreadBound;
use objc2::{DefinedClass, MainThreadMarker, Message};
use objc2_av_foundation::{
    AVLayerVideoGravityResizeAspect, AVMediaTypeVideo, AVPlayer, AVPlayerActionAtItemEnd,
    AVPlayerItem, AVPlayerItemStatus, AVPlayerLayer,
};
use objc2_core_foundation::CGSize;
use objc2_core_media::CMTime;
use objc2_foundation::NSTimer;
use objc2_quartz_core::CATransaction;

use crate::core::formats::{MediaKind, format_duration, format_file_size, media_kind};
use crate::core::i18n::{Lang, current_lang, tr};
use crate::core::viewport::Viewport;
use crate::decode::image_io::DecodedImage;
use crate::ui::path_to_nsurl;
use crate::ui::prefs_store::is_dark_appearance;

use super::{PREFETCH_RADIUS, PresentedMedia, VeloCanvasView, canvas_cg_bg};

impl VeloCanvasView {
    pub(super) fn load_path(&self, path: &Path) {
        self.load_path_with_prefetch(path, true);
    }

    pub(super) fn load_path_with_prefetch(&self, path: &Path, should_prefetch: bool) {
        {
            let mut st = self.ivars().state.borrow_mut();
            st.open_seq = st.open_seq.wrapping_add(1);
            st.entry = crate::core::gallery::PresentedEntry::read(path);
        }
        if media_kind(path) == Some(MediaKind::Video) {
            self.load_video(path);
            return;
        }

        // Immediately stop any active video so audio never leaks into the next photo,
        // and dismiss any previous DecodeError card so stale error text never lingers while loading.
        if self.ivars().state.borrow().presented.is_video() {
            self.stop_video_player();
        } else {
            let mut st = self.ivars().state.borrow_mut();
            if st.presented.is_decode_error() {
                st.presented = PresentedMedia::Empty;
                if let Some(ref hud) = st.hud {
                    hud.set_empty_state(false, None);
                }
            }
        }

        let mtm = MainThreadMarker::from(self);
        let prefetch = if should_prefetch {
            let st = self.ivars().state.borrow();
            st.gallery
                .as_ref()
                .map(|g| g.prefetch_paths(PREFETCH_RADIUS))
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        let bound_view = MainThreadBound::new(self.retain(), mtm);
        let cached = {
            let st = self.ivars().state.borrow();
            st.loader.request_current(
                st.requester_id,
                path.to_path_buf(),
                prefetch,
                move |loaded_path, result| {
                    let mtm = unsafe { MainThreadMarker::new_unchecked() };
                    let view = bound_view.get(mtm);
                    view.finish_image_load(&loaded_path, result);
                },
            )
        };

        if let Some(img) = cached {
            self.finish_image_load(path, Ok(img));
        } else {
            self.refresh_hud_info();
        }
    }

    pub(super) fn finish_image_load(&self, path: &Path, result: Result<Arc<DecodedImage>, String>) {
        if self.ivars().state.borrow().selected_path() != Some(path) {
            return;
        }
        match result {
            Ok(image) => self.apply_decoded_image(image),
            Err(err) => {
                self.stop_animation_timer();
                CATransaction::begin();
                CATransaction::setDisableActions(true);
                unsafe { self.ivars().image_layer.setContents(None) };
                CATransaction::commit();
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                let (card_sub, toast_msg) = match current_lang() {
                    Lang::Zh => (
                        format!("无法显示 {name}"),
                        format!("无法解码 {name}: {err}"),
                    ),
                    Lang::En => (
                        format!("Unable to display {name}"),
                        format!("Failed to decode {name}: {err}"),
                    ),
                };
                let mut st = self.ivars().state.borrow_mut();
                st.viewport = Viewport::default();
                st.presented = PresentedMedia::DecodeError(path.to_path_buf());
                if let Some(hud) = &st.hud {
                    hud.set_media_mode(false);
                    hud.set_empty_state(true, Some(&card_sub));
                }
                drop(st);
                self.refresh_hud_info();
                self.show_toast(&toast_msg);
            }
        }
    }

    pub(super) fn cancel_image_requests(&self) {
        let st = self.ivars().state.borrow();
        st.loader.unregister_requester(st.requester_id);
    }

    pub(super) fn load_video(&self, path: &Path) {
        self.cancel_image_requests();
        let mtm = MainThreadMarker::from(self);
        self.stop_animation_timer();
        self.stop_video_player();

        let Ok(url) = path_to_nsurl(path) else {
            self.show_toast(tr("无法打开视频路径", "Unable to open video path"));
            return;
        };
        let file_size = fs::metadata(path).map(|m| m.len()).unwrap_or(0);

        let item = unsafe { AVPlayerItem::playerItemWithURL(&url, mtm) };
        let player = unsafe { AVPlayer::playerWithPlayerItem(Some(&item), mtm) };
        let muted = self.ivars().state.borrow().video_is_muted;
        unsafe {
            player.setActionAtItemEnd(AVPlayerActionAtItemEnd::Pause);
            player.setMuted(muted);
            player.pause();
        }

        let mut unsupported_video_codec = false;
        unsafe {
            if let Some(media_video) = AVMediaTypeVideo {
                let asset = item.asset();
                #[allow(deprecated)]
                let video_tracks = asset.tracksWithMediaType(media_video);
                if !video_tracks.is_empty() {
                    let any_decodable = video_tracks
                        .iter()
                        .any(|t| t.isDecodable() || t.isPlayable());
                    if !any_decodable {
                        unsupported_video_codec = true;
                    }
                }
            }
        }

        // Fresh AVPlayerLayer per video inside dedicated layer-hosting view
        let player_layer = unsafe { AVPlayerLayer::playerLayerWithPlayer(Some(&player)) };
        let bg = canvas_cg_bg(is_dark_appearance(self));
        let bs = self.backing_scale();
        unsafe {
            if let Some(gravity) = AVLayerVideoGravityResizeAspect {
                player_layer.setVideoGravity(gravity);
            }
        }
        player_layer.setBackgroundColor(Some(&bg));
        player_layer.setContentsScale(bs);
        player_layer.setFrame(self.bounds());

        CATransaction::begin();
        CATransaction::setDisableActions(true);
        self.ivars().image_host_view.setHidden(true);
        unsafe {
            self.ivars().image_layer.setContents(None);
        }
        self.ivars().video_host_view.setFrame(self.bounds());
        self.ivars().video_root_layer.addSublayer(&player_layer);
        self.ivars().video_host_view.setHidden(false);
        CATransaction::commit();

        {
            let mut st = self.ivars().state.borrow_mut();
            st.presented = PresentedMedia::Video(path.to_path_buf());
            st.viewport = Viewport::default();
            st.video_file_size = file_size;
            st.video_first_frame_primed = false;
            st.video_player = Some(player.retain());
            st.video_layer = Some(player_layer);
            if let Some(ref hud) = st.hud {
                hud.set_empty_state(false, None);
                hud.set_media_mode(true);
                hud.set_center_play_visible(!unsupported_video_codec);
            }
        }

        self.start_video_progress_timer();
        self.tick_video_progress();
        self.flash_top_pill();

        if unsupported_video_codec {
            self.show_toast(tr(
                "此视频画面编码系统暂不支持，可右键用默认播放器打开",
                "Video codec unsupported natively — right-click to open with default player",
            ));
        }
    }

    pub(super) fn stop_video_player(&self) {
        let (timer, player, layer) = {
            let mut st = self.ivars().state.borrow_mut();
            if st.presented.is_video() {
                st.presented = PresentedMedia::Empty;
                if let Some(hud) = &st.hud {
                    hud.set_media_mode(false);
                }
            }
            st.video_file_size = 0;
            st.video_first_frame_primed = false;
            (
                st.video_progress_timer.take(),
                st.video_player.take(),
                st.video_layer.take(),
            )
        };
        if let Some(t) = timer {
            t.invalidate();
        }
        if let Some(p) = player {
            unsafe {
                p.pause();
                p.replaceCurrentItemWithPlayerItem(None);
            }
        }
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        if let Some(l) = layer {
            unsafe { l.setPlayer(None) };
            l.removeFromSuperlayer();
        }
        self.ivars().video_host_view.setHidden(true);
        self.ivars().image_host_view.setHidden(false);
        CATransaction::commit();
    }

    pub(super) fn stop_video_progress_timer(&self) {
        if let Some(t) = self.ivars().state.borrow_mut().video_progress_timer.take() {
            t.invalidate();
        }
    }

    pub(super) fn start_video_progress_timer(&self) {
        if self.ivars().state.borrow().video_progress_timer.is_some() {
            return;
        }
        let view_ref = self.retain();
        let block = RcBlock::new(move |_timer: std::ptr::NonNull<NSTimer>| {
            view_ref.tick_video_progress();
        });
        let timer =
            unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.15, true, &block) };
        self.ivars().state.borrow_mut().video_progress_timer = Some(timer);
    }

    pub(super) fn tick_video_progress(&self) {
        let (player, is_muted, file_size, needs_fit, needs_prime) = {
            let st = self.ivars().state.borrow();
            if !st.presented.is_video() {
                return;
            }
            (
                st.video_player.as_ref().map(|p| p.retain()),
                st.video_is_muted,
                st.video_file_size,
                st.needs_window_fit,
                !st.video_first_frame_primed,
            )
        };
        let Some(player) = player else {
            return;
        };

        let (is_playing, cur_secs, dur_secs, video_size, is_ready) = unsafe {
            let playing = player.rate() > 0.001;
            let cur = player.currentTime().seconds();
            let (dur, psize, ready) = match player.currentItem() {
                Some(item) => {
                    let d = item.duration().seconds();
                    let s = item.presentationSize();
                    let r = item.status() == AVPlayerItemStatus::ReadyToPlay;
                    (d, s, r)
                }
                None => (0.0, CGSize::ZERO, false),
            };
            (playing, cur, dur, psize, ready)
        };

        if needs_prime && is_ready {
            self.ivars().state.borrow_mut().video_first_frame_primed = true;
            if !is_playing {
                unsafe {
                    player.seekToTime(CMTime::with_seconds(0.0, 600));
                }
            }
        }

        if needs_fit && video_size.width > 1.0 && video_size.height > 1.0 {
            self.ivars().state.borrow_mut().needs_window_fit = false;
            self.fit_window_to_image(video_size.width, video_size.height);
        }

        let primed_now = self.ivars().state.borrow().video_first_frame_primed;
        if primed_now && !is_playing {
            self.stop_video_progress_timer();
        }

        let cur_clean = if cur_secs.is_finite() && cur_secs > 0.0 {
            cur_secs
        } else {
            0.0
        };
        let dur_clean = if dur_secs.is_finite() && dur_secs > 0.0 {
            dur_secs
        } else {
            0.0
        };
        let time_text = format!(
            "{} / {}",
            format_duration(cur_clean),
            format_duration(dur_clean)
        );

        let bounds = self.bounds();
        let st = self.ivars().state.borrow();
        if let Some(ref hud) = st.hud {
            hud.update_video_controls(is_playing, is_muted, cur_clean, dur_clean, &time_text);
            hud.set_center_play_visible(!is_playing);
        }

        if let Some(ref gallery) = st.gallery
            && let Some(path) = gallery.current_path()
        {
            let filename = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Velo".to_string());
            let idx = gallery.current_index() + 1;
            let total = gallery.len();
            let size_str = format_file_size(file_size);
            let info = if video_size.width > 1.0 && video_size.height > 1.0 {
                format!(
                    "{filename}   |   {idx} / {total}   |   {}×{}   |   {size_str}   |   {time_text}",
                    video_size.width.round() as u32,
                    video_size.height.round() as u32
                )
            } else {
                format!("{filename}   |   {idx} / {total}   |   {size_str}   |   {time_text}")
            };
            if let Some(ref hud) = st.hud {
                hud.set_info_text(&info, "", bounds);
            }
            let desired_title = format!("{filename} ({idx}/{total})");
            let file_path = path.clone();
            drop(st);
            self.set_window_title_if_changed(&desired_title, Some(&file_path));
        }
    }

    pub(super) fn apply_decoded_image(&self, img: Arc<DecodedImage>) {
        self.stop_animation_timer();

        let is_animated = img.is_animated();
        let (should_fit_window, display_px) = {
            let mut st = self.ivars().state.borrow_mut();
            st.viewport = Viewport::new(img.raw_width as f64, img.raw_height as f64, img.exif);
            st.animation_frame = 0;
            st.presented = PresentedMedia::Image(img);
            if let Some(ref hud) = st.hud {
                hud.set_empty_state(false, None);
                hud.set_media_mode(false);
            }
            let fit_win = std::mem::take(&mut st.needs_window_fit);
            (fit_win, st.viewport.display_pixel_size())
        };

        if should_fit_window {
            self.fit_window_to_image(display_px.0, display_px.1);
        }

        {
            let st = self.ivars().state.borrow();
            if let Some(presented_img) = st.presented.image() {
                CATransaction::begin();
                CATransaction::setDisableActions(true);
                self.ivars().image_host_view.setHidden(false);
                unsafe {
                    self.ivars().image_layer.setContents(Some(
                        DecodedImage::cg_image_as_any_object(presented_img.first_image()),
                    ));
                }
                CATransaction::commit();
            }
        }

        self.sync_layer_geometry();
        self.refresh_hud_info();
        self.flash_top_pill();

        if is_animated {
            self.schedule_next_animation_frame();
        }
    }

    pub(super) fn clear_media(&self, subtitle: Option<&str>) {
        self.cancel_image_requests();
        self.stop_animation_timer();
        self.stop_video_player();
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        unsafe {
            self.ivars().image_layer.setContents(None);
        }
        CATransaction::commit();

        let mut st = self.ivars().state.borrow_mut();
        st.gallery = None;
        st.presented = PresentedMedia::Empty;
        st.viewport = Viewport::default();
        st.needs_window_fit = true;
        if let Some(ref hud) = st.hud {
            hud.set_empty_state(true, subtitle);
        }
        drop(st);
        self.set_window_title_if_changed("Velo", None);
    }

    pub(super) fn stop_animation_timer(&self) {
        if let Some(t) = self.ivars().state.borrow_mut().animation_timer.take() {
            t.invalidate();
        }
    }

    pub(super) fn schedule_next_animation_frame(&self) {
        let delay = {
            let st = self.ivars().state.borrow();
            let Some(img) = st.presented.image() else {
                return;
            };
            if !img.is_animated() {
                return;
            }
            img.frames[st.animation_frame].delay_secs
        };

        let view_ref = self.retain();
        let block = RcBlock::new(move |_timer: std::ptr::NonNull<NSTimer>| {
            let next_cg = {
                let mut st = view_ref.ivars().state.borrow_mut();
                st.animation_timer = None;
                let Some(img) = st.presented.image().cloned() else {
                    return;
                };
                if !img.is_animated() {
                    return;
                }
                st.animation_frame = (st.animation_frame + 1) % img.frames.len();
                img
            };
            let frame_idx = view_ref.ivars().state.borrow().animation_frame;
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            unsafe {
                view_ref.ivars().image_layer.setContents(Some(
                    DecodedImage::cg_image_as_any_object(&next_cg.frames[frame_idx].image),
                ));
            }
            CATransaction::commit();
            view_ref.schedule_next_animation_frame();
        });

        let timer =
            unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(delay, false, &block) };
        self.ivars().state.borrow_mut().animation_timer = Some(timer);
    }
}
