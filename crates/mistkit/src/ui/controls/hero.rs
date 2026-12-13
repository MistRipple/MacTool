use super::*;
// ---------------------------------------------------------------------------
// Native macOS Sequoia Liquid-Prism Editorial Hero Card (`MistHeroView`)
// ---------------------------------------------------------------------------

pub struct HeroIvars {
    backdrop: Retained<CALayer>,
    base_grad: Retained<CAGradientLayer>,
    bloom_sky: Retained<CAGradientLayer>,
    bloom_prism: Retained<CAGradientLayer>,
    sheen_grad: Retained<CAGradientLayer>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = HeroIvars]
    pub struct MistHeroView;

    unsafe impl NSObjectProtocol for MistHeroView {}

    impl MistHeroView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(wantsUpdateLayer))]
        fn wants_update_layer(&self) -> bool {
            true
        }

        #[unsafe(method(updateLayer))]
        fn update_layer(&self) {
            self.apply_hero_style();
        }

        #[unsafe(method(layout))]
        fn layout_subviews(&self) {
            let _: () = unsafe { msg_send![super(self), layout] };
            self.layout_gradient_layers();
        }

        #[unsafe(method(viewDidMoveToWindow))]
        fn moved_to_window(&self) {
            self.apply_hero_style();
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn appearance_changed(&self) {
            self.apply_hero_style();
        }
    }
);

fn set_grad_colors_3(grad: &CAGradientLayer, c1: &NSColor, c2: &NSColor, c3: &NSColor) {
    let g1 = c1.CGColor();
    let g2 = c2.CGColor();
    let g3 = c3.CGColor();
    let colors: Retained<NSArray<AnyObject>> = unsafe {
        let ptrs: [&AnyObject; 3] = [
            &*(g1.as_ref() as *const _),
            &*(g2.as_ref() as *const _),
            &*(g3.as_ref() as *const _),
        ];
        NSArray::from_slice(&ptrs)
    };
    unsafe {
        grad.setColors(Some(&colors));
    }
}

fn set_grad_colors_2(grad: &CAGradientLayer, c1: &NSColor, c2: &NSColor) {
    let g1 = c1.CGColor();
    let g2 = c2.CGColor();
    let colors: Retained<NSArray<AnyObject>> = unsafe {
        let ptrs: [&AnyObject; 2] = [&*(g1.as_ref() as *const _), &*(g2.as_ref() as *const _)];
        NSArray::from_slice(&ptrs)
    };
    unsafe {
        grad.setColors(Some(&colors));
    }
}

