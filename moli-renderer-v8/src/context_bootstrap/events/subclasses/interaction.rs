use super::super::event_attribute;
use crate::document_runtime::DomHandle;
use crate::native_bridge::PageScriptHost;
use crate::web_api_interfaces;

fn native_node_identity<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<(*mut PageScriptHost, DomHandle)> {
    let target = web_api_interfaces::Node::DESCRIPTOR
        .resolve_instance(scope, object)?
        .target();
    let context = target.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, target).ok()
}

pub(super) fn current_target_in_dom<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
    source_host: *mut PageScriptHost,
) -> Option<DomHandle> {
    let current_target = event_attribute(scope, event, "currentTarget")?
        .try_into()
        .ok()?;
    native_node_identity(scope, current_target).and_then(|(host, node)| {
        // Child realms can have different hosts over the same DOM arena.
        std::ptr::eq(
            unsafe { &*host }.dom_host(),
            unsafe { &*source_host }.dom_host(),
        )
        .then_some(node)
    })
}

pub(in crate::context_bootstrap) fn retarget_event_source<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Object>,
    event: Option<v8::Local<'s, v8::Object>>,
) -> Option<v8::Local<'s, v8::Object>> {
    let Some((source_host, source_node)) = native_node_identity(scope, source) else {
        return Some(source);
    };
    let against = event.and_then(|event| current_target_in_dom(scope, event, source_host));
    let retargeted = unsafe { &*source_host }
        .dom_host()
        .retarget(source_node, against);
    if retargeted == source_node {
        return Some(source);
    }
    unsafe { &mut *source_host }
        .native_bridge_mut()
        .wrap_handle_for_receiver(scope, source_host, source, retargeted)
}

fn retargeted_source<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Value>> {
    let value = event_attribute(scope, event, "source")?;
    let Ok(source) = v8::Local::<v8::Object>::try_from(value) else {
        return Some(value);
    };
    retarget_event_source(scope, source, Some(event)).map(Into::into)
}

pub(in crate::context_bootstrap) fn interaction_event_source_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    // Generated WebIDL bindings validate the receiver. Always retarget the
    // retained original source against native currentTarget at access time.
    let Some(value) = retargeted_source(scope, instance.target()) else {
        return;
    };
    let Some(context) = instance.target().get_creation_context(scope) else {
        return;
    };
    if let Some(value) =
        crate::context_bootstrap::platform_object_worlds::in_realm(scope, value, context)
    {
        rv.set(value);
    }
}
