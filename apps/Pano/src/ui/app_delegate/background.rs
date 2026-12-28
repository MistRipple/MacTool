use super::*;
use crate::platform::background::{self, DecodedImage, ImageError};
use objc2_foundation::NSArray;
use objc2_quartz_core::CATransaction;

impl PanoAppDelegate {
    pub(super) fn use_background(&self, mode: BackgroundMode, mtm: MainThreadMarker) {
        if self.ivars().loading_background.get() {
            return;
        }
        match mode {
            BackgroundMode::Live => self.display_background(None, mtm),
            BackgroundMode::Image if self.ivars().settings.borrow().has_background_image => {
                self.load_background(None, mtm);
            }
            BackgroundMode::Image => self.choose_background_image(mtm),
        }
    }

    pub(super) fn choose_background_image(&self, mtm: MainThreadMarker) {
        let Some(host) = self.sheet_host_window() else {
            return;
        };
        if self.ivars().loading_background.get() || self.ivars().modal_open.replace(true) {
            return;
        }
        let panel = NSOpenPanel::openPanel(mtm);
        panel.setAppearance(crate::ui::system_ns_appearance().as_deref());
        panel.setCanChooseDirectories(false);
        panel.setCanChooseFiles(true);
        panel.setAllowsMultipleSelection(false);
        let types =
            ["jpg", "jpeg", "png", "heic", "heif", "webp", "tif", "tiff"].map(NSString::from_str);
        #[allow(deprecated)]
        panel.setAllowedFileTypes(Some(&NSArray::from_retained_slice(&types)));
        let owner = self.retain();
        let picker = panel.clone();
        let completion = RcBlock::new(move |response: NSModalResponse| {
            picker.orderOut(None);
            owner.ivars().modal_open.set(false);
            if response == NSModalResponseOK
                && let Some(path) = picker.URL().and_then(|url| url.path())
            {
                owner.load_background(Some(PathBuf::from(path.to_string())), mtm);
            }
        });
        panel.beginSheetModalForWindow_completionHandler(&host, &completion);
    }

    pub(super) fn load_background(&self, selection: Option<PathBuf>, mtm: MainThreadMarker) {
        if self.ivars().loading_background.replace(true) {
            return;
        }
        if let Some(ctrl) = self.ivars().settings_ctrl.borrow().as_ref() {
            ctrl.set_loading_background(true);
        }
        let max_edge = NSScreen::screens(mtm)
            .iter()
            .map(|screen| {
                let size = screen.frame().size;
                (size.width.max(size.height) * screen.backingScaleFactor()).ceil() as i32
            })
            .max()
            .unwrap_or(4096);
        let owner = self.retain();
        let restoring = selection.is_none();
        mistkit::app::background(
            mtm,
            move || background::load(selection.as_deref(), max_edge),
            move |result, mtm| {
                owner.ivars().loading_background.set(false);
                if let Some(ctrl) = owner.ivars().settings_ctrl.borrow().as_ref() {
                    ctrl.set_loading_background(false);
                }
                match result {
                    Ok(image) => owner.display_background(Some(image), mtm),
                    Err(error) => {
                        if restoring {
                            let mut settings = owner.ivars().settings.borrow().clone();
                            settings.has_background_image = false;
                            owner.apply_settings(settings, mtm);
                        }
                        let detail = match error {
                            ImageError::File(error) => error.to_string(),
                            ImageError::Invalid => i18n::t("图片无效或不完整，请选择其他图片。", "This image is invalid or incomplete. Choose another image.").to_owned(),
                            ImageError::TooLarge => i18n::t("请选择不超过 64 MB、1 亿像素且单边不超过 32768 像素的图片。", "Choose an image up to 64 MB, 100 megapixels and 32,768 pixels per side.").to_owned(),
                        };
                        owner.settings_warning(
                            i18n::t("无法载入背景图片", "Could Not Load Background"),
                            &detail,
                            mtm,
                        );
                    }
                }
                owner.finish_pending_quit(mtm);
            },
        );
    }

    pub(super) fn render_background(&self) {
        let iv = self.ivars();
        let image = iv.background_image.borrow();
        let levels = image.as_ref().map_or(&[][..], DecodedImage::levels);
        let strength = if levels.is_empty() {
            iv.settings.borrow().live_blur
        } else {
            iv.settings.borrow().image_blur
        };
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        if let Some(view) = iv.launchpad_view.borrow().as_ref() {
            view.set_background(levels, strength);
        }
        if let Some(cover) = iv.menubar_cover.borrow().as_ref() {
            cover.set_background(levels, strength);
        }
        CATransaction::commit();
    }

    pub(super) fn preview_blur(&self, strength: u8) {
        let iv = self.ivars();
        if iv.loading_background.get() || iv.settings.borrow().blur_strength() == strength {
            return;
        }
        iv.settings.borrow_mut().set_blur_strength(strength);
        if let Some(view) = iv.launchpad_view.borrow().as_ref() {
            view.update_settings_only(iv.settings.borrow().clone());
        }
        self.render_background();
        if let Some(timer) = iv.blur_save_timer.take() {
            timer.invalidate();
        }
        let owner = objc2::rc::Weak::new(self);
        let save = RcBlock::new(move |_: NonNull<NSTimer>| {
            if let Some(owner) = owner.load() {
                owner.persist_settings(MainThreadMarker::from(&*owner));
            }
        });
        let timer =
            unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.2, false, &save) };
        iv.blur_save_timer.replace(Some(timer));
    }

    fn display_background(&self, image: Option<DecodedImage>, mtm: MainThreadMarker) {
        let mut settings = self.ivars().settings.borrow().clone();
        settings.background = if image.is_some() {
            settings.has_background_image = true;
            BackgroundMode::Image
        } else {
            BackgroundMode::Live
        };
        if self.ivars().launchpad_view.borrow().is_some() {
            self.ivars().background_image.replace(image);
            self.render_background();
        }
        if settings != *self.ivars().settings.borrow() {
            self.apply_settings(settings, mtm);
        }
    }
}
