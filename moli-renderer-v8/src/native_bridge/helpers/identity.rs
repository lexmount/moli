use super::super::{BridgeHandle, PageScriptHost, ReflectorId};
use crate::util::context_host_ptr_from_context_slot;
use crate::web_api_interfaces as api;
use anyhow::{Context, bail, ensure};

fn reflector_at(
    scope: &v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
    field: usize,
) -> anyhow::Result<ReflectorId> {
    let value = object
        .get_internal_field(scope, field)
        .context("wrapper has no reflector")?;
    // The bridge stores a Number. Read it without a context-dependent ToNumber.
    let number = v8::Local::<v8::Number>::try_from(value)
        .context("wrapper reflector field is not numeric")?
        .value();
    ensure!(
        number.is_finite() && number.fract() == 0.0 && number > 0.0,
        "wrapper reflector field {number} is not a positive integer"
    );
    Ok(ReflectorId::from_raw(number as u64))
}

// A style member or an interceptor has already checked this receiver.
// A CSS rule declaration holds an Object instead of a numeric reflector.
pub(in crate::native_bridge) fn style_bridge_handle(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
) -> anyhow::Result<(*mut PageScriptHost, BridgeHandle)> {
    let owner = moli_webapi::css_declarations::STYLE_PROPERTIES
        .offset(object)
        .context("missing style fields")?;
    let reflector = reflector_at(scope, object, owner + 1)?;
    with_producer(scope, object, owner, reflector)
}

pub(in crate::native_bridge) fn bridge_handle_from_object(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
) -> anyhow::Result<(*mut PageScriptHost, BridgeHandle)> {
    let fields = object.internal_field_count();
    if fields == 1 {
        let reflector = moli_webapi_declare::web_api_object_handle(scope, object)
            .map(ReflectorId::from_raw)
            .context("wrapper has no live reflector")?;
        return resolve_reflector(object.get_creation_context(scope), reflector);
    }
    // Keep guarded Node wrappers. A collection index, style descriptor or
    // iterator record must never resolve through the Node reflector table.
    let object = v8::Local::new(scope, object);
    if !matches!(fields, 2 | 3) || !api::Node::is_instance(scope, object) {
        bail!("object has no bridge reflector");
    }
    let reflector = reflector_at(scope, object, 1)?;
    if fields == 3 {
        return with_producer(
            scope,
            object,
            crate::native_bridge::WRAPPER_HOST_FIELD,
            reflector,
        );
    }
    resolve_reflector(object.get_creation_context(scope), reflector)
}

fn with_producer(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
    index: usize,
    reflector: ReflectorId,
) -> anyhow::Result<(*mut PageScriptHost, BridgeHandle)> {
    let producer = object
        .get_internal_field(scope, index)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok());
    let context = match producer {
        Some(owner) => owner.get_creation_context(scope),
        None => object.get_creation_context(scope),
    };
    resolve_reflector(context, reflector)
}

fn resolve_reflector(
    context: Option<v8::Local<'_, v8::Context>>,
    reflector_id: ReflectorId,
) -> anyhow::Result<(*mut PageScriptHost, BridgeHandle)> {
    let context = context.context("native wrapper has no creation context")?;
    let runtime_ptr = context_host_ptr_from_context_slot(context)
        .context("native wrapper's creation context has no PageScriptHost")?;
    let handle = unsafe { &*runtime_ptr }
        .native_bridge()
        .bridge_handle(reflector_id)
        .with_context(|| format!("no bridge identity for reflector id {}", reflector_id.raw()))?;
    Ok((runtime_ptr, handle))
}
