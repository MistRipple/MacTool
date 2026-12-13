//! Bounded, cancellable HTTPS transfers. NSURLSession serializes delegate events
//! on a private queue. Callers dispatch any UI work back to the main queue.
use super::manifest::MAX_UPDATE_ARCHIVE_BYTES;
use block2::DynBlock;
use objc2::{
    AnyThread, DeclaredClass, define_class, msg_send, rc::Retained, runtime::ProtocolObject,
};
use objc2_foundation::{
    NSData, NSError, NSHTTPURLResponse, NSObject, NSObjectProtocol, NSString, NSURL, NSURLRequest,
    NSURLRequestCachePolicy, NSURLResponse, NSURLSession, NSURLSessionConfiguration,
    NSURLSessionDataDelegate, NSURLSessionDataTask, NSURLSessionDelegate,
    NSURLSessionResponseDisposition, NSURLSessionTask, NSURLSessionTaskDelegate,
};
use std::sync::Mutex;

const MANIFEST_LIMIT: usize = 256 * 1024;
type Completion = Box<dyn FnOnce(Result<Vec<u8>, String>) + Send>;
type Progress = Box<dyn Fn(u64, u64) + Send + Sync>;
struct Transfer {
    limit: usize,
    english: bool,
    buffer: Mutex<Vec<u8>>,
    progress: Option<Progress>,
    complete: Mutex<Option<Completion>>,
}
impl Transfer {
    fn finish(&self, result: Result<Vec<u8>, String>) {
        let cb = self
            .complete
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        if let Some(cb) = cb {
            cb(result);
        }
    }
    fn overflow(&self) {
        let message = if self.english {
            "Update response exceeds the allowed size."
        } else {
            "更新响应超过允许的大小。"
        };
        self.finish(Err(message.into()));
    }
}
fn fits(current: usize, chunk: usize, limit: usize) -> bool {
    current.checked_add(chunk).is_some_and(|n| n <= limit)
}
define_class!(
    #[unsafe(super(NSObject))]
    #[ivars=Transfer]
    struct MistTransferDelegate;
    unsafe impl NSObjectProtocol for MistTransferDelegate {}
    unsafe impl NSURLSessionDelegate for MistTransferDelegate {}
    unsafe impl NSURLSessionDataDelegate for MistTransferDelegate {
        #[unsafe(method(URLSession:dataTask:didReceiveResponse:completionHandler:))]
        fn response(
            &self,
            _session: &NSURLSession,
            _task: &NSURLSessionDataTask,
            response: &NSURLResponse,
            completion: &DynBlock<dyn Fn(NSURLSessionResponseDisposition)>,
        ) {
            let state = self.ivars();
            let status = response
                .downcast_ref::<NSHTTPURLResponse>()
                .map(|r| r.statusCode())
                .unwrap_or_default();
            let secure = response
                .URL()
                .and_then(|url| url.scheme())
                .is_some_and(|s| s.to_string().eq_ignore_ascii_case("https"));
            if !secure || status != 200 {
                state.finish(Err(format!("HTTPS {status}")));
            } else if response.expectedContentLength() > state.limit as i64 {
                state.overflow();
            } else {
                completion.call((NSURLSessionResponseDisposition::Allow,));
                return;
            }
            completion.call((NSURLSessionResponseDisposition::Cancel,));
        }
        #[unsafe(method(URLSession:dataTask:didReceiveData:))]
        fn chunk(&self, _session: &NSURLSession, task: &NSURLSessionDataTask, data: &NSData) {
            let state = self.ivars();
            let mut bytes = state.buffer.lock().unwrap_or_else(|p| p.into_inner());
            if !fits(bytes.len(), data.len(), state.limit) {
                drop(bytes);
                task.cancel();
                state.overflow();
                return;
            }
            // NSURLSession owns the immutable NSData for this callback only.
            bytes.extend_from_slice(unsafe { data.as_bytes_unchecked() });
            let count = bytes.len();
            drop(bytes);
            if let Some(progress) = &state.progress {
                progress(count as u64, state.limit as u64);
            }
        }
    }
    unsafe impl NSURLSessionTaskDelegate for MistTransferDelegate {
        #[unsafe(method(URLSession:task:didCompleteWithError:))]
        fn complete(
            &self,
            session: &NSURLSession,
            _task: &NSURLSessionTask,
            error: Option<&NSError>,
        ) {
            session.finishTasksAndInvalidate();
            let state = self.ivars();
            let result = if let Some(err) = error {
                Err(err.localizedDescription().to_string())
            } else {
                let bytes =
                    std::mem::take(&mut *state.buffer.lock().unwrap_or_else(|p| p.into_inner()));
                if bytes.is_empty() {
                    Err(if state.english {
                        "Empty response."
                    } else {
                        "响应内容为空。"
                    }
                    .into())
                } else {
                    Ok(bytes)
                }
            };
            state.finish(result);
        }
    }
);

