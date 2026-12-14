use super::*;
use objc2::AnyThread;
use objc2_app_kit::NSImage;
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::CGImage;
use objc2_foundation::NSNotificationCenter;

pub(super) const MAX_SHOTS: usize = 5;
const IMAGE_BYTES: usize = 12 * 1024 * 1024;

// Immutable, individually retained ImageIO output is the only UI payload crossing queues.
struct Decoded(CFRetained<CGImage>);
unsafe impl Send for Decoded {}

fn load(app: &str, index: usize, url: &str, limit: i32) -> Option<Decoded> {
    let path = fetch_screenshot_to_cache(app, index, url)
        .or_else(|| crate::platform::remote_screenshot_cache_path(app, index, url))?;
    let mut px = limit;
    while px > 0 {
        let image = mistkit::thumbnail::from_file(&path, px)?;
        if CGImage::bytes_per_row(Some(&image)).checked_mul(CGImage::height(Some(&image)))?
            <= IMAGE_BYTES
        {
            return Some(Decoded(image));
        }
        // A wide-gamut representation can have more than four bytes per pixel.
        px /= 2;
    }
    None
}

#[derive(PartialEq, Eq)]
struct Page {
    app: String,
    urls: Vec<String>,
    px: i32,
}

/// Bind a completion to its own card. Rebuilding the whole detail page for each
/// downloaded image would reset scroll positions and keep old layers alive.
struct Slot {
    bounds: CGRect,
    card: Retained<MistCardView>,
    image: Retained<NSImageView>,
    placeholder: Retained<NSTextField>,
    gallery: bool,
}
impl Slot {
    fn show(&self, image: Option<&NSImage>, loading: bool, lang: Lang) {
        self.image.setImage(image);
        self.placeholder.setHidden(image.is_some());
        if let Some(image) = image {
            if self.gallery {
                let size = image.size();
                let area = self.bounds;
                let scale = (area.size.width / size.width.max(1.0))
                    .min(area.size.height / size.height.max(1.0));
                let fit = CGSize::new(size.width * scale, size.height * scale);
                self.card.setFrame(CGRect::new(
                    CGPoint::new(
                        area.origin.x + (area.size.width - fit.width) * 0.5,
                        area.origin.y + (area.size.height - fit.height) * 0.5,
                    ),
                    fit,
                ));
                self.image.setFrame(CGRect::new(CGPoint::ZERO, fit));
            }
        } else {
            self.placeholder
                .setStringValue(&NSString::from_str(if loading {
                    lang.pick("正在加载预览图…", "Loading screenshot…")
                } else {
                    lang.pick("预览图暂不可用", "Screenshot unavailable")
                }));
        }
    }
}

/// Only the active detail or gallery owns images. One worker at a time, even across page changes.
#[derive(Default)]
pub(super) struct Screenshots {
    page: Option<Arc<Page>>,
    images: [Option<Retained<NSImage>>; MAX_SHOTS],
    queue: Vec<usize>,
    busy: Option<usize>,
    focus: Option<usize>,
    slots: [Option<Slot>; MAX_SHOTS],
}
impl Screenshots {
    // Thumbnails are small. The gallery decodes only the focused slide and its
    // immediate neighbors. Native scrolling can move past an in-flight request.
    fn wanted(&self, index: usize) -> bool {
        self.focus.is_none_or(|i| i.abs_diff(index) <= 1)
    }
    fn schedule(&mut self, focus: Option<usize>, lang: Lang) {
        self.focus = focus;
        self.queue.clear();
        let Some(page) = &self.page else { return };
        for i in (0..page.urls.len()).rev() {
            if !self.wanted(i) {
                self.images[i] = None;
                if let Some(slot) = &self.slots[i] {
                    slot.show(None, true, lang);
                }
            } else if self.images[i].is_none() {
                self.queue.push(i);
            }
        }
        if let Some(i) = focus {
            self.queue
                .sort_by_key(|&idx| std::cmp::Reverse(idx.abs_diff(i)));
        }
    }
    pub(super) fn clear(&mut self) {
        if self.images.iter().any(Option::is_some) {
            mistkit::memory::release_unused_pages();
        }
        self.slots = Default::default();
        self.page = None;
        self.focus = None;
        self.images = Default::default();
        self.queue.clear();
    }
}

impl HubWindowController {
    pub(super) fn screenshot_card(
        &self,
        index: usize,
        bounds: CGRect,
        gallery: bool,
        mtm: MainThreadMarker,
    ) -> Retained<MistCardView> {
        let card = MistCardView::new(bounds, SurfaceStyle::ScreenshotFrame, true, mtm);
        let image = NSImageView::initWithFrame(
            NSImageView::alloc(mtm),
            CGRect::new(CGPoint::ZERO, bounds.size),
        );
        image.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        card.addSubview(&image);
        let placeholder = make_colored_label("", 12., false, &NSColor::secondaryLabelColor(), mtm);
        placeholder.setAlignment(NSTextAlignment::Center);
        placeholder.setFrame(CGRect::new(
            CGPoint::new(12., bounds.size.height * 0.5 - 10.),
            CGSize::new(bounds.size.width - 24., 20.),
        ));
        card.addSubview(&placeholder);
        let mut state = self.ivars().screenshots.borrow_mut();
        let slot = Slot {
            bounds,
            card: card.clone(),
            image,
            placeholder,
            gallery,
        };
        slot.show(
            state.images[index].as_deref(),
            state.busy == Some(index) || state.queue.contains(&index),
            self.ivars().lang.get(),
        );
        state.slots[index] = Some(slot);
        card
    }

