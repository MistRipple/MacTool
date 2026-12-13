use objc2::MainThreadMarker;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{NSApplication, NSRunningApplication};
use objc2_foundation::{NSDistributedNotificationCenter, NSString};

use pano::ui::app_delegate::{PanoAppDelegate, TOGGLE_NOTIFICATION_NAME};

const BUNDLE_ID: &str = "dev.pano.launcher";

fn main() {
    mistkit::updater::run_if_requested(
        env!("CARGO_PKG_NAME"),
        pano::core::updater::UPDATE_PUBLIC_KEY_HEX,
    );
    let start_in_background = std::env::args().any(|a| a == "--background");

    // Single-instance guard: if a resident Pano daemon is already running, simply signal it
    // to toggle instantly (< 2ms) and exit without creating a duplicate process.
    let current_pid = std::process::id() as i32;
    let running = NSRunningApplication::runningApplicationsWithBundleIdentifier(
        &NSString::from_str(BUNDLE_ID),
    );
    let has_other_instance = running.iter().any(|app| {
        app.processIdentifier() != current_pid
            && !mistkit::updater::is_helper(app.processIdentifier())
    });

    if has_other_instance {
        if !start_in_background {
            let center = NSDistributedNotificationCenter::defaultCenter();
            let name = NSString::from_str(TOGGLE_NOTIFICATION_NAME);
            unsafe {
                center.postNotificationName_object_userInfo_deliverImmediately(
                    &name, None, None, true,
                );
            }
        }
        return;
    }

    let mtm = MainThreadMarker::new().expect("Pano must run on the macOS main thread");
    let app = NSApplication::sharedApplication(mtm);
    let delegate = PanoAppDelegate::new(start_in_background, mtm);
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    app.run();
}