pub fn manifest(
    url: &str,
    english: bool,
    complete: impl FnOnce(Result<Vec<u8>, String>) + Send + 'static,
) -> Option<Retained<NSURLSessionDataTask>> {
    fetch(url, 15.0, MANIFEST_LIMIT, english, None, Box::new(complete))
}
pub(super) fn archive(
    url: &str,
    size: u64,
    english: bool,
    progress: Option<Progress>,
    complete: impl FnOnce(Result<Vec<u8>, String>) + Send + 'static,
) -> Option<Retained<NSURLSessionDataTask>> {
    if size == 0 || size > MAX_UPDATE_ARCHIVE_BYTES as u64 {
        complete(Err(if english {
            "Invalid archive size."
        } else {
            "安装包大小无效。"
        }
        .into()));
        return None;
    }
    fetch(
        url,
        120.0,
        size as usize,
        english,
        progress,
        Box::new(complete),
    )
}
fn fetch(
    url: &str,
    timeout: f64,
    limit: usize,
    english: bool,
    progress: Option<Progress>,
    complete: Completion,
) -> Option<Retained<NSURLSessionDataTask>> {
    let Some(url) = NSURL::URLWithString(&NSString::from_str(url))
        .filter(|url| url.scheme().is_some_and(|s| s.to_string() == "https"))
    else {
        complete(Err(if english {
            "Invalid update URL."
        } else {
            "更新地址无效。"
        }
        .into()));
        return None;
    };
    let config = NSURLSessionConfiguration::ephemeralSessionConfiguration();
    config.setTimeoutIntervalForResource(timeout);
    let alloc = MistTransferDelegate::alloc().set_ivars(Transfer {
        limit,
        english,
        progress,
        buffer: Mutex::new(Vec::with_capacity(limit.min(64 * 1024))),
        complete: Mutex::new(Some(complete)),
    });
    let delegate: Retained<MistTransferDelegate> = unsafe { msg_send![super(alloc), init] };
    let session = unsafe {
        NSURLSession::sessionWithConfiguration_delegate_delegateQueue(
            &config,
            Some(ProtocolObject::from_ref(&*delegate)),
            None,
        )
    };
    let request = NSURLRequest::requestWithURL_cachePolicy_timeoutInterval(
        &url,
        NSURLRequestCachePolicy::ReloadIgnoringLocalCacheData,
        timeout,
    );
    let task = session.dataTaskWithRequest(&request);
    task.resume();
    Some(task)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checks_every_chunk_before_growing_the_buffer() {
        assert!(fits(0, MANIFEST_LIMIT, MANIFEST_LIMIT));
        assert!(!fits(MANIFEST_LIMIT, 1, MANIFEST_LIMIT));
        assert!(!fits(1, usize::MAX, MANIFEST_LIMIT));
    }
    #[test]
    fn rejects_insecure_and_oversize_requests_before_starting_a_session() {
        assert!(manifest("http://example.invalid/", true, |r| assert!(r.is_err())).is_none());
        assert!(
            archive(
                "https://example.invalid/",
                u64::MAX,
                false,
                None,
                |r| assert!(r.is_err())
            )
            .is_none()
        );
    }
}
