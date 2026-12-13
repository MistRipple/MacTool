use std::path::{Path, PathBuf};
use std::sync::Arc;

use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly, extern_class, msg_send};
use objc2_app_kit::{NSAutoresizingMaskOptions, NSImage, NSImageScaling, NSImageView, NSView};
use objc2_av_foundation::{AVAsset, AVPlayer, AVPlayerItem};
use objc2_core_foundation::{CFData, CFDictionary, CFNumber, CFString, CFType, CFURL};
use objc2_foundation::{NSData, NSURL};
use objc2_image_io::{
    CGImageSource, kCGImagePropertyGIFDelayTime, kCGImagePropertyGIFDictionary,
    kCGImagePropertyGIFUnclampedDelayTime,
};

use crate::core::settings::{RecordingFormat, RecordingQuality};
use crate::platform::output::{RecordingDraft, SaveDestination, ShareFile, UnsavedGif};
use crate::platform::share_video::{export_share_video, mix_share_audio};

// AVKit owns the video layer and the accessible transport/scrubber inside this dedicated NSView.
#[link(name = "AVKit", kind = "framework")]
unsafe extern "C" {}
extern_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    struct AVPlayerView;
);

pub(super) enum Media {
    Disk(RecordingDraft),
    MemoryGif(UnsavedGif),
}

impl Media {
    pub(super) fn name(&self) -> &Path {
        match self {
            Self::Disk(file) => Path::new(file.path.file_name().unwrap_or_default()),
            Self::MemoryGif(gif) => Path::new(&gif.suggested_name),
        }
    }

    pub(super) fn byte_len(&self) -> u64 {
        match self {
            Self::Disk(file) => file.byte_len(),
            Self::MemoryGif(gif) => gif.bytes().len() as u64,
        }
    }

    pub(super) fn save_to(&self, destination: SaveDestination) -> Result<PathBuf, String> {
        match self {
            Self::Disk(file) => file.save_to(destination),
            Self::MemoryGif(gif) => gif.save_to(destination),
        }
    }

    pub(super) fn set_retained(&self, retained: bool) {
        if let Self::Disk(file) = self {
            if retained {
                file.preserve_on_close();
            } else {
                file.discard_on_close();
            }
        }
    }

    pub(super) fn prepare_copy(
        &self,
        format: RecordingFormat,
        quality: RecordingQuality,
        cached: Option<Arc<ShareFile>>,
    ) -> Result<(ShareFile, Option<Arc<ShareFile>>), String> {
        if let Some(cached) = cached {
            return Ok((cached.duplicate()?, Some(cached)));
        }
        let file = match self {
            Self::MemoryGif(gif) => return Ok((gif.prepare_share()?, None)),
            Self::Disk(file) => file,
        };
        if format == RecordingFormat::Mp4
            && (quality == RecordingQuality::Original || file.needs_audio_mix)
        {
            let share = Arc::new(ShareFile::new(self.name())?);
            let source = file.media_path()?;
            if quality == RecordingQuality::Original {
                export_share_video(&source, share.path())?;
            } else {
                mix_share_audio(&source, share.path())?;
            }
            Ok((share.duplicate()?, Some(share)))
        } else {
            Ok((file.prepare_share()?, None))
        }
    }

    pub(super) fn display(
        &self,
        format: RecordingFormat,
        path: Option<&Path>,
        root: &NSView,
        mtm: MainThreadMarker,
    ) -> Option<Retained<AVPlayer>> {
        let frame = root.bounds();
        let fill = NSAutoresizingMaskOptions::ViewWidthSizable
            | NSAutoresizingMaskOptions::ViewHeightSizable;
        match (format, self) {
            (RecordingFormat::Mp4, Self::Disk(_)) => {
                let url = NSURL::from_file_path(path?)?;
                let item = unsafe { AVPlayerItem::initWithURL(AVPlayerItem::alloc(mtm), &url) };
                let player =
                    unsafe { AVPlayer::initWithPlayerItem(AVPlayer::alloc(mtm), Some(&item)) };
                let view: Retained<AVPlayerView> =
                    unsafe { msg_send![mtm.alloc::<AVPlayerView>(), initWithFrame: frame] };
                view.setAutoresizingMask(fill);
                unsafe {
                    const AV_PLAYER_VIEW_CONTROLS_STYLE_INLINE: isize = 1;
                    let _: () =
                        msg_send![&*view, setControlsStyle: AV_PLAYER_VIEW_CONTROLS_STYLE_INLINE];
                    let _: () = msg_send![&*view, setShowsSharingServiceButton: false];
                    let _: () = msg_send![&*view, setPlayer: &*player];
                }
                root.addSubview(&view);
                Some(player)
            }
            _ => {
                let image = match self {
                    Self::Disk(_) => NSURL::from_file_path(path?)
                        .map(|url| NSImage::initByReferencingURL(mtm.alloc(), &url)),
                    Self::MemoryGif(gif) => {
                        NSImage::initWithData(mtm.alloc(), &NSData::with_bytes(gif.bytes()))
                    }
                };
                let view = NSImageView::initWithFrame(mtm.alloc(), frame);
                view.setAutoresizingMask(fill);
                view.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
                view.setImage(image.as_deref());
                view.setAnimates(true);
                root.addSubview(&view);
                None
            }
        }
    }

    /// Reading an AVAsset duration or traversing GIF frame metadata may involve disk I/O.
    pub(super) fn duration(&self, format: RecordingFormat, path: Option<&Path>) -> Option<f64> {
        let seconds = match (format, self) {
            (RecordingFormat::Mp4, Self::Disk(_)) => {
                let url = NSURL::from_file_path(path?)?;
                #[allow(deprecated)]
                unsafe {
                    AVAsset::assetWithURL(&url).duration().seconds()
                }
            }
            (RecordingFormat::Gif, _) => {
                let source = match self {
                    Self::Disk(_) => unsafe {
                        CGImageSource::with_url(&*CFURL::from_file_path(path?)?, None)
                    },
                    Self::MemoryGif(gif) => unsafe {
                        CGImageSource::with_data(&CFData::from_bytes(gif.bytes()), None)
                    },
                }?;
                (0..unsafe { source.count() })
                    .map(|index| frame_delay(&source, index))
                    .sum::<Option<f64>>()?
            }
            _ => return None,
        };
        (seconds.is_finite() && seconds >= 0.0).then_some(seconds)
    }
}

fn frame_delay(source: &CGImageSource, index: usize) -> Option<f64> {
    // ImageIO dictionaries contain CFType values; validate both the nested dictionary and number.
    fn value<'a>(dict: &'a CFDictionary, key: &CFString) -> Option<&'a CFType> {
        unsafe {
            dict.value((key as *const CFString).cast())
                .cast::<CFType>()
                .as_ref()
        }
    }
    let props = unsafe { source.properties_at_index(index, None) }?;
    let gif =
        value(&props, unsafe { kCGImagePropertyGIFDictionary })?.downcast_ref::<CFDictionary>()?;
    [unsafe { kCGImagePropertyGIFUnclampedDelayTime }, unsafe {
        kCGImagePropertyGIFDelayTime
    }]
    .iter()
    .find_map(|key| value(gif, key)?.downcast_ref::<CFNumber>()?.as_f64())
}
