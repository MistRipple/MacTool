use std::cell::Cell;
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{msg_send, sel};
use objc2_app_kit::{NSPasteboard, NSWorkspace};
use objc2_foundation::{NSObjectProtocol, NSString};

use crate::core::model::{AppSettings, has_concealed_pasteboard_type};

/// Each lifecycle notification fences the generation at the transition itself.
/// Two opposite transitions between timer ticks must not cancel each other out.
#[derive(Debug)]
pub struct CaptureBoundary {
    ambiguous_count: Cell<isize>,
    last_front_pid: Cell<Option<i32>>,
    pending: Cell<Option<(isize, Instant)>>,
    settled: Cell<Option<isize>>,
}

impl CaptureBoundary {
    pub fn new(change_count: isize) -> Self {
        Self {
            ambiguous_count: Cell::new(change_count),
            last_front_pid: Cell::new(front_pid()),
            pending: Cell::new(None),
            settled: Cell::new(None),
        }
    }

    pub fn workspace_changed(&self, change_count: isize) {
        self.fence(change_count, front_pid());
    }

    fn fence(&self, change_count: isize, pid: Option<i32>) {
        self.ambiguous_count.set(change_count);
        self.last_front_pid.set(pid);
        self.pending.set(None);
        self.settled.set(None);
    }

    pub fn awaiting_recheck(&self, count: isize) -> bool {
        self.pending.get().is_some_and(|(cc, _)| cc == count)
    }

    fn anonymous_settled(&self, count: isize, now: Instant) -> bool {
        if self.settled.get() == Some(count) {
            return true;
        }
        if let Some((cc, first)) = self.pending.get()
            && cc == count
        {
            if now.duration_since(first) < Duration::from_millis(100) {
                return false;
            }
            self.pending.set(None);
            self.settled.set(Some(count));
            return true;
        }
        // Revisit on a later timer turn, after queued workspace notifications.
        self.pending.set(Some((count, now)));
        false
    }

    fn stable_interval(&self, change_count: isize, pid: Option<i32>) -> bool {
        if self.last_front_pid.replace(pid) != pid {
            self.fence(change_count, pid);
        }
        pid.is_some() && self.ambiguous_count.get() != change_count
    }
}

fn front_pid() -> Option<i32> {
    NSWorkspace::sharedWorkspace()
        .frontmostApplication()
        .map(|app| app.processIdentifier())
}

fn source_filters_enabled(settings: &AppSettings) -> bool {
    settings.ignore_password_managers || !settings.ignored_bundle_ids.is_empty()
}

fn ignored_app_running(settings: &AppSettings) -> bool {
    NSWorkspace::sharedWorkspace()
        .runningApplications()
        .iter()
        .any(|app| {
            app.bundleIdentifier()
                .is_some_and(|id| settings.should_ignore_bundle_id(&id.to_string()))
        })
}

/// No public writer API in either NSPasteboard.h or the Carbon Pasteboard.h in SDK 27.2.
/// AppKit 27.2 has the optional, zero-argument object getter below. An older OS, a
/// changed ABI, non-string return or a pasteboard with no attributed signer is unknown.
fn system_writer(pb: &NSPasteboard) -> Option<String> {
    let selector = sel!(_sourceSigningIdentifier);
    let method = pb.class().instance_method(selector)?;
    if !pb.respondsToSelector(selector)
        || method.arguments_count() != 2
        || method.return_type().to_bytes() != b"@"
    {
        return None;
    }
    let object: Option<Retained<AnyObject>> = unsafe { msg_send![pb, _sourceSigningIdentifier] };
    let identifier = object?.downcast::<NSString>().ok()?.to_string();
    (!identifier.trim().is_empty()).then_some(identifier)
}

#[derive(PartialEq, Eq, Debug)]
enum SourceDecision {
    Skip,
    Anonymous,
    MatchedWriter,
}

fn decide_source(
    settings: &AppSettings,
    writer: Option<&str>,
    front: &str,
    stable: bool,
    ignored_running: impl FnOnce() -> bool,
) -> SourceDecision {
    let filters = source_filters_enabled(settings);
    if settings.should_ignore_bundle_id(front)
        || writer.is_some_and(|id| settings.should_ignore_bundle_id(id))
    {
        return SourceDecision::Skip;
    }
    if writer.is_some_and(|id| !front.is_empty() && id.eq_ignore_ascii_case(front)) {
        return SourceDecision::MatchedWriter;
    }
    if filters && (writer.is_some() || front.is_empty() || !stable || ignored_running()) {
        return SourceDecision::Skip;
    }
    SourceDecision::Anonymous
}

#[derive(PartialEq, Eq)]
pub(super) struct CaptureSource {
    pub bundle_id: String,
    pub app_name: String,
    signer: Option<String>,
}

