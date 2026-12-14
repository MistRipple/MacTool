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
use super::{Archive, archive::Writer};
use std::io::Write;
type Completion<T> = Box<dyn FnOnce(Result<T, String>) + Send>;
type Progress = Box<dyn Fn(u64, u64) + Send + Sync>;

enum Sink {
    Bytes(Vec<u8>, Completion<Vec<u8>>),
    File(Option<Writer>, Completion<Archive>),
}
impl Sink {
    fn append(&mut self, data: &[u8]) -> std::io::Result<()> {
        match self {
            Self::Bytes(buf, _) => {
                buf.extend_from_slice(data);
                Ok(())
            }
            Self::File(file, _) => {
                if file.is_none() {
                    *file = Some(Writer::new()?);
                }
                file.as_mut().unwrap().write_all(data)
            }
        }
    }
    fn finish(self, result: Result<(), String>) {
        match self {
            Self::Bytes(buf, done) => done(result.map(|()| buf)),
            Self::File(file, done) => done(result.and_then(|()| {
                file.ok_or("Empty download")?
                    .finish()
                    .map_err(|e| e.to_string())
            })),
        }
    }
}
struct Body {
    sink: Option<Sink>,
    count: usize,
}
struct Transfer {
    limit: usize,
    exact: bool,
    english: bool,
    body: Mutex<Body>,
    progress: Option<Progress>,
}
impl Transfer {
    fn finish(&self, result: Result<(), String>) {
        let (sink, count) = {
            let mut body = self.body.lock().unwrap_or_else(|p| p.into_inner());
            (body.sink.take(), body.count)
        };
        if let Some(sink) = sink {
            sink.finish(result.and_then(|()| {
                if count == 0 || (self.exact && count != self.limit) {
                    Err(if self.english {
                        "Incomplete response."
                    } else {
                        "下载内容不完整。"
                    }
                    .into())
                } else {
                    Ok(())
                }
            }));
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
            let mut body = state.body.lock().unwrap_or_else(|p| p.into_inner());
            if !fits(body.count, data.len(), state.limit) {
                drop(body);
                task.cancel();
                state.overflow();
                return;
            }
            let Some(sink) = body.sink.as_mut() else {
                return;
            };
            // The callback owns NSData throughout the synchronous write.
            if let Err(e) = sink.append(unsafe { data.as_bytes_unchecked() }) {
                drop(body);
                task.cancel();
                state.finish(Err(e.to_string()));
                return;
            }
            body.count += data.len();
            let count = body.count as u64;
            drop(body);
            if let Some(progress) = &state.progress {
                progress(
                    count,
                    if state.exact {
                        state.limit as u64
                    } else {
                        task.countOfBytesExpectedToReceive().max(0) as u64
                    },
                );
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
            let result = error.map_or(Ok(()), |err| Err(err.localizedDescription().to_string()));
            state.finish(result);
        }
    }
);

pub fn manifest(
    url: &str,
    english: bool,
    complete: impl FnOnce(Result<Vec<u8>, String>) + Send + 'static,
) -> Option<Retained<NSURLSessionDataTask>> {
    bytes(url, 15., MANIFEST_LIMIT, english, complete)
}
pub fn bytes(
    url: &str,
    timeout: f64,
    limit: usize,
    english: bool,
    complete: impl FnOnce(Result<Vec<u8>, String>) + Send + 'static,
) -> Option<Retained<NSURLSessionDataTask>> {
    fetch(
        url,
        timeout,
        limit,
        english,
        false,
        None,
        Sink::Bytes(Vec::new(), Box::new(complete)),
    )
}

pub(super) fn archive(
    url: &str,
    size: u64,
    english: bool,
    progress: Option<Progress>,
    complete: impl FnOnce(Result<Archive, String>) + Send + 'static,
) -> Option<Retained<NSURLSessionDataTask>> {
    file(
        url,
        Some(size),
        MAX_UPDATE_ARCHIVE_BYTES,
        english,
        progress,
        complete,
    )
}

/// A known length is mandatory for signed updates. Registry archives can
/// omit the size but must still respect the caller's hard limit and digest.
pub fn file(
    url: &str,
    size: Option<u64>,
    max: usize,
    english: bool,
    progress: Option<Progress>,
    complete: impl FnOnce(Result<Archive, String>) + Send + 'static,
) -> Option<Retained<NSURLSessionDataTask>> {
    if max == 0 || size.is_some_and(|n| n == 0 || n > max as u64) {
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
        120.,
        size.map_or(max, |n| n as usize),
        english,
        size.is_some(),
        progress,
        Sink::File(None, Box::new(complete)),
    )
}
fn fetch(
    url: &str,
    timeout: f64,
    limit: usize,
    english: bool,
    exact: bool,
    progress: Option<Progress>,
    sink: Sink,
) -> Option<Retained<NSURLSessionDataTask>> {
    let Some(url) = NSURL::URLWithString(&NSString::from_str(url))
        .filter(|url| url.scheme().is_some_and(|s| s.to_string() == "https"))
    else {
        sink.finish(Err(if english {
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
        exact,
        body: Mutex::new(Body {
            sink: Some(sink),
            count: 0,
        }),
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
    fn file_transfer_commits_once_and_rejects_cancellation_and_truncation() {
        for (data, cancel) in [
            (&b"abc"[..], false),
            (&b"ab"[..], false),
            (&b"abc"[..], true),
        ] {
            let (tx, rx) = std::sync::mpsc::channel();
            let mut sink = Sink::File(None, Box::new(move |r| tx.send(r).unwrap()));
            for part in data.chunks(2) {
                sink.append(part).unwrap();
            }
            let tx = Transfer {
                limit: 3,
                exact: true,
                english: true,
                body: Mutex::new(Body {
                    sink: Some(sink),
                    count: data.len(),
                }),
                progress: None,
            };
            tx.finish(if cancel { Err("cancel".into()) } else { Ok(()) });
            tx.finish(Ok(()));
            let result = rx.recv().unwrap();
            assert_eq!(result.is_ok(), !cancel && data.len() == 3);
            if let Ok(archive) = result {
                assert_eq!(archive.size(), 3);
                assert_eq!(archive.sha256(), crate::updater::manifest::sha256_hex(data));
                assert_eq!(std::fs::read(archive.path()).unwrap(), data);
            }
            assert!(rx.try_recv().is_err());
        }
    }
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
