mod ui;

use objc2::MainThreadMarker;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{NSApplication, NSRunningApplication};
use objc2_foundation::{NSDistributedNotificationCenter, NSString};

pub use reko::{core, platform};

use crate::ui::app_delegate::{RekoAppDelegate, TOGGLE_NOTIFICATION_NAME};

fn main() {
    if let Some(status) = platform::ocr::run_if_requested() {
        std::process::exit(status);
    }
    mistkit::updater::run_if_requested(
        env!("CARGO_PKG_NAME"),
        reko::core::updater::UPDATE_PUBLIC_KEY_HEX,
    );

    use crate::core::updater as product;
    mistkit::ui::updater::configure(mistkit::ui::updater::Configuration {
        name: "Reko",
        slug: env!("CARGO_PKG_NAME"),
        version: env!("CARGO_PKG_VERSION"),
        key: product::UPDATE_PUBLIC_KEY_HEX,
        channel: &product::CHANNEL,
        latest: product::LATEST_MANIFEST_URL,
        releases: product::RELEASES_PAGE_URL,
        brew: product::HOMEBREW_UPGRADE_CMD,
        activate: ui::glass::activate_reko_app,
        open: platform::pasteboard::open_external_url,
        copy: |s| platform::pasteboard::write_plain_text_to_pasteboard(s).is_ok(),
        format_size: core::model::format_byte_size,
        feedback: None,
    });
    let start_in_background = std::env::args().any(|a| a == "--background");

    // Single-instance guard: if another Reko is already running, ask it to toggle the floating panel
    // (unless launched silently with `--background` at login) and exit cleanly.
    let current_pid = std::process::id() as i32;
    let bid = NSString::from_str("dev.reko.app");
    let running = NSRunningApplication::runningApplicationsWithBundleIdentifier(&bid);
    let already_running = running.iter().any(|app| {
        app.processIdentifier() != current_pid
            && !mistkit::updater::is_helper(app.processIdentifier())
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
