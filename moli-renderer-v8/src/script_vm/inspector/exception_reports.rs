//! HTML exception reports forwarded to V8's Inspector.
//!
//! Blink calls `V8Inspector::exceptionThrown` when an error report or an
//! unhandled-rejection report reaches its default action, and
//! `exceptionRevoked` when a handler is later attached to a reported
//! rejection. V8 then emits `Runtime.exceptionThrown` / `exceptionRevoked`
//! to every session with Runtime enabled and replays stored reports on
//! `Runtime.enable`, so the Runtime-enabled gating is V8's, not ours.

use std::{
    cell::OnceCell,
    num::NonZeroU32,
    rc::{Rc, Weak},
};

/// Isolate slot giving report sites access to the page Inspector.
///
/// Weak so that the slot never extends the backend's lifetime; the Inspector
/// cell stays empty until the first session connects, which keeps reports
/// free when no DevTools client was ever attached.
struct InspectorExceptionReporter {
    inspector: Weak<OnceCell<v8::inspector::V8Inspector>>,
}

pub(in crate::script_vm) fn install_inspector_exception_reporter(
    isolate: &mut v8::Isolate,
    inspector: &Rc<OnceCell<v8::inspector::V8Inspector>>,
) {
    isolate.set_slot(InspectorExceptionReporter {
        inspector: Rc::downgrade(inspector),
    });
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum InspectorExceptionKind {
    Uncaught,
    UnhandledRejection,
}

/// Chromium's `ExceptionDetails.text` for each report kind.
const UNCAUGHT_TEXT: &str = "Uncaught";
const UNHANDLED_REJECTION_TEXT: &str = "Uncaught (in promise)";
const REJECTION_HANDLED_TEXT: &str = "Handler added to rejected promise";

fn utf16(value: &str) -> Vec<u16> {
    value.encode_utf16().collect()
}

/// Chromium's `ThreadDebuggerCommonImpl::PromiseRejected` console text:
/// "Uncaught Error: x" becomes "Uncaught (in promise) Error: x".
fn rejection_detailed_message(message: &str) -> String {
    match message.strip_prefix("Uncaught") {
        Some(rest) if rest.is_empty() || rest.starts_with(' ') => {
            format!("{UNHANDLED_REJECTION_TEXT}{rest}")
        }
        _ if message.is_empty() => UNHANDLED_REJECTION_TEXT.to_owned(),
        _ => format!("{UNHANDLED_REJECTION_TEXT} {message}"),
    }
}

fn page_inspector(
    scope: &mut v8::PinScope<'_, '_>,
) -> Option<Rc<OnceCell<v8::inspector::V8Inspector>>> {
    scope
        .get_slot::<InspectorExceptionReporter>()?
        .inspector
        .upgrade()
}

/// Report an exception whose HTML report was not canceled.
///
/// `location` is the one-based `(lineno, colno)` of the ErrorEvent, or zero
/// when unknown. `site` is the stack to attribute the report to when the
/// exception value carries none of its own. Returns V8's exception id (needed
/// to revoke a rejection), or `None` when no Inspector exists for this isolate.
pub(crate) fn report_exception_to_inspector<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    kind: InspectorExceptionKind,
    exception: Option<v8::Local<'s, v8::Value>>,
    message: &str,
    url: &str,
    location: (u32, u32),
    site: Option<v8::Local<'s, v8::StackTrace>>,
) -> Option<NonZeroU32> {
    let inspector = page_inspector(scope)?;
    let inspector = inspector.get()?;
    let context = scope.get_current_context();
    let (default_text, detailed) = match kind {
        InspectorExceptionKind::Uncaught => (UNCAUGHT_TEXT, message.to_owned()),
        InspectorExceptionKind::UnhandledRejection => (
            UNHANDLED_REJECTION_TEXT,
            rejection_detailed_message(message),
        ),
    };
    let stack = exception
        .and_then(|exception| v8::Exception::get_stack_trace(scope, exception))
        .or(site);
    // `StackTrace::GetFrame` does not bounds-check; an empty trace (e.g. an
    // error created natively outside script) must not be indexed.
    let top_frame = stack
        .filter(|stack| stack.get_frame_count() > 0)
        .and_then(|stack| stack.get_frame(scope, 0));
    // V8 attaches the exception object only when this script is known to be
    // shared-cross-origin, so a report without a script id loses it.
    let script_id = top_frame
        .as_ref()
        .and_then(|frame| i32::try_from(frame.get_script_id()).ok())
        .unwrap_or(0);
    let (url, location) = match &top_frame {
        Some(frame) if location.0 == 0 || location.1 == 0 || url.is_empty() => {
            let frame_url = frame
                .get_script_name_or_source_url(scope)
                .map(|name| name.to_rust_string_lossy(scope))
                .unwrap_or_default();
            let line = u32::try_from(frame.get_line_number()).unwrap_or(0);
            let column = u32::try_from(frame.get_column()).unwrap_or(0);
            (frame_url, (line, column))
        }
        _ => (url.to_owned(), location),
    };
    let stack_trace = inspector.create_stack_trace(stack);
    let exception = exception.unwrap_or_else(|| v8::undefined(scope).into());
    let default_text = utf16(default_text);
    let detailed = utf16(&detailed);
    let url = utf16(&url);
    let id = inspector.exception_thrown(
        context,
        v8::inspector::StringView::from(default_text.as_slice()),
        exception,
        v8::inspector::StringView::from(detailed.as_slice()),
        v8::inspector::StringView::from(url.as_slice()),
        location.0,
        location.1,
        stack_trace,
        script_id,
    );
    NonZeroU32::new(id)
}

/// Withdraw a rejection report after a handler was attached to its Promise.
pub(crate) fn revoke_inspector_exception(
    scope: &mut v8::PinScope<'_, '_>,
    context: v8::Local<'_, v8::Context>,
    exception_id: NonZeroU32,
) {
    let Some(inspector) = page_inspector(scope) else {
        return;
    };
    let Some(inspector) = inspector.get() else {
        return;
    };
    let message = utf16(REJECTION_HANDLED_TEXT);
    inspector.exception_revoked(
        context,
        exception_id.get(),
        v8::inspector::StringView::from(message.as_slice()),
    );
}

#[cfg(test)]
mod tests {
    use super::rejection_detailed_message;

    #[test]
    fn rejection_detailed_message_matches_chromium_prefixing() {
        assert_eq!(
            rejection_detailed_message("Uncaught Error: x"),
            "Uncaught (in promise) Error: x"
        );
        assert_eq!(
            rejection_detailed_message("Uncaught"),
            "Uncaught (in promise)"
        );
        assert_eq!(rejection_detailed_message(""), "Uncaught (in promise)");
        assert_eq!(rejection_detailed_message("42"), "Uncaught (in promise) 42");
    }
}
