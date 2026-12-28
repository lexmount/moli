use super::{
    ADOPTED_STYLE_SHEETS_SLOT, AdoptedStyleSheetsArrayOwner, adopted_style_sheets_array_owner,
    adopted_style_sheets_owner_document, set_adopted_style_sheets_array_owner,
    sync_adopted_style_sheets_array_owner, validate_adopted_style_sheet_value,
};
use crate::{
    native_bridge::{node::node_backing_object, observable_array},
    util::{context_host_ptr_from_global_bridge, get_private_value, set_private_value},
};

pub(in crate::native_bridge) fn replace_adopted_style_sheets_array_contents<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    array: v8::Local<'s, v8::Array>,
    values: &[v8::Local<'s, v8::Value>],
) -> Option<()> {
    observable_array::replace(scope, array, values, |_, &value| Some(value))
}

struct AdoptedStyleSheets;

impl observable_array::Element for AdoptedStyleSheets {
    const HANDLER_SLOT: &'static str = "__moliAdoptedStyleSheetsArrayHandler";

    fn convert<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        array: v8::Local<'s, v8::Array>,
        value: v8::Local<'s, v8::Value>,
    ) -> Option<v8::Local<'s, v8::Value>> {
        let target_document =
            adopted_style_sheets_array_owner(scope, array.into()).and_then(|owner| {
                let host = context_host_ptr_from_global_bridge(scope)?;
                adopted_style_sheets_owner_document(unsafe { &*host }, owner)
            });
        validate_adopted_style_sheet_value(scope, value, target_document).then_some(value)
    }

    fn changed<'s>(scope: &mut v8::PinScope<'s, '_>, array: v8::Local<'s, v8::Array>) {
        sync_adopted_style_sheets_array_owner(scope, array.into());
    }
}

pub(in crate::native_bridge) fn get_or_create_adopted_style_sheets_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    holder: v8::Local<'s, v8::Object>,
    owner: AdoptedStyleSheetsArrayOwner,
) -> Option<v8::Local<'s, v8::Array>> {
    let holder = node_backing_object(scope, holder)?;
    if let Some(array) = get_private_value(scope, holder, ADOPTED_STYLE_SHEETS_SLOT)
        .and_then(|value| v8::Local::<v8::Array>::try_from(value).ok())
    {
        return Some(array);
    }

    let context = holder.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    let array = v8::Array::new(scope, 0);
    set_adopted_style_sheets_array_owner(scope, array, owner);
    // The proxy retains this array. Its numeric owner ID alone cannot
    // keep a windowless Document or an author ShadowRoot alive.
    set_private_value(
        scope,
        array.into(),
        "moli.adoptedStyleSheets.owner",
        holder.into(),
    );
    set_private_value(scope, holder, ADOPTED_STYLE_SHEETS_SLOT, array.into());
    Some(array)
}

pub(in crate::native_bridge) fn adopted_style_sheets_proxy<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    array: v8::Local<'s, v8::Array>,
) -> Option<v8::Local<'s, v8::Value>> {
    observable_array::proxy(scope, array.into(), AdoptedStyleSheets, |_| Some(array))
}
