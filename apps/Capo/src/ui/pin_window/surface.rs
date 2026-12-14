//! The pin window follows the whole document. Only the portion near a display
//! gets a pixel backing store. The border and shadow belong to the outer host.
use super::*;
use objc2_core_graphics::CGInterpolationQuality;
use objc2_quartz_core::CALayerDelegate;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Viewport {
    frame: Rect,
    image: Rect,
    scale: f64,
}

impl Viewport {
    fn layout(
        pin: &PinState,
        window: Rect,
        screens: impl Iterator<Item = Rect>,
        scale: f64,
    ) -> Option<Self> {
        let visible = screens
            .filter_map(|s| s.intersect(window))
            .reduce(Rect::union)?;
        // A moving pin can reuse its current strip until a new band becomes visible.
        // Clip the band to the document, including half-point Retina edges.
        const BAND: f64 = 96.;
        let low = |p: f64| ((p / BAND).floor() * BAND - BAND).max(0.);
        let high = |p: f64, limit: f64| ((p / BAND).ceil() * BAND + BAND).min(limit);
        let x = low(visible.x - window.x);
        let y = low(visible.y - window.y);
        let right = high(visible.max_x() - window.x, window.width);
        let top = high(visible.max_y() - window.y, window.height);
        let frame = Rect::new(x, y, right - x, top - y);
        let image = pin.image_rect(Rect::new(-x, -y, window.width, window.height));
        Some(Self {
            frame,
            image,
            scale,
        })
    }
}

pub(super) struct SurfaceState {
    original: CFRetained<CGImage>,
    layer: Retained<CALayer>,
    viewport: Cell<Option<Viewport>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SurfaceState]
    pub(super) struct PinSurface;
    unsafe impl NSObjectProtocol for PinSurface {}
    unsafe impl CALayerDelegate for PinSurface {
        #[unsafe(method(drawLayer:inContext:))]
        fn draw(&self, _layer: &CALayer, ctx: &CGContext) {
            let Some(viewport) = self.ivars().viewport.get() else {
                return;
            };
            let r = viewport.image;
            let source = &self.ivars().original;
            let native = CGImage::width(Some(source)) as f64 == r.width * viewport.scale
                && CGImage::height(Some(source)) as f64 == r.height * viewport.scale;
            CGContext::set_interpolation_quality(
                Some(ctx),
                if native {
                    CGInterpolationQuality::None
                } else {
                    CGInterpolationQuality::High
                },
            );
            // Quartz clips the draw to this layer's small backing store. Translate
            // the original instead of resizing an earlier raster or cropping twice.
            CGContext::draw_image(Some(ctx), cg_rect(r), Some(source));
        }
    }
);

fn cg_rect(r: Rect) -> CGRect {
    CGRect::new(CGPoint::new(r.x, r.y), CGSize::new(r.width, r.height))
}

impl PinSurface {
    pub(super) fn new(
        host: &CALayer,
        original: CFRetained<CGImage>,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let layer = CALayer::layer();
        if crate::platform::pasteboard::is_hdr_image(&original) {
            crate::ui::configure_hdr_preview_layer(&layer);
        }
        let this = mtm.alloc::<Self>().set_ivars(SurfaceState {
            original,
            layer: layer.clone(),
            viewport: Cell::new(None),
        });
        let surface: Retained<Self> = unsafe { msg_send![super(this), init] };
        layer.setDelegate(Some(ProtocolObject::from_ref(&*surface)));
        host.addSublayer(&layer);
        surface
    }

    pub(super) fn detach(&self) {
        self.ivars().layer.setDelegate(None);
        self.ivars().layer.removeFromSuperlayer();
    }

    pub(super) fn sync(&self, pin: &PinState, window: Rect, scale: f64, mtm: MainThreadMarker) {
        let screens = NSScreen::screens(mtm);
        let viewport = Viewport::layout(
            pin,
            window,
            screens.iter().map(|s| {
                let r = s.frame();
                Rect::new(r.origin.x, r.origin.y, r.size.width, r.size.height)
            }),
            scale,
        );
        if self.ivars().viewport.replace(viewport) == viewport {
            return;
        }
        let layer = &self.ivars().layer;
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        if let Some(v) = viewport {
            layer.setContentsScale(v.scale);
            layer.setFrame(cg_rect(v.frame));
            // Zoom also changes the mapping when the visible band's size stays fixed.
            layer.setNeedsDisplay();
        } else {
            layer.setFrame(CGRect::ZERO);
            unsafe { layer.setContents(None) };
        }
        CATransaction::commit();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn long_pin_paints_only_onscreen_bands_and_moves_with_the_window() {
        let pin = PinState::new(1, 880., 32000., 2.);
        let screen = Rect::new(-1600., 0., 1600., 900.);
        let layout = |y| {
            Viewport::layout(
                &pin,
                Rect::new(-800., y, 440., 16000.),
                [screen].into_iter(),
                2.,
            )
        };
        assert!(layout(901.).is_none());
        let band = layout(-8000.).unwrap();
        assert_eq!(Some(band), layout(-8001.));
        assert!(band.frame.y <= 8000. && band.frame.max_y() >= 8900.);
        assert!(band.frame.height < 1300.);
        assert_eq!(band.image.y, -band.frame.y);
        assert_eq!(band.image.height, 16000.);
        assert_ne!(layout(-8200.), Some(band));
    }
}
