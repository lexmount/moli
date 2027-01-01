use super::throw_named_dom_exception;
use crate::context_bootstrap::range::range_backing_object;
use crate::document_runtime::DomHandle;
use crate::native_bridge::{
    node_relevant_context, node_runtime_and_handle_from_object_or_detached,
};
use crate::util::{context_host_ptr_from_context_slot, get_private_value};
use crate::{web_api_interfaces, webidl};
use moli_webapi_declare::WebApiObject;
use std::ops::Range;

const CONTROL: &str = "__moliOpaqueRangeControl";
const ID: &str = "__moliOpaqueRangeId";

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::OpaqueRange)]
struct OpaqueRangeDeclaration {
    #[webapi(slot = CONTROL)]
    control: u32,
    #[webapi(slot = ID)]
    id: u32,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "createValueRange")]
struct CreateValueRangeArgs {
    #[webidl(required)]
    start: u32,
    #[webidl(required)]
    end: u32,
}

pub(crate) fn create_value_range_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<CreateValueRangeArgs>(scope, &args) else {
        return;
    };
    let object = args.this();
    let Ok((host, control)) = node_runtime_and_handle_from_object_or_detached(scope, object) else {
        return;
    };
    let dom = unsafe { &*host }.dom_host();
    let Some(element) = dom.node(control).and_then(|node| node.as_element()) else {
        return;
    };
    if element.is_html_input() && !element.input_type().supports_variable_length_selection() {
        throw_named_dom_exception(
            scope,
            "NotSupportedError",
            "This input type does not support text ranges.",
        );
        return;
    }
    let len = crate::native_bridge::element::text_control_value(unsafe { &*host }, control)
        .encode_utf16()
        .count();
    if parsed.start as usize > len || parsed.end as usize > len {
        throw_named_dom_exception(
            scope,
            "IndexSizeError",
            "The offset exceeds the length of the control's value.",
        );
        return;
    }
    let context =
        node_relevant_context(scope, object).unwrap_or_else(|| scope.get_current_context());
    let scope = &mut v8::ContextScope::new(scope, context);
    let Ok(range) = web_api_interfaces::OpaqueRange::DESCRIPTOR.new_instance(scope) else {
        return;
    };
    let offsets = parsed.start..parsed.end.max(parsed.start);
    let Some((id, release)) = (unsafe { &mut *host }).register_value_range(control, offsets) else {
        crate::util::throw_range_error(scope, "Unable to allocate a value range.");
        return;
    };
    crate::v8_finalizer::track_context_owned_v8_finalizer(scope, range, release);
    OpaqueRangeDeclaration::new(control.index_u32(), id)
        .initialize(scope, range)
        .expect("OpaqueRange slots");
    rv.set(range.into());
}

// Only a value range has these private slots. Keep the original wrapper
// so borrowed accessors read the registry in the control's realm.
fn record<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    range: v8::Local<'s, v8::Object>,
) -> Option<(v8::Local<'s, v8::Object>, DomHandle, u32)> {
    let range = range_backing_object(scope, range)?;
    let control = get_private_value(scope, range, CONTROL)?.uint32_value(scope)?;
    let id = get_private_value(scope, range, ID)?.uint32_value(scope)?;
    Some((range, DomHandle::new(control as usize), id))
}

pub(super) fn offsets<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    range: v8::Local<'s, v8::Object>,
) -> Option<Range<u32>> {
    // A live Range has its own record fields. StaticRange and OpaqueRange
    // share the standard layout and must be distinguished by their state.
    if range.internal_field_count() == super::RANGE_WRAPPER_INTERNAL_FIELD_COUNT {
        return None;
    }
    let (owner, control, id) = record(scope, range)?;
    let offsets = owner
        .get_creation_context(scope)
        .and_then(context_host_ptr_from_context_slot)
        .and_then(|host| unsafe { &*host }.value_range_offsets(control, id));
    // Disconnected value ranges still expose null containers and zero offsets.
    Some(offsets.unwrap_or_default())
}

pub(super) fn disconnect_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some((owner, control, id)) = record(scope, args.this())
        && let Some(host) = owner
            .get_creation_context(scope)
            .and_then(context_host_ptr_from_context_slot)
    {
        unsafe { &*host }.disconnect_value_range(control, id);
    }
}
