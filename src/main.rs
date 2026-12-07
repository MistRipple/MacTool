mod ui;

use objc2::MainThreadMarker;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{NSApplication, NSApplicationDelegate};

use crate::ui::app_delegate::MenoAppDelegate;

fn main() {
    let mtm = MainThreadMarker::new().expect("Meno must launch on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    let delegate = MenoAppDelegate::new(mtm);
    let delegate_proto: &ProtocolObject<dyn NSApplicationDelegate> =
        ProtocolObject::from_ref(&*delegate);
    app.setDelegate(Some(delegate_proto));
    app.run();
}
