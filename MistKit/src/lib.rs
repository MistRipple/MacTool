//! Shared macOS infrastructure. No application identifiers or signing keys.
pub mod bundle;
pub mod files;
pub mod macho;
pub mod origin;

/// Run filesystem or CPU work away from AppKit. The continuation, including
/// every retained AppKit object it owns, is touched only on the main thread.
pub fn background<T: Send + 'static>(
    mtm: objc2::MainThreadMarker,
    work: impl FnOnce() -> T + Send + 'static,
    finish: impl FnOnce(T, objc2::MainThreadMarker) + 'static,
) {
    let finish = dispatch2::MainThreadBound::new(finish, mtm);
    std::thread::spawn(move || {
        let result = objc2::rc::autoreleasepool(|_| work());
        dispatch2::DispatchQueue::main().exec_async(move || {
            let mtm = objc2::MainThreadMarker::new().expect("main queue");
            finish.into_inner(mtm)(result, mtm);
        });
    });
}
pub mod release;
pub mod signer;
pub mod update;
pub mod update_check;

#[cfg(feature = "widgets")]
pub mod widgets;

pub mod manifest;
