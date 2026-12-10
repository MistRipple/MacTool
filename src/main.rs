use objc2::MainThreadMarker;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{NSApplication, NSApplicationDelegate, NSRunningApplication};
use objc2_foundation::{NSDistributedNotificationCenter, NSString};

use capo::ui::app_delegate::{CapoAppDelegate, SINGLE_INSTANCE_NOTIFICATION};

fn main() {
    if let Some(status) = capo::platform::ocr_worker::run_if_requested() {
        std::process::exit(status);
    }
    if let Some(status) = capo::ui::updater_ui::run_update_helper_if_requested() {
        std::process::exit(status);
    }
    let mtm = MainThreadMarker::new().expect("Capo must run on the macOS main thread");

    // Single-instance guard: if another Capo instance is already running, notify it to open Settings
    // (unless launched silently with `--background` by LaunchAgent) and exit cleanly.
    let background = std::env::args().any(|a| a == "--background");
    let bundle_id = NSString::from_str("dev.capo.app");
    let running = NSRunningApplication::runningApplicationsWithBundleIdentifier(&bundle_id);
    let my_pid = std::process::id() as i32;
    let already_running = running.iter().any(|app| {
        app.processIdentifier() != my_pid
            && !capo::ui::updater_ui::is_update_helper_process(app.processIdentifier())
    });
    if already_running {
        if !background {
            let center = NSDistributedNotificationCenter::defaultCenter();
            let name = NSString::from_str(SINGLE_INSTANCE_NOTIFICATION);
            unsafe {
                center.postNotificationName_object(&name, None);
            }
        }
        return;
    }

    let app = NSApplication::sharedApplication(mtm);
    let delegate = CapoAppDelegate::new(mtm);
    let proto: &ProtocolObject<dyn NSApplicationDelegate> = ProtocolObject::from_ref(&*delegate);
    app.setDelegate(Some(proto));
    app.run();
}
