pub mod updater_ui;
pub mod widgets;
use objc2::MainThreadMarker;
pub fn activate_tido_app(mtm: MainThreadMarker) {
    #[allow(deprecated)]
    objc2_app_kit::NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
}
mod app;
pub use app::run;
