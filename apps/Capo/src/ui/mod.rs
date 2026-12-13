pub mod app_delegate;
pub mod glass;
pub mod icons;
pub mod overlay_view;
pub mod overlay_window;
pub mod pin_window;
pub mod recording_hud;
pub mod scrolling_hud;
pub mod settings_window;
pub mod toolbar;
pub mod updater_ui;

fn configure_hdr_preview_layer(layer: &objc2_quartz_core::CALayer) {
    layer.setContentsFormat(unsafe { objc2_quartz_core::kCAContentsFormatRGBA16Float });
    if objc2::available!(macos = 14.0) {
        // The same selector is available on both Sonoma and newer releases.
        #[allow(deprecated)]
        layer.setWantsExtendedDynamicRangeContent(true);
    }
}
