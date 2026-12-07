mod platform;
mod ui;

use objc2::MainThreadMarker;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::NSApplication;

use crate::ui::app_delegate::MistHubAppDelegate;

fn main() {
    let mtm = MainThreadMarker::new().expect("MistHub must run on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    let delegate = MistHubAppDelegate::new(mtm);
    let proto = ProtocolObject::from_ref(&*delegate);
    app.setDelegate(Some(proto));
    app.run();
}