pub(super) fn capture_source(
    pb: &NSPasteboard,
    count: isize,
    boundary: &CaptureBoundary,
    settings: &AppSettings,
) -> Option<CaptureSource> {
    let app = NSWorkspace::sharedWorkspace().frontmostApplication();
    let front = app
        .as_ref()
        .and_then(|app| app.bundleIdentifier())
        .map(|id| id.to_string())
        .unwrap_or_default();
    let stable = boundary.stable_interval(count, app.as_ref().map(|app| app.processIdentifier()));
    let writer = system_writer(pb);
    let (bundle, name) = match decide_source(settings, writer.as_deref(), &front, stable, || {
        ignored_app_running(settings)
    }) {
        SourceDecision::Skip => {
            boundary.fence(count, app.as_ref().map(|a| a.processIdentifier()));
            return None;
        }
        SourceDecision::Anonymous => {
            if source_filters_enabled(settings)
                && !boundary.anonymous_settled(count, Instant::now())
            {
                return None;
            }
            (String::new(), String::new())
        }
        SourceDecision::MatchedWriter => (
            front,
            app.and_then(|app| app.localizedName())
                .map(|n| n.to_string())
                .unwrap_or_default(),
        ),
    };
    Some(CaptureSource {
        bundle_id: bundle,
        app_name: name,
        signer: writer,
    })
}

pub(super) fn types_permitted(pb: &NSPasteboard, settings: &AppSettings) -> bool {
    let Some(types) = pb.types() else {
        return false;
    };
    let types: Vec<_> = types.iter().map(|t| t.to_string()).collect();
    if types.is_empty() || has_concealed_pasteboard_type(&types) {
        return false;
    }
    // A self-declared source may describe the original app of a replay. It can veto a
    // capture but can never grant one, even if it matches the frontmost app.
    let source_type = NSString::from_str("org.nspasteboard.source");
    if source_filters_enabled(settings)
        && types
            .iter()
            .any(|t| t.eq_ignore_ascii_case("org.nspasteboard.source"))
    {
        let Some(items) = pb.pasteboardItems() else {
            return true;
        };
        for item in items.iter() {
            if !item.types().iter().any(|t| {
                t.to_string()
                    .eq_ignore_ascii_case("org.nspasteboard.source")
            }) {
                continue;
            }

            // macOS 27 can publish this flavor as opaque metadata. A missing or
            // non-string identifier means that the source is unknown, not that
            // the clipboard item came from a password manager. The authoritative
            // writer check below still vetoes a known ignored source.
            let Some(id) = item.stringForType(&source_type) else {
                continue;
            };
            let id = id.to_string();
            if !id.trim().is_empty() && settings.should_ignore_bundle_id(id.trim()) {
                return false;
            }
        }
    }
    true
}

pub(super) fn still_permitted(
    pb: &NSPasteboard,
    count: isize,
    boundary: &CaptureBoundary,
    settings: &AppSettings,
    initial: &CaptureSource,
) -> bool {
    // All payload bytes were copied into Rust memory before this final check. No
    // attachment or searchable content reaches disk until the generation passes it.
    pb.changeCount() == count
        && types_permitted(pb, settings)
        && capture_source(pb, count, boundary, settings).as_ref() == Some(initial)
        && pb.changeCount() == count
}

#[cfg(test)]
mod tests {
    #[test]
    fn unknown_writer_during_switch_and_background_password_manager_is_skipped() {
        use super::*;
        let settings = AppSettings::default();
        let boundary = CaptureBoundary {
            ambiguous_count: Cell::new(7),
            last_front_pid: Cell::new(Some(1)),
            pending: Cell::new(None),
            settled: Cell::new(None),
        };
        assert!(!boundary.stable_interval(7, Some(1)));
        let start = Instant::now();
        assert!(!boundary.anonymous_settled(8, start));
        boundary.fence(8, Some(2));
        boundary.fence(8, Some(1));
        assert!(!boundary.awaiting_recheck(8));
        assert!(!boundary.stable_interval(8, Some(2)));
        assert!(!boundary.stable_interval(8, Some(1)));
        assert!(!boundary.stable_interval(8, Some(1)));
        assert!(boundary.stable_interval(9, Some(1)));
        assert!(!boundary.anonymous_settled(9, start));
        assert!(boundary.anonymous_settled(9, start + Duration::from_secs(1)));
        for (writer, front, stable, ignored_running) in [
            (None, "com.apple.TextEdit", false, false),
            (None, "com.apple.TextEdit", true, true),
            (None, "", true, false),
            (
                Some("com.apple.Passwords.helper"),
                "com.apple.TextEdit",
                true,
                false,
            ),
            (
                Some("com.apple.TextEdit"),
                "com.apple.Passwords",
                true,
                false,
            ),
            (Some("different.helper"), "com.apple.TextEdit", true, false),
        ] {
            assert_eq!(
                decide_source(&settings, writer, front, stable, || ignored_running),
                SourceDecision::Skip
            );
        }
        assert_eq!(
            decide_source(&settings, None, "com.apple.TextEdit", true, || false),
            SourceDecision::Anonymous
        );
        assert_eq!(
            decide_source(
                &settings,
                Some("com.apple.TextEdit"),
                "com.apple.TextEdit",
                true,
                || true
            ),
            SourceDecision::MatchedWriter
        );
    }
}
