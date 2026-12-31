use super::*;
use crate::context_bootstrap::exposed_interfaces::is_realm_interface_exposed;
use moli_webapi::events::progress::{construct_native_progress_event, file_reader_event_fallback};

pub(in crate::context_bootstrap::file_api::file_reader) fn dispatch_file_reader_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reader: v8::Local<'s, v8::Object>,
    event_type: &str,
    loaded: f64,
    total: Option<f64>,
) {
    // The event never escapes this dispatch without a listener. Check anew for
    // each type, since an earlier handler can change the next listener list.
    if !SimpleEventListenerRegistry::has_listeners_for(scope, reader, event_type) {
        return;
    }
    let Some(context) = reader.get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    // Exposure is a property of the reader's realm. A deleted or replaced
    // global must not change the interface of a native event.
    let event = if is_realm_interface_exposed(scope, "ProgressEvent") {
        construct_native_progress_event(
            scope,
            event_type,
            total.is_some(),
            loaded,
            total.unwrap_or_default(),
        )
    } else {
        file_reader_event_fallback(scope, reader, event_type, loaded, total)
    };
    if let Some(event) = event {
        let _ = dispatch_simple_event_target_event(scope, reader, event_type, event);
    }
}
