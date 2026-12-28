use super::super::{BridgeHandle, PageScriptHost, ReflectorId};
use crate::util::context_host_ptr_from_context_slot;
use crate::web_api_interfaces as api;
use anyhow::{Context, bail, ensure};

fn object_reflector(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
) -> anyhow::Result<Option<ReflectorId>> {
    // A one-field platform object carries only its interface ID. It can
    // never be a reflector, even when the two numbers happen to coincide.
    let value = object
        .get_internal_field(scope, 1)
        .context("wrapper has no reflector")?;
    if v8::Local::<v8::Symbol>::try_from(value).is_ok() {
        // Only the owning host can validate the binding marker.
        return Ok(None);
    }
    // The bridge stores a Number. Read it without a context-dependent ToNumber.
    let number = v8::Local::<v8::Number>::try_from(value)
        .context("wrapper reflector field is not numeric")?
        .value();
    ensure!(
        number.is_finite() && number.fract() == 0.0 && number > 0.0,
        "wrapper reflector field {number} is not a positive integer"
    );
    Ok(Some(ReflectorId::from_raw(number as u64)))
}

pub(in crate::native_bridge) fn bridge_handle_from_object(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
) -> anyhow::Result<(*mut PageScriptHost, BridgeHandle)> {
    // Only the third field can change the producer. Ordinary nodes and
    // tokens go straight to their creation context without a private lookup.
    let context = match object.internal_field_count() {
        2 => object.get_creation_context(scope),
        3 => {
            let object = v8::Local::new(scope, object);
            // Collection and iterator IDs can equal a valid reflector ID.
            // A matching field count alone cannot authorize that lookup.
            moli_webapi_declare::WebApiInstance::resolve_any(
                scope,
                object,
                &[
                    api::CSSStyleProperties::DESCRIPTOR,
                    api::Window::DESCRIPTOR,
                    api::Node::DESCRIPTOR,
                ],
            )
            .context("object has no bridge reflector")?;
            // A foreign producer retains a realm token. Windows store an
            // External here, and local styles leave this field empty.
            object
                .get_internal_field(scope, crate::native_bridge::WRAPPER_HOST_FIELD)
                .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
                .unwrap_or(object)
                .get_creation_context(scope)
        }
        count => bail!("wrapper has {count} internal fields, expected 2 or 3"),
    }
    .context("native wrapper has no creation context")?;
    let reflector_id = object_reflector(scope, object)?;
    let runtime_ptr = context_host_ptr_from_context_slot(context)
        .context("native wrapper's creation context has no PageScriptHost")?;
    let Some(reflector_id) = reflector_id else {
        let id = unsafe { &*runtime_ptr }
            .native_bridge()
            .identity
            .inline_node_id(scope, object)
            .context("node wrapper does not belong to this active graph")?;
        return Ok((runtime_ptr, BridgeHandle::Node(id)));
    };
    let handle = unsafe { &*runtime_ptr }
        .native_bridge()
        .bridge_handle(reflector_id)
        .with_context(|| format!("no bridge identity for reflector id {}", reflector_id.raw()))?;
    if matches!(handle, BridgeHandle::Node(_)) {
        unsafe { &*runtime_ptr }
            .native_bridge()
            .identity
            .retain_node_wrapper(reflector_id);
    }
    Ok((runtime_ptr, handle))
}
