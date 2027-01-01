use super::declaration::{
    StyleMode, style_property_count_with_context, style_property_exists,
    style_property_index_exists_with_context, style_property_name_at_with_context,
    style_runtime_and_handle_from_object,
};
use super::public_layout::{StyleReadTarget, live_style_read_context, read_live_style_property};
use super::{style_object_lists_empty_computed_names, style_object_read_target};
use crate::{
    css_style::css_style_declaration_property_value,
    style_engine::{computed_longhand_count, computed_longhand_name_at},
    util::{throw_type_error, v8_string},
};

pub(crate) fn live_style_named_property_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
    property: &str,
) -> Option<String> {
    let Ok((runtime_ptr, handle, mode)) = style_runtime_and_handle_from_object(scope, style) else {
        throw_type_error(scope, "Illegal invocation");
        return None;
    };
    let Ok(pseudo) = style_object_read_target(scope, style, mode) else {
        return Some(String::new());
    };
    let runtime = unsafe { &*runtime_ptr };
    if !style_property_exists(runtime, handle, property) {
        return Some(String::new());
    }
    read_live_style_property(
        scope,
        style,
        runtime,
        handle,
        mode,
        pseudo.as_ref(),
        property,
    )
}

pub(crate) fn set_live_style_named_property_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
    property: &str,
    value: v8::Local<'s, v8::Value>,
) {
    let Ok((runtime_ptr, handle, _)) = style_runtime_and_handle_from_object(scope, style) else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    if !style_property_exists(unsafe { &*runtime_ptr }, handle, property) {
        return;
    }
    let Some(value) = css_style_declaration_property_value(scope, value) else {
        return;
    };
    // Do not retain a native runtime lookup across author string conversion.
    let Ok((runtime_ptr, handle, mode)) = style_runtime_and_handle_from_object(scope, style) else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    if mode == StyleMode::Computed {
        crate::native_bridge::throw_dom_exception(
            scope,
            "NoModificationAllowedError",
            7,
            "Cannot modify a read-only CSSStyleDeclaration.",
        );
        return;
    }
    super::methods::set_live_inline_style_property(
        scope,
        runtime_ptr,
        handle,
        property,
        &value,
        false,
    );
}

// CSSStyleProperties indexed handlers also receive rule styles. Only live
// holders have a numeric reflector. Avoid constructing an error for rules,
// and still validate the full reflector before using a live handle.
fn indexed_live_style(
    scope: &mut v8::PinScope<'_, '_>,
    holder: v8::Local<'_, v8::Object>,
) -> Option<(*mut super::PageScriptHost, super::DomHandle, StyleMode)> {
    v8::Local::<v8::Number>::try_from(holder.get_internal_field(scope, 1)?).ok()?;
    style_runtime_and_handle_from_object(scope, holder).ok()
}

pub(super) fn style_indexed_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) -> v8::Intercepted {
    let Some((runtime_ptr, handle, mode)) = indexed_live_style(scope, args.holder()) else {
        return crate::detached_css_style::rule_style_indexed_getter(scope, index, args, rv);
    };
    let runtime = unsafe { &*runtime_ptr };
    if let Err(reason) = style_object_read_target(scope, args.holder(), mode) {
        if !style_object_lists_empty_computed_names(runtime, handle, reason) {
            return v8::Intercepted::kNo;
        }
        let Some(name) = computed_longhand_name_at(index as usize) else {
            return v8::Intercepted::kNo;
        };
        let Some(value) = v8_string(scope, name) else {
            return v8::Intercepted::kNo;
        };
        rv.set(value.into());
        return v8::Intercepted::kYes;
    }
    let Some(context) = live_style_read_context(
        scope,
        args.holder(),
        runtime,
        handle,
        mode,
        StyleReadTarget::Names,
    ) else {
        return v8::Intercepted::kYes;
    };
    let Some(name) =
        style_property_name_at_with_context(runtime, handle, mode, context, index as usize)
    else {
        return v8::Intercepted::kNo;
    };
    let Some(value) = v8_string(scope, &name) else {
        return v8::Intercepted::kNo;
    };
    rv.set(value.into());
    v8::Intercepted::kYes
}

pub(super) fn style_indexed_query<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Integer>,
) -> v8::Intercepted {
    let Some((runtime_ptr, handle, mode)) = indexed_live_style(scope, args.holder()) else {
        return crate::detached_css_style::rule_style_indexed_query(scope, index, args, rv);
    };
    let runtime = unsafe { &*runtime_ptr };
    if let Err(reason) = style_object_read_target(scope, args.holder(), mode) {
        if !style_object_lists_empty_computed_names(runtime, handle, reason)
            || index as usize >= computed_longhand_count()
        {
            return v8::Intercepted::kNo;
        }
        rv.set_int32(v8::PropertyAttribute::READ_ONLY.as_u32() as i32);
        return v8::Intercepted::kYes;
    }
    let Some(context) = live_style_read_context(
        scope,
        args.holder(),
        runtime,
        handle,
        mode,
        StyleReadTarget::Names,
    ) else {
        return v8::Intercepted::kYes;
    };
    if !style_property_index_exists_with_context(runtime, handle, mode, context, index as usize) {
        return v8::Intercepted::kNo;
    }
    rv.set_int32(v8::PropertyAttribute::READ_ONLY.as_u32() as i32);
    v8::Intercepted::kYes
}

pub(super) fn style_indexed_enumerator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Array>,
) {
    let Some((runtime_ptr, handle, mode)) = indexed_live_style(scope, args.holder()) else {
        return crate::detached_css_style::rule_style_indexed_enumerator(scope, args, rv);
    };
    let runtime = unsafe { &*runtime_ptr };
    if let Err(reason) = style_object_read_target(scope, args.holder(), mode) {
        let count = if style_object_lists_empty_computed_names(runtime, handle, reason) {
            computed_longhand_count()
        } else {
            0
        };
        let keys = (0..count)
            .map(|index| v8::Integer::new_from_unsigned(scope, index as u32).into())
            .collect::<Vec<_>>();
        rv.set(v8::Array::new_with_elements(scope, &keys));
        return;
    }
    let Some(context) = live_style_read_context(
        scope,
        args.holder(),
        runtime,
        handle,
        mode,
        StyleReadTarget::Names,
    ) else {
        return;
    };
    let keys = (0..style_property_count_with_context(runtime, handle, mode, context))
        .map(|index| v8::Integer::new_from_unsigned(scope, index as u32).into())
        .collect::<Vec<_>>();
    rv.set(v8::Array::new_with_elements(scope, &keys));
}
