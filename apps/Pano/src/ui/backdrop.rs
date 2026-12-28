use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool};
use objc2::{AnyThread, MainThreadMarker};
use objc2_app_kit::{
    NSAppearanceCustomization, NSColor, NSGradient, NSGradientDrawingOptions, NSImage,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGImage;
use objc2_quartz_core::{CALayer, kCAGravityResizeAspectFill};

use crate::core::model::default_blur;
use crate::core::theme::{IMAGE_SCRIM_RGBA, LIVE_SCRIM_RGBA, ResolvedTheme};
use crate::ui::glass::{PassThroughView, PassThroughVisualEffectView};
use crate::ui::tile_layer;

const IMAGE_MATTE: (f64, f64, f64, f64) = (0.16, 0.18, 0.23, 1.0);

pub(super) struct Backdrop {
    pub(super) host: Retained<PassThroughView>,
    live: Retained<PassThroughVisualEffectView>,
    surface: Retained<PassThroughView>,
    scrim: Retained<PassThroughView>,
    images: [Retained<CALayer>; 2],
}

impl Backdrop {
    pub(super) fn new(frame: CGRect, mtm: MainThreadMarker) -> Self {
        let host = PassThroughView::new(frame, mtm);
        host.setAlphaValue(0.0);
        host.layer().unwrap().setMasksToBounds(true);
        let live = PassThroughVisualEffectView::new_fullscreen_backdrop(host.bounds(), mtm);
        host.addSubview(&live);
        let surface = PassThroughView::new(host.bounds(), mtm);
        let surface_layer = surface.layer().unwrap();
        surface_layer.setMasksToBounds(true);
        let images = std::array::from_fn(|_| {
            let layer = CALayer::layer();
            layer.setBackgroundColor(Some(&tile_layer::rgba_tuple_cgcolor(IMAGE_MATTE)));
            layer.setContentsGravity(unsafe { kCAGravityResizeAspectFill });
            layer.setHidden(true);
            surface_layer.addSublayer(&layer);
            layer
        });
        host.addSubview(&surface);
        let scrim = PassThroughView::overlay(host.bounds(), LIVE_SCRIM_RGBA, mtm);
        host.addSubview(&scrim);
        let backdrop = Self {
            host,
            live,
            surface,
            scrim,
            images,
        };
        backdrop.layout(frame, frame.size);
        backdrop.set_background(&[], default_blur());
        backdrop
    }

    pub(super) fn layout(&self, region: CGRect, screen: CGSize) {
        let size = CGSize::new(region.size.width, region.origin.y + region.size.height);
        self.host.setFrame(CGRect::new(CGPoint::ZERO, size));
        self.surface.setFrame(region);
        self.scrim.setFrame(region);
        for image in &self.images {
            image.setFrame(CGRect::new(CGPoint::new(0.0, -region.origin.y), screen));
        }
    }

    pub(super) fn blend_below_menu(&self, menu_height: f64) {
        let height = self.host.bounds().size.height;
        let overlap = height - menu_height;
        if overlap <= 0.0 {
            self.live.setMaskImage(None);
            return;
        }
        let drawing = RcBlock::new(move |_: CGRect| {
            let Some(gradient) = NSGradient::initWithStartingColor_endingColor(
                NSGradient::alloc(),
                &NSColor::clearColor(),
                &NSColor::whiteColor(),
            ) else {
                return Bool::NO;
            };
            gradient.drawFromPoint_toPoint_options(
                CGPoint::ZERO,
                CGPoint::new(0.0, overlap),
                NSGradientDrawingOptions::DrawsAfterEndingLocation,
            );
            Bool::YES
        });
        let mask = NSImage::imageWithSize_flipped_drawingHandler(
            CGSize::new(8.0, height),
            false,
            &drawing,
        );
        self.live.setMaskImage(Some(&mask));
    }

    pub(super) fn theme(&self) -> ResolvedTheme {
        if self.live.isHidden() {
            ResolvedTheme::Dark
        } else {
            ResolvedTheme::Light
        }
    }

    pub(super) fn set_background(&self, levels: &[Retained<CGImage>], strength: u8) -> bool {
        let previous = self.theme();
        let amount = f64::from(strength.min(100)) / 100.0;
        self.live.setHidden(!levels.is_empty());
        if levels.is_empty() {
            self.live.setAlphaValue(amount);
        }
        let position = amount * levels.len().saturating_sub(1) as f64;
        let index = position.floor() as usize;
        let mix = position.fract() as f32;
        for (offset, layer) in self.images.iter().enumerate() {
            let image = levels
                .get(index + offset)
                .filter(|_| offset == 0 || mix > 0.0);
            layer.setHidden(image.is_none());
            unsafe {
                layer.setContents(
                    image.map(|bitmap| &*(&**bitmap as *const CGImage as *const AnyObject)),
                );
            }
        }
        self.images[1].setOpacity(mix);
        let theme = self.theme();
        if previous == theme {
            return false;
        }
        let tint = if levels.is_empty() {
            LIVE_SCRIM_RGBA
        } else {
            IMAGE_SCRIM_RGBA
        };
        self.scrim
            .layer()
            .unwrap()
            .setBackgroundColor(Some(&tile_layer::rgba_tuple_cgcolor(tint)));
        if let Some(window) = self.host.window() {
            window.setAppearance(crate::ui::ns_appearance(theme).as_deref());
        }
        true
    }
}
