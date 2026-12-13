mod ui;

use objc2::MainThreadMarker;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{NSApplication, NSApplicationDelegate};

use crate::ui::app_delegate::ZipoAppDelegate;

fn main() {
    mistkit::updater::run_if_requested(
        env!("CARGO_PKG_NAME"),
        zipo::core::updater::UPDATE_PUBLIC_KEY_HEX,
    );
    let mtm = MainThreadMarker::new().expect("Zipo must run on the macOS main thread");
    let app = NSApplication::sharedApplication(mtm);
    let delegate = ZipoAppDelegate::new(mtm);
    let proto: &ProtocolObject<dyn NSApplicationDelegate> = ProtocolObject::from_ref(&*delegate);
    app.setDelegate(Some(proto));
    app.run();
}
