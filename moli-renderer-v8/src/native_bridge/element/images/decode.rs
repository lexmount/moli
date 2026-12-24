use crate::native_bridge::{
    context_host::reject_image_decode, node::node_runtime_and_handle_from_object_or_detached,
};
use crate::util::context_host_ptr_from_global_bridge;

pub(in crate::native_bridge) fn image_decode_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let receiver = moli_webapi_declare::web_api_object_target(scope, args.this())
        .unwrap_or_else(|| args.this());
    let realm = receiver
        .get_creation_context(scope)
        .unwrap_or_else(|| scope.get_current_context());
    let scope = &mut v8::ContextScope::new(scope, realm);
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        rv.set_undefined();
        return;
    };
    rv.set(resolver.get_promise(scope).into());

    if queue_image_decode(scope, receiver, resolver).is_none() {
        // A detached realm may no longer have a queue to settle the promise.
        reject_image_decode(scope, resolver);
    }
}

fn queue_image_decode<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
) -> Option<()> {
    scope.get_current_context().get_microtask_queue()?;
    let host = context_host_ptr_from_global_bridge(scope)?;
    let element = node_runtime_and_handle_from_object_or_detached(scope, receiver)
        .ok()
        .filter(|(owner, _)| *owner == host)
        .map(|(_, element)| element);
    unsafe { &mut *host }.queue_image_decode_request(scope, element, resolver)
}
