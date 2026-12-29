use super::*;

pub(in crate::context_bootstrap) fn message_port_post_message_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if args.length() == 0 {
        throw_type_error(
            scope,
            "Failed to execute 'postMessage' on 'MessagePort': 1 argument required, but only 0 present.",
        );
        return;
    }
    let port = instance.target();
    let transfer_arg = (args.length() > 1).then(|| args.get(1));
    let Some(transfers) =
        parse_post_message_transfer_list(scope, transfer_arg, "MessagePort", Some(port))
    else {
        return;
    };
    // Options conversion can close or transfer the sender. Snapshot the
    // destination after conversion and before running any message getters.
    let port_id = message_port_id_from_object(scope, port);
    let registry = current_message_port_registry(scope);
    let peer_id = port_id.and_then(|id| {
        retire_message_port_if_owner_is_stale(scope, id);
        registry.as_ref()?.message_port_peer_id(id)
    });
    // Even without a destination, serialization must consume the transfers
    // and propagate exceptions. The registry releases any undeliverable data.
    let data = transfers.serialize(scope, args.get(0));
    // Serialization can run getters that destroy the source document.
    if let Some(id) = port_id {
        retire_message_port_if_owner_is_stale(scope, id);
    }
    let Some(data) = data else {
        return;
    };
    if let Some(registry) = registry {
        if let Some(peer_id) = peer_id
            && !data.transferred_message_port_ids().any(|id| id == peer_id)
        {
            if registry.enqueue_message_to_endpoint(peer_id, data) {
                // Publish directly to the peer's stable owner route. The Page
                // scheduler waits for the current turn; Workers may progress
                // concurrently.
                schedule_message_port_delivery(scope, peer_id);
            }
        } else {
            registry.discard_message(data);
        }
    }
    rv.set_undefined();
}

pub(in crate::context_bootstrap) fn message_port_start_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    start_message_port(scope, instance.target());
    rv.set_undefined();
}

pub(in crate::context_bootstrap) fn message_port_close_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(port_id) = message_port_id_from_object(scope, instance.target())
        && let Some(registry) = current_message_port_registry(scope)
    {
        registry.close_message_port(port_id);
    }
    close_message_port_object(scope, instance.target());
    rv.set_undefined();
}
