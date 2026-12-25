use crate::util::{throw_type_error, v8_string};

use super::declaration::{
    StyleMode, set_inline_style_css_text, style_base_url, style_css_text_for_computed,
    style_runtime_and_handle_from_object,
};
use super::public_layout::{StyleReadTarget, live_style_read_context};
use super::{
    style_object_forces_empty_computed, style_object_lists_empty_computed_names,
    style_object_property_count_with_context,
};
use crate::style_engine::computed_longhand_count;
use crate::{css_style::CssStyleDeclarationCssTextArgs, webidl};

pub(crate) fn style_length_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    set_style_length(scope, args.this(), &mut rv);
}

fn set_style_length<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
    rv: &mut v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle, mode)) = style_runtime_and_handle_from_object(scope, style) else {
        throw_style_declaration_illegal_invocation(scope, "get", "length");
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    if style_object_forces_empty_computed(scope, style, mode) {
        let length = if style_object_lists_empty_computed_names(scope, runtime, style, mode, handle)
        {
            computed_longhand_count()
        } else {
            0
        };
        rv.set(v8::Integer::new(scope, length as i32).into());
        return;
    }
    let Some(context) =
        live_style_read_context(scope, style, runtime, handle, mode, StyleReadTarget::Names)
    else {
        return;
    };
    let length =
        style_object_property_count_with_context(scope, style, runtime, handle, mode, context)
            as i32;
    rv.set(v8::Integer::new(scope, length).into());
}

pub(crate) fn style_css_text_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    set_style_css_text(scope, args.this(), &mut rv);
}

fn set_style_css_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
    rv: &mut v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle, mode)) = style_runtime_and_handle_from_object(scope, style) else {
        throw_style_declaration_illegal_invocation(scope, "get", "cssText");
        return;
    };
    if style_object_forces_empty_computed(scope, style, mode) {
        rv.set(v8::String::empty(scope).into());
        return;
    }
    let runtime = unsafe { &*runtime_ptr };
    let value = if mode == StyleMode::Computed {
        style_css_text_for_computed(runtime, handle)
    } else {
        runtime
            .element_inline_style_declaration_state(handle)
            .map_or_else(String::new, |state| state.css_text())
    };
    let Some(value) = v8_string(scope, &value) else {
        rv.set_null();
        return;
    };
    rv.set(value.into());
}

pub(crate) fn style_css_text_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if style_runtime_and_handle_from_object(scope, args.this()).is_err() {
        throw_style_declaration_illegal_invocation(scope, "set", "cssText");
        return;
    }
    let Some(parsed) = webidl::parse_args::<CssStyleDeclarationCssTextArgs>(scope, &args) else {
        return;
    };
    // Conversion can run author code. Resolve the native declaration again
    // before accessing its runtime or applying the readonly flag.
    let Ok((runtime_ptr, handle, mode)) = style_runtime_and_handle_from_object(scope, args.this())
    else {
        throw_style_declaration_illegal_invocation(scope, "set", "cssText");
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
    let base_url = style_base_url(unsafe { &*runtime_ptr }, handle);
    crate::custom_elements::with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
        set_inline_style_css_text(scope, runtime_ptr, handle, &parsed.value, &base_url);
    });
    rv.set_undefined();
}

fn throw_style_declaration_illegal_invocation(
    scope: &mut v8::PinScope<'_, '_>,
    operation: &str,
    member: &str,
) {
    throw_type_error(
        scope,
        &format!("Failed to {operation} '{member}' on 'CSSStyleDeclaration': Illegal invocation."),
    );
}
