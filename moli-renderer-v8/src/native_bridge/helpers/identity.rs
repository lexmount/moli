use super::super::{BridgeHandle, PageScriptHost, ReflectorId};
use crate::util::context_host_ptr_from_context_slot;
use crate::web_api_interfaces as api;
use anyhow::{Context, bail, ensure};

const NATIVE_BRIDGE_OWNER_SLOT: &str = "__moliNativeBridgeOwner";

struct HasForeignNodeWrappers;

pub(in crate::native_bridge) fn set_bridge_owner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    wrapper: v8::Local<'s, v8::Object>,
    owner: v8::Local<'s, v8::Object>,
) {
    if wrapper.internal_field_count() == 3 {
        assert!(wrapper.set_internal_field(super::super::WRAPPER_HOST_FIELD, owner.into()));
        return;
    }
    // An isolated world can wrap another Page's nodes with its own prototypes.
    // Keep ordinary Node reads free of private-property lookups in other realms.
    let context = wrapper
        .get_creation_context(scope)
        .expect("new wrapper realm");
    if context.get_slot::<HasForeignNodeWrappers>().is_none() {
        let _ = context.set_slot(std::rc::Rc::new(HasForeignNodeWrappers));
    }
    crate::util::set_private_value(scope, wrapper, NATIVE_BRIDGE_OWNER_SLOT, owner.into());
}

fn object_reflector_id(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
) -> anyhow::Result<ReflectorId> {
    let value = object
        .get_internal_field(scope, 1)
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

pub(in crate::native_bridge) fn bridge_handle_from_object(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
) -> anyhow::Result<(*mut PageScriptHost, BridgeHandle)> {
    let context = match object.internal_field_count() {
        2 => {
            let context = object
                .get_creation_context(scope)
                .context("native wrapper has no creation context")?;
            if context.get_slot::<HasForeignNodeWrappers>().is_some() {
                let object = v8::Local::new(scope, object);
                crate::util::get_private_object(scope, object, NATIVE_BRIDGE_OWNER_SLOT)
                    .map_or(Some(context), |owner| owner.get_creation_context(scope))
            } else {
                Some(context)
            }
        }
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
    let reflector_id = object_reflector_id(scope, object)?;
    let runtime_ptr = context_host_ptr_from_context_slot(context)
        .context("native wrapper's creation context has no PageScriptHost")?;
    let handle = unsafe { &*runtime_ptr }
        .native_bridge()
        .bridge_handle(reflector_id)
        .with_context(|| format!("no bridge identity for reflector id {}", reflector_id.raw()))?;
    if let Some(node) = handle.node_handle() {
        let (owner, node) = unsafe { &*runtime_ptr }
            .native_bridge()
            .identity
            .resolve_node_ownership(scope, runtime_ptr, node)
            .context("native node's owning realm has retired")?;
        return Ok((owner, handle.with_node_handle(node)));
    }
    Ok((runtime_ptr, handle))
}
