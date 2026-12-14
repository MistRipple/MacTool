/// Run filesystem or CPU work away from AppKit. The continuation, including
/// every retained AppKit object it owns, is touched only on the main thread.
/// Reuse system workers for short jobs. Callers bound their own queued work.
pub fn background<T: Send + 'static>(
    mtm: objc2::MainThreadMarker,
    work: impl FnOnce() -> T + Send + 'static,
    finish: impl FnOnce(T, objc2::MainThreadMarker) + 'static,
) {
    let finish = dispatch2::MainThreadBound::new(finish, mtm);
    let queue = dispatch2::DispatchQueue::global_queue(
        dispatch2::GlobalQueueIdentifier::QualityOfService(dispatch2::DispatchQoS::UserInitiated),
    );
    queue.exec_async(move || {
        let result = objc2::rc::autoreleasepool(|_| work());
        dispatch2::DispatchQueue::main().exec_async(move || {
            let mtm = objc2::MainThreadMarker::new().expect("main queue");
            finish.into_inner(mtm)(result, mtm);
        });
    });
}