impl MistHeroView {
    pub fn new(frame: CGRect, mtm: MainThreadMarker) -> Retained<Self> {
        let backdrop = CALayer::layer();
        backdrop.setCornerRadius(16.0);
        backdrop.setMasksToBounds(true);

        let base_grad = CAGradientLayer::layer();
        base_grad.setStartPoint(CGPoint::new(0.0, 0.0));
        base_grad.setEndPoint(CGPoint::new(1.0, 1.0));

        // Pure GPU radial aurora bloom #1 (upper-right sky glow behind floating icons)
        let bloom_sky = CAGradientLayer::layer();
        bloom_sky.setType(unsafe { kCAGradientLayerRadial });
        bloom_sky.setStartPoint(CGPoint::new(0.5, 0.5));
        bloom_sky.setEndPoint(CGPoint::new(1.0, 1.0));

        // Pure GPU radial aurora bloom #2 (lower-right iridescent coral/violet prism)
        let bloom_prism = CAGradientLayer::layer();
        bloom_prism.setType(unsafe { kCAGradientLayerRadial });
        bloom_prism.setStartPoint(CGPoint::new(0.5, 0.5));
        bloom_prism.setEndPoint(CGPoint::new(1.0, 1.0));

        // Crisp top-edge Liquid Glass specular reflection
        let sheen_grad = CAGradientLayer::layer();
        sheen_grad.setStartPoint(CGPoint::new(0.5, 0.0));
        sheen_grad.setEndPoint(CGPoint::new(0.5, 0.42));

        backdrop.addSublayer(&base_grad);
        backdrop.addSublayer(&bloom_sky);
        backdrop.addSublayer(&bloom_prism);
        backdrop.addSublayer(&sheen_grad);

        let this = mtm.alloc::<Self>().set_ivars(HeroIvars {
            backdrop: backdrop.clone(),
            base_grad,
            bloom_sky,
            bloom_prism,
            sheen_grad,
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);

        if let Some(layer) = view.layer() {
            layer.setCornerRadius(16.0);
            layer.setMasksToBounds(false);
            layer.addSublayer(&backdrop);
        }
        view.layout_gradient_layers();
        view.apply_hero_style();
        view
    }

    fn layout_gradient_layers(&self) {
        let b = self.bounds();
        let w = b.size.width;
        let h = b.size.height;
        let iv = self.ivars();
        iv.backdrop.setFrame(b);
        iv.base_grad.setFrame(b);
        iv.sheen_grad.setFrame(b);
        // Oversized smooth radial fields so edges fade completely to 0 before hitting card bounds
        iv.bloom_sky.setFrame(CGRect::new(
            CGPoint::new(w - 390.0, -135.0),
            CGSize::new(500.0, 380.0),
        ));
        iv.bloom_prism.setFrame(CGRect::new(
            CGPoint::new(w - 490.0, h - 185.0),
            CGSize::new(470.0, 320.0),
        ));
    }

    fn apply_hero_style(&self) {
        let Some(layer) = self.layer() else {
            return;
        };
        self.layout_gradient_layers();
        let dark = is_dark_appearance(self);
        let iv = self.ivars();

        if dark {
            // Apple Sequoia Midnight Sapphire & Aurora Prism
            let c1 = NSColor::colorWithSRGBRed_green_blue_alpha(0.068, 0.095, 0.175, 1.0);
            let c2 = NSColor::colorWithSRGBRed_green_blue_alpha(0.088, 0.148, 0.295, 1.0);
            let c3 = NSColor::colorWithSRGBRed_green_blue_alpha(0.125, 0.112, 0.268, 1.0);
            set_grad_colors_3(&iv.base_grad, &c1, &c2, &c3);

            let s1 = NSColor::colorWithSRGBRed_green_blue_alpha(0.06, 0.56, 1.00, 0.52);
            let s2 = NSColor::colorWithSRGBRed_green_blue_alpha(0.24, 0.72, 1.00, 0.20);
            let s3 = NSColor::colorWithSRGBRed_green_blue_alpha(0.24, 0.72, 1.00, 0.00);
            set_grad_colors_3(&iv.bloom_sky, &s1, &s2, &s3);

            let p1 = NSColor::colorWithSRGBRed_green_blue_alpha(1.00, 0.43, 0.32, 0.30);
            let p2 = NSColor::colorWithSRGBRed_green_blue_alpha(0.58, 0.36, 0.98, 0.16);
            let p3 = NSColor::colorWithSRGBRed_green_blue_alpha(0.58, 0.36, 0.98, 0.00);
            set_grad_colors_3(&iv.bloom_prism, &p1, &p2, &p3);

            let sh1 = NSColor::whiteColor().colorWithAlphaComponent(0.11);
            let sh2 = NSColor::whiteColor().colorWithAlphaComponent(0.00);
            set_grad_colors_2(&iv.sheen_grad, &sh1, &sh2);

            let border = NSColor::whiteColor().colorWithAlphaComponent(0.14);
            iv.backdrop.setBorderWidth(0.5);
            iv.backdrop.setBorderColor(Some(&border.CGColor()));
            layer.setBorderWidth(0.0);
            layer.setBackgroundColor(Some(&c1.CGColor()));
            let shadow_col = NSColor::blackColor();
            layer.setShadowColor(Some(&shadow_col.CGColor()));
            layer.setShadowOpacity(0.28);
            layer.setShadowRadius(8.0);
            layer.setShadowOffset(CGSize::new(0.0, -3.5));
        } else {
            // Apple Sequoia Daylight Sky & Liquid Glass Iridescent Prism
            let c1 = NSColor::colorWithSRGBRed_green_blue_alpha(0.875, 0.930, 1.000, 1.0);
            let c2 = NSColor::colorWithSRGBRed_green_blue_alpha(0.795, 0.890, 1.000, 1.0);
            let c3 = NSColor::colorWithSRGBRed_green_blue_alpha(0.855, 0.835, 1.000, 1.0);
            set_grad_colors_3(&iv.base_grad, &c1, &c2, &c3);

            let s1 = NSColor::colorWithSRGBRed_green_blue_alpha(0.04, 0.52, 1.00, 0.34);
            let s2 = NSColor::colorWithSRGBRed_green_blue_alpha(0.22, 0.72, 1.00, 0.14);
            let s3 = NSColor::colorWithSRGBRed_green_blue_alpha(0.22, 0.72, 1.00, 0.00);
            set_grad_colors_3(&iv.bloom_sky, &s1, &s2, &s3);

            let p1 = NSColor::colorWithSRGBRed_green_blue_alpha(1.00, 0.45, 0.56, 0.24);
            let p2 = NSColor::colorWithSRGBRed_green_blue_alpha(0.56, 0.38, 0.98, 0.13);
            let p3 = NSColor::colorWithSRGBRed_green_blue_alpha(0.56, 0.38, 0.98, 0.00);
            set_grad_colors_3(&iv.bloom_prism, &p1, &p2, &p3);

            let sh1 = NSColor::whiteColor().colorWithAlphaComponent(0.45);
            let sh2 = NSColor::whiteColor().colorWithAlphaComponent(0.00);
            set_grad_colors_2(&iv.sheen_grad, &sh1, &sh2);

            let border = NSColor::colorWithSRGBRed_green_blue_alpha(0.18, 0.42, 0.86, 0.14);
            iv.backdrop.setBorderWidth(0.5);
            iv.backdrop.setBorderColor(Some(&border.CGColor()));
            layer.setBorderWidth(0.0);
            layer.setBackgroundColor(Some(&c1.CGColor()));
            let shadow_col = NSColor::colorWithSRGBRed_green_blue_alpha(0.06, 0.28, 0.72, 1.0);
            layer.setShadowColor(Some(&shadow_col.CGColor()));
            layer.setShadowOpacity(0.10);
            layer.setShadowRadius(8.0);
            layer.setShadowOffset(CGSize::new(0.0, -3.5));
        }
    }
}

// ---------------------------------------------------------------------------
// Authentic Apple App Store Capsule Button (`MistCapsuleButton`)
// ---------------------------------------------------------------------------
