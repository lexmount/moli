use super::super::{BridgeHandle, PageScriptHost, ReflectorId};
use crate::util::context_host_ptr_from_context_slot;
use anyhow::{Context, bail, ensure};

pub(in crate::native_bridge) const NATIVE_BRIDGE_OWNER_SLOT: &str = "__moliNativeBridgeOwner";

fn object_reflector(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
) -> anyhow::Result<(Option<ReflectorId>, bool)> {
    let field_index = match object.internal_field_count() {
        1 => 0,
        // Field zero holds the host pointer on Window and the type ID on
        // Node instances produced by their interface templates.
        2 => 1,
        count => bail!("wrapper has {count} internal fields, expected 1 or 2"),
    };
    let value = object
        .get_internal_field(scope, field_index)
        .with_context(|| format!("wrapper is missing reflector field {field_index}"))?;
    if field_index == 1 && v8::Local::<v8::Symbol>::try_from(value).is_ok() {
        // Only the owning host can validate the binding marker.
        return Ok((None, true));
    }
    // The bridge stores a Number. Read it without a context-dependent ToNumber.
    let number = v8::Local::<v8::Number>::try_from(value)
        .context("wrapper reflector field is not numeric")?
        .value();
    ensure!(
        number.is_finite() && number.fract() == 0.0 && number > 0.0,
        "wrapper reflector field {number} is not a positive integer"
    );
    let id = ReflectorId::from_raw(number as u64);
    // The two-field Node interface template always creates its wrapper
    // in the owner's context. Single-field instances can carry an explicit
    // producer even when they describe the very same Node.
    Ok((Some(id), field_index == 1 && id.is_node()))
}

pub(in crate::native_bridge) fn bridge_handle_from_object(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
) -> anyhow::Result<(*mut PageScriptHost, BridgeHandle)> {
    resolve_bridge_handle(scope, object, NodeAccess::General)
}

#[derive(Clone, Copy)]
pub(in crate::native_bridge) enum NodeAccess {
    General,
    // Plain tree navigation and edits pin the whole group. No independent
    // native reference escapes, so the owner can reconsider it later.
    Tree,
}

pub(in crate::native_bridge) fn resolve_bridge_handle(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
    access: NodeAccess,
) -> anyhow::Result<(*mut PageScriptHost, BridgeHandle)> {
    // Detached nodes without a reflector resolve their own creation context
    // on the fallback path. Avoid looking up a bridge owner for them here.
    let (reflector_id, node_interface) = object_reflector(scope, object)?;
    // Reflector ids belong to the wrapper's native host, not the realm that
    // happens to read an interceptor or borrow an interface method.
    // Fresh platform objects can belong to a receiver realm with a different
    // native host. The private owner retains the producer context and resolves
    // its lifecycle-checked host without storing an unowned raw pointer.
    let context = if node_interface {
        object.get_creation_context(scope)
    } else {
        let object = v8::Local::new(scope, object);
        crate::util::get_private_object(scope, object, NATIVE_BRIDGE_OWNER_SLOT)
            .unwrap_or(object)
            .get_creation_context(scope)
    }
    .context("native wrapper has no creation context")?;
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
            .retain_node_wrapper(scope, reflector_id, matches!(access, NodeAccess::Tree));
    }
    Ok((runtime_ptr, handle))
}
