pub mod core;
pub mod decode;
pub mod ui;

use std::env;
use std::path::PathBuf;

use objc2::MainThreadMarker;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::NSApplication;

use crate::ui::app_delegate::VeloAppDelegate;

fn main() {
    mistkit::updater::run_if_requested(
        env!("CARGO_PKG_NAME"),
        crate::core::updater::UPDATE_PUBLIC_KEY_HEX,
    );
    let mtm = MainThreadMarker::new().expect("Velo must run on the macOS main thread");

    // Ignore macOS LaunchServices `-psn_...` argument when launched from Finder.
    let initial_paths: Vec<PathBuf> = env::args_os()
        .skip(1)
        .filter(|arg| !arg.to_string_lossy().starts_with("-psn_"))
        .map(PathBuf::from)
        .collect();

    let app = NSApplication::sharedApplication(mtm);
    let delegate = VeloAppDelegate::new(initial_paths, mtm);
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    app.run();
}