    pub(super) fn request_screenshots(
        &self,
        spec: &ManagedAppSpec,
        points: f64,
        focus: Option<usize>,
        mtm: MainThreadMarker,
    ) {
        let scale = self.ivars().window.backingScaleFactor();
        let px = (points * scale).ceil().clamp(1., 1664.) as i32;
        let mut state = self.ivars().screenshots.borrow_mut();
        let urls = &spec.screenshots[..spec.screenshots.len().min(MAX_SHOTS)];
        if !state
            .page
            .as_ref()
            .is_some_and(|p| p.app == spec.id && p.px == px && p.urls == urls)
        {
            state.clear();
            state.page = Some(Arc::new(Page {
                app: spec.id.clone(),
                urls: urls.to_vec(),
                px,
            }));
            state.schedule(focus, self.ivars().lang.get());
        } else if state.focus != focus {
            state.schedule(focus, self.ivars().lang.get());
        }
        drop(state);
        self.load_next_screenshot(mtm);
    }
    pub(super) fn observe_gallery(&self, scroll: &NSScrollView) {
        let clip = scroll.contentView();
        clip.setPostsBoundsChangedNotifications(true);
        unsafe {
            NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
                self,
                objc2::sel!(hubGalleryScrolled:),
                Some(objc2_app_kit::NSViewBoundsDidChangeNotification),
                Some(&clip),
            );
        }
    }
    pub(super) fn detach_carousel(&self) {
        if let Some(scroll) = self.ivars().detail_carousel_scroll.take() {
            let clip = scroll.contentView();
            unsafe {
                NSNotificationCenter::defaultCenter().removeObserver_name_object(
                    self,
                    Some(objc2_app_kit::NSViewBoundsDidChangeNotification),
                    Some(&clip),
                );
            }
        }
        self.ivars().screenshots.borrow_mut().slots = Default::default();
    }

    pub(super) fn update_gallery(&self, mtm: MainThreadMarker) {
        let v = self.ivars();
        let Some(scroll) = v.detail_carousel_scroll.borrow().clone() else {
            return;
        };
        let mut state = v.screenshots.borrow_mut();
        let Some(page) = state.page.as_ref() else {
            return;
        };
        let x = scroll.contentView().bounds().origin.x;
        let idx = ((x / v.detail_carousel_step.get().max(1.)).round() as usize)
            .min(page.urls.len().saturating_sub(1));
        if state.focus == Some(idx) {
            return;
        }
        state.schedule(Some(idx), v.lang.get());
        drop(state);
        if let Ok(mut current) = v.lightbox_screenshot.try_borrow_mut()
            && let Some((_, i)) = current.as_mut()
        {
            *i = idx;
        }
        self.load_next_screenshot(mtm);
    }

    fn load_next_screenshot(&self, mtm: MainThreadMarker) {
        let mut state = self.ivars().screenshots.borrow_mut();
        if state.busy.is_some() {
            return;
        }
        let Some(page) = state.page.clone() else {
            return;
        };
        let Some(idx) = state.queue.pop() else { return };
        state.busy = Some(idx);
        let request = page.clone();
        let weak = objc2::rc::Weak::new(self);
        mistkit::app::background(
            mtm,
            move || load(&request.app, idx, &request.urls[idx], request.px),
            move |result, mtm| {
                let Some(ctrl) = weak.load() else {
                    return;
                };
                let mut state = ctrl.ivars().screenshots.borrow_mut();
                state.busy = None;
                let current =
                    state.wanted(idx) && state.page.as_ref().is_some_and(|p| Arc::ptr_eq(p, &page));
                if current {
                    state.queue.retain(|&other| other != idx);
                    state.images[idx] = result.map(|Decoded(cg)| {
                        NSImage::initWithCGImage_size(NSImage::alloc(), &cg, CGSize::ZERO)
                    });
                }
                if current && let Some(slot) = &state.slots[idx] {
                    slot.show(state.images[idx].as_deref(), false, ctrl.ivars().lang.get());
                }
                drop(state);
                ctrl.load_next_screenshot(mtm);
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gallery_schedule_tracks_focus_and_prioritizes_current_slide() {
        let mut state = Screenshots {
            page: Some(Arc::new(Page {
                app: "demo".into(),
                urls: vec![String::new(); 5],
                px: 800,
            })),
            ..Default::default()
        };
        state.schedule(None, Lang::En);
        assert_eq!(state.queue.len(), 5);
        state.schedule(Some(0), Lang::En);
        assert_eq!(state.queue, vec![1, 0]);
        state.schedule(Some(2), Lang::En);
        assert_eq!(state.queue.len(), 3);
        assert_eq!(state.queue.pop(), Some(2));
        state.schedule(Some(4), Lang::En);
        assert_eq!(state.queue, vec![3, 4]);
        assert!(!state.wanted(0));
    }
}
