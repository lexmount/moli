//! Project platform objects, not arbitrary JavaScript values, into a world.

use super::{
    abort_signal, abort_signal_events, form_data_runtime, shared_event_targets, world_wrappers,
};
use crate::web_api_interfaces;

pub(super) fn in_realm<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    context: v8::Local<'s, v8::Context>,
) -> Option<v8::Local<'s, v8::Value>> {
    let Ok(object) = v8::Local::<v8::Object>::try_from(value) else {
        return Some(value);
    };
    let object = world_wrappers::owner(scope, object);
    if world_wrappers::belongs_to_world(scope, object, context) {
        return Some(object.into());
    }
    if let Some(wrapper) = world_wrappers::get(scope, object, context) {
        return Some(wrapper.into());
    }
    if let Some(window) = shared_event_targets::window_target_in_realm(scope, object, context) {
        return Some(window.into());
    }
    let scope = &mut v8::ContextScope::new(scope, context);
    let Some(instance) = moli_webapi_declare::WebApiInstance::resolve_any(
        scope,
        object,
        &[
            web_api_interfaces::AbortSignal::DESCRIPTOR,
            web_api_interfaces::MediaMetadata::DESCRIPTOR,
            web_api_interfaces::FormData::DESCRIPTOR,
            web_api_interfaces::Node::DESCRIPTOR,
            web_api_interfaces::Blob::DESCRIPTOR,
        ],
    ) else {
        return Some(value);
    };
    let wrapper = if instance.implements(scope, web_api_interfaces::AbortSignal::DESCRIPTOR) {
        let wrapper = abort_signal::new_signal(scope)?;
        if !crate::native_bridge::abort::bind_signal_wrapper(scope, object, wrapper) {
            return None;
        }
        abort_signal_events::initialize(scope, wrapper);
        shared_event_targets::bind_shared_target(scope, object, object);
        shared_event_targets::bind_shared_target(scope, wrapper, object);
        wrapper
    } else if instance.implements(scope, web_api_interfaces::MediaMetadata::DESCRIPTOR) {
        moli_webapi::media_metadata::world_wrapper(scope, object)?
    } else if instance.implements(scope, web_api_interfaces::FormData::DESCRIPTOR) {
        form_data_runtime::new_world_wrapper(scope)?
    } else if instance.implements(scope, web_api_interfaces::Node::DESCRIPTOR) {
        let (host_ptr, handle) =
            crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, object)
                .ok()?;
        return crate::native_bridge::document::detached_native_object_for_handle(
            scope, host_ptr, handle,
        )
        .map(Into::into);
    } else if instance.implements(scope, web_api_interfaces::Blob::DESCRIPTOR) {
        let wrapper = crate::blob::world_wrapper(scope, object)?;
        if instance.implements(scope, web_api_interfaces::File::DESCRIPTOR) {
            super::file_api::bind_file_world_wrapper(scope, object, wrapper)?;
        }
        wrapper
    } else {
        return Some(value);
    };
    world_wrappers::insert(scope, object, wrapper);
    Some(wrapper.into())
}
