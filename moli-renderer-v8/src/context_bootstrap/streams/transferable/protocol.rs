use super::*;
pub(super) use moli_streams::transfer::TransferMessageKind as MessageKind;

pub(super) fn parts<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Value>,
) -> Option<(MessageKind, v8::Local<'s, v8::Value>)> {
    let event = v8::Local::<v8::Object>::try_from(event).ok()?;
    let data = crate::context_bootstrap::event_backing(scope, event)
        .get(scope, v8str(scope, "data").into())?;
    let envelope = v8::Local::<v8::Array>::try_from(data).ok()?;
    let kind = MessageKind::try_from(envelope.get_index(scope, 0)?.uint32_value(scope)?).ok()?;
    let value = envelope
        .get_index(scope, 1)
        .unwrap_or_else(|| v8::undefined(scope).into());
    Some((kind, value))
}

pub(super) fn post<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: v8::Local<'s, v8::Object>,
    kind: MessageKind,
    value: v8::Local<'s, v8::Value>,
) -> js::JsResult<'s, ()> {
    let port = js::capture(scope, |scope| state::port(scope, state))?
        .ok_or_else(|| JsFailure::Exception(state::type_error(scope, "missing transfer port")))?;
    post_to_port(scope, port, kind, value)
}

pub(super) fn post_to_port<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    port: v8::Local<'s, v8::Object>,
    kind: MessageKind,
    value: v8::Local<'s, v8::Value>,
) -> js::JsResult<'s, ()> {
    // Only ordinary packing errors can be sent to the peer. Capture the
    // entire operation, including any getters invoked during serialization.
    let payload = js::capture(scope, |scope| {
        let code = v8::Integer::new_from_unsigned(scope, kind.wire_code());
        let envelope = v8::Array::new_with_elements(scope, &[code.into(), value]);
        // Chunks need the MessagePort origin and agent-cluster metadata.
        crate::context_bootstrap::structured_serialize_value_for_post_message(
            scope,
            envelope.into(),
            None,
            "MessagePort",
        )
    })?
    .ok_or_else(|| {
        JsFailure::Exception(state::type_error(
            scope,
            "failed to serialize transfer message",
        ))
    })?;
    let port_id = message_port_id_from_object(scope, port).ok_or_else(|| {
        JsFailure::Exception(state::type_error(scope, "missing transfer port id"))
    })?;
    let registry = current_message_port_registry(scope).ok_or_else(|| {
        JsFailure::Exception(state::type_error(scope, "missing message port registry"))
    })?;
    // A terminal message may already have disentangled the peer while older
    // messages are still queued for delivery. A late pull/cancel in that
    // window is a benign race, not a protocol failure.
    if let Some(peer_id) = registry.enqueue_message_to_message_port(port_id, payload) {
        schedule_message_port_delivery(scope, peer_id);
    }
    Ok(())
}

/// Post one cross-realm stream message and, if packing fails, notify the peer
/// with the clone error before returning that same error to the algorithm.
///
/// This is the Streams Standard's `PackAndPostMessageHandlingError`: the
/// initiating pull/cancel promise rejects while the opposite side is also
/// terminated with the serialization failure.
pub(super) fn post_handling_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: v8::Local<'s, v8::Object>,
    kind: MessageKind,
    value: v8::Local<'s, v8::Value>,
) -> js::JsResult<'s, ()> {
    let result = post(scope, state, kind, value);
    if let Err(JsFailure::Exception(error)) = result {
        // Keep the original packing error if notifying the peer also throws.
        let _ = js::catch(post(scope, state, MessageKind::Error, error))?;
    }
    result
}

pub(super) fn post_to_port_handling_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    port: v8::Local<'s, v8::Object>,
    kind: MessageKind,
    value: v8::Local<'s, v8::Value>,
) -> js::JsResult<'s, ()> {
    let result = post_to_port(scope, port, kind, value);
    if let Err(JsFailure::Exception(error)) = result {
        // Keep the original packing error if notifying the peer also throws.
        let _ = js::catch(post_to_port(scope, port, MessageKind::Error, error))?;
    }
    result
}
