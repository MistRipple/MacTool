pub mod core;
pub mod decode;
pub mod ui;

use std::env;
use std::path::PathBuf;

use objc2::runtime::ProtocolObject;
use objc2::MainThreadMarker;
use objc2_app_kit::NSApplication;

use crate::ui::app_delegate::VeloAppDelegate;

fn main() {
    let mtm = MainThreadMarker::new().expect("Velo must run on the macOS main thread");

    // Ignore macOS LaunchServices `-psn_...` argument when launched from Finder.
    let initial_path = env::args_os()
        .skip(1)
        .find(|arg| !arg.to_string_lossy().starts_with("-psn_"))
        .map(PathBuf::from);

    let app = NSApplication::sharedApplication(mtm);
    let delegate = VeloAppDelegate::new(initial_path, mtm);
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    app.run();
}
