mod ui;

use objc2::MainThreadMarker;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{NSApplication, NSRunningApplication};
use objc2_foundation::{NSDistributedNotificationCenter, NSString};

pub use reko::{core, platform};

use crate::ui::app_delegate::{RekoAppDelegate, TOGGLE_NOTIFICATION_NAME};

fn main() {
    mistkit::update::run_if_requested(
        env!("CARGO_PKG_NAME"),
        reko::core::updater::UPDATE_PUBLIC_KEY_HEX,
    );
    let start_in_background = std::env::args().any(|a| a == "--background");

    // Single-instance guard: if another Reko is already running, ask it to toggle the floating panel
    // (unless launched silently with `--background` at login) and exit cleanly.
    let current_pid = std::process::id() as i32;
    let bid = NSString::from_str("dev.reko.app");
    let running = NSRunningApplication::runningApplicationsWithBundleIdentifier(&bid);
    let already_running = running.iter().any(|app| {
        app.processIdentifier() != current_pid
            && !mistkit::update::is_helper(app.processIdentifier())
    });
    if already_running {
        if !start_in_background {
            let center = NSDistributedNotificationCenter::defaultCenter();
            unsafe {
                center.postNotificationName_object(
                    &NSString::from_str(TOGGLE_NOTIFICATION_NAME),
                    None,
                );
            }
        }
        return;
    }

    let mtm = MainThreadMarker::new().expect("Reko must launch on the macOS main thread");
    let app = NSApplication::sharedApplication(mtm);
    let delegate = RekoAppDelegate::new(start_in_background, mtm);
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    app.run();
}
