use super::*;
use crate::platform::image_io::{THUMBNAIL_MAX_PX, decode_file_cg_image};
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::CGImage;
use std::collections::VecDeque;

// ImageIO returns an immutable, fully decoded bitmap. Only its owned retain crosses queues.
// Views, the cache and the pending queue are confined to the AppKit thread.
struct Decoded(CFRetained<CGImage>);
unsafe impl Send for Decoded {}

struct Request {
    target: objc2::rc::Weak<NSImageView>,
    hash: String,
    ext: String,
    px: u32,
    thumbnail: bool,
}

pub(super) struct PreviewLoader {
    busy: Cell<bool>,
    queue: RefCell<VecDeque<Request>>,
    cache: RefCell<mistkit::memory::ImageCache<Retained<NSImage>>>,
}

impl PreviewLoader {
    pub(super) fn new() -> Self {
        Self {
            busy: Cell::new(false),
            queue: RefCell::default(),
            cache: RefCell::new(mistkit::memory::ImageCache::new(3 * 1024 * 1024)),
        }
    }
    pub(super) fn trim(&self) {
        self.cache.borrow_mut().clear();
    }
    fn pump(self: &Rc<Self>, blobs: &BlobStore, mtm: MainThreadMarker) {
        if self.busy.get() {
            return;
        }
        let request = loop {
            let Some(req) = self.queue.borrow_mut().pop_front() else {
                return;
            };
            if req.target.load().is_some() {
                break req;
            }
        };
        self.busy.set(true);
        let owner = Rc::downgrade(self);
        let store = blobs.clone();
        let source = store.clone();
        let Request {
            hash,
            ext,
            px,
            target,
            thumbnail,
        } = request;
        let key = hash.clone();
        mistkit::app::background(
            mtm,
            move || {
                let path = if thumbnail {
                    source
                        .thumb_path(&hash)
                        .or_else(|_| source.blob_path(&hash, &ext))
                } else {
                    source.blob_path(&hash, &ext)
                };
                let image = decode_file_cg_image(&path.ok()?, Some(px as i32)).ok()?;
                Some(Decoded(image))
            },
            move |result, mtm| {
                let Some(loader) = owner.upgrade() else {
                    return;
                };
                if let Some(view) = target.load()
                    && let Some(Decoded(cg)) = result
                {
                    let bytes = CGImage::bytes_per_row(Some(&cg))
                        .saturating_mul(CGImage::height(Some(&cg)));
                    let img = NSImage::initWithCGImage_size(NSImage::alloc(), &cg, CGSize::ZERO);
                    view.setImage(Some(&img));
                    if thumbnail {
                        loader.cache.borrow_mut().insert(&key, px, img, bytes);
                    }
                }
                loader.busy.set(false);
                loader.pump(&store, mtm);
            },
        );
    }
}

impl HistoryPanelView {
    pub(super) fn show_image(
        &self,
        item: &ClipItem,
        target: &NSImageView,
        thumbnail: bool,
        mtm: MainThreadMarker,
    ) {
        let Some(hash) = item.blob_hash.as_deref() else {
            return;
        };
        let frame = target.frame().size;
        let scale = self.root.window().map_or(2., |w| w.backingScaleFactor());
        let limit = if thumbnail {
            THUMBNAIL_MAX_PX as u32
        } else {
            1600
        };
        let px = ((frame.width.max(frame.height) * scale).ceil() as u32).clamp(1, limit);
        let loader = &self.preview_loader;
        if thumbnail && let Some(img) = loader.cache.borrow_mut().get(hash, px) {
            target.setImage(Some(img));
            return;
        }
        let request = Request {
            target: objc2::rc::Weak::new(target),
            hash: hash.into(),
            ext: item.blob_ext.clone().unwrap_or_else(|| "png".into()),
            px,
            thumbnail,
        };
        {
            let mut queue = loader.queue.borrow_mut();
            // A fast scroll discards detached cells. Only the most recent preview is useful.
            queue.retain(|entry| {
                (thumbnail || entry.thumbnail)
                    && entry.target.load().is_some_and(|v| v.window().is_some())
            });
            if thumbnail {
                queue.push_back(request);
            } else {
                queue.push_front(request);
            }
        }
        loader.pump(&self.blobs, mtm);
    }
}
