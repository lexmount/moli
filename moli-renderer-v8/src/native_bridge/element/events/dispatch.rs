use crate::{
    document_runtime::{DomHandle, EventTargetHandle},
    host::PublicEventDispatchResult,
    util::v8str,
};

use super::super::PageScriptHost;
use super::{TextEditInputType, construct_input_event};

pub(crate) fn dispatch_selectstart(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    target: DomHandle,
) -> bool {
    let Some(event) = super::construct_simple_event_for_target(
        scope,
        runtime_ptr,
        target,
        "selectstart",
        true,
        true,
        false,
    ) else {
        return false;
    };
    dispatch_public_event(scope, runtime_ptr, target, event).allows_default()
}

/// The cancelable boundary before an editing default action. Callers must not
/// mutate the value or selection until this returns true, and must re-read
/// state that listeners may have changed.
pub(crate) fn dispatch_beforeinput(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    target: DomHandle,
    input_type: TextEditInputType,
    data: Option<&str>,
) -> bool {
    let runtime = unsafe { &*runtime_ptr };
    if (input_type.deletion_direction().is_some()
        || matches!(input_type, TextEditInputType::InsertText))
        && !runtime.text_control_has_selection_editor(target)
        && let Some(document) = runtime.dom_host().owner_document_handle(target)
        && runtime.selection_has_select_boundary(document)
    {
        return false;
    }
    let Some(event) = construct_input_event(scope, "beforeinput", input_type, data) else {
        return false;
    };
    crate::context_bootstrap::set_beforeinput_target_range(
        scope, runtime, event, target, input_type,
    );
    dispatch_public_event(scope, runtime_ptr, target, event).allows_default()
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct NodePublicEventDispatchOutcome {
    // An Event can remain unprevented when its target rejects dispatch.
    // Preserve the shared result's default-action decision, not only the
    // listener-visible cancellation flag.
    default_action_blocked: bool,
    had_exception: bool,
}

impl NodePublicEventDispatchOutcome {
    pub(crate) fn allows_default(self) -> bool {
        !self.default_action_blocked
    }

    pub(crate) fn canceled_before_dispatch() -> Self {
        Self {
            default_action_blocked: true,
            ..Self::default()
        }
    }

    pub(crate) fn had_exception(self) -> bool {
        self.had_exception
    }
}

pub(crate) fn dispatch_public_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    target: DomHandle,
    event: v8::Local<'s, v8::Object>,
) -> NodePublicEventDispatchOutcome {
    match dispatch_public_event_result(scope, runtime_ptr, target, event) {
        Ok(result) => NodePublicEventDispatchOutcome {
            default_action_blocked: !result.allows_default(),
            had_exception: false,
        },
        Err(_) => NodePublicEventDispatchOutcome {
            default_action_blocked: event_default_prevented(scope, event),
            had_exception: true,
        },
    }
}

fn dispatch_public_event_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    target: DomHandle,
    event: v8::Local<'s, v8::Object>,
) -> std::result::Result<PublicEventDispatchResult, String> {
    if crate::web_api_interfaces::UIEvent::is_instance(scope, event) {
        // The UI event producer can run in a different Window from its target.
        let view = unsafe { &*runtime_ptr }
            .dom_host()
            .owner_document_handle(target)
            .and_then(|document| {
                crate::native_bridge::document::document_associated_window_for_handle(
                    scope,
                    runtime_ptr,
                    document,
                )
            })
            .map(Into::into)
            .unwrap_or_else(|| v8::null(scope).into());
        let backing = crate::context_bootstrap::event_backing(scope, event);
        if backing.create_data_property(scope, v8str(scope, "view").into(), view) != Some(true) {
            return Err("failed to initialize native UIEvent view".to_owned());
        }
    }
    crate::native_bridge::document::editing_history::without_recording(scope, |scope| {
        unsafe { &mut *runtime_ptr }.dispatch_public_event_best_effort(
            scope,
            runtime_ptr,
            EventTargetHandle::Node(target),
            event,
            "node public event",
        )
    })
}

fn event_default_prevented(
    scope: &mut v8::PinScope<'_, '_>,
    event: v8::Local<'_, v8::Object>,
) -> bool {
    crate::context_bootstrap::event_backing(scope, event)
        .get(scope, v8str(scope, "defaultPrevented").into())
        .is_some_and(|value| value.boolean_value(scope))
}
