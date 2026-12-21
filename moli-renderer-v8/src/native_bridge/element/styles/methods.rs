use super::{StyleMapEntries, StyleMapValues};
use crate::{
    css_style::{
        CssStyleDeclarationItemArgs, CssStyleDeclarationPropertyArgs,
        CssStyleDeclarationSetPropertyArgs,
    },
    document_runtime::DomHandle,
    native_bridge::PageScriptHost,
    util::{throw_type_error, v8_string},
    webidl,
};
use style::properties::PropertyId;

use super::declaration::{
    StyleMode, set_inline_style_property, style_property_name_at_with_context,
    style_property_priority, style_runtime_and_handle_from_object,
};
use super::public_layout::{StyleReadTarget, live_style_read_context, read_live_style_property};
use super::{style_object_lists_empty_computed_names, style_object_read_target};

pub(crate) fn style_set_property_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle, mode)) = style_runtime_and_handle_from_object(scope, args.this())
    else {
        throw_style_declaration_method_illegal_invocation(scope, "setProperty");
        return;
    };
    let Some(parsed) = webidl::parse_args::<CssStyleDeclarationSetPropertyArgs>(scope, &args)
    else {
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
    if !parsed.priority.is_empty() && !parsed.priority.eq_ignore_ascii_case("important") {
        return;
    }
    set_live_inline_style_property(
        scope,
        runtime_ptr,
        handle,
        &parsed.property,
        &parsed.value,
        parsed.priority.eq_ignore_ascii_case("important"),
    );
}

/// Apply an editing command to the native declaration, bypassing JS overrides.
pub(crate) fn set_style_property_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
    property: &str,
    value: &str,
    priority: bool,
) {
    let Ok((runtime_ptr, handle, StyleMode::Inline)) =
        style_runtime_and_handle_from_object(scope, style)
    else {
        return;
    };
    set_live_inline_style_property(scope, runtime_ptr, handle, property, value, priority);
}

pub(super) fn set_live_inline_style_property(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    name: &str,
    value: &str,
    priority: bool,
) {
    let Some(property) = inline_property_id(name) else {
        return;
    };
    set_inline_property_by_id(scope, runtime_ptr, handle, &property, value, priority);
}

fn inline_property_id(name: &str) -> Option<PropertyId> {
    moli_css_parse::ensure_stylo_browser_compat_prefs();
    PropertyId::parse_enabled_for_all_content(name).ok()
}

fn set_inline_property_by_id(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    property: &PropertyId,
    value: &str,
    priority: bool,
) {
    crate::custom_elements::with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
        let input = crate::css_style::CssPropertyInput::cssom_by_id(property, value, priority);
        if !set_inline_style_property(scope, runtime_ptr, handle, input) {
            crate::custom_elements::dispatch_unchanged_attribute_changed_callback(
                scope,
                runtime_ptr,
                handle,
                "style",
            );
        }
    });
}

pub(crate) fn style_get_property_value_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle, mode)) = style_runtime_and_handle_from_object(scope, args.this())
    else {
        throw_style_declaration_method_illegal_invocation(scope, "getPropertyValue");
        return;
    };
    let Some(parsed) = webidl::parse_args::<CssStyleDeclarationPropertyArgs>(scope, &args) else {
        rv.set_empty_string();
        return;
    };
    let Ok(pseudo) = style_object_read_target(scope, args.this(), mode) else {
        rv.set_empty_string();
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    let Some(value) = read_live_style_property(
        scope,
        args.this(),
        runtime,
        handle,
        mode,
        pseudo.as_ref(),
        &parsed.property,
    ) else {
        return;
    };
    if let Some(value) = v8_string(scope, &value) {
        rv.set(value.into());
    } else {
        rv.set_empty_string();
    }
}

fn with_computed_style_map<'s, R: Default>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
    project: impl FnOnce(&super::ComputedStyleRead<'_>) -> R,
) -> Option<R> {
    with_computed_target(
        scope,
        style,
        StyleReadTarget::Computed,
        |_, runtime, handle, context| {
            project(&super::ComputedStyleRead::new_with_context(
                runtime, handle, context,
            ))
        },
    )
}

pub(crate) fn computed_style_map_values_from_object<'s, V: StyleMapValues>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
    property: &crate::style_engine::StyleMapProperty,
) -> Option<V> {
    with_computed_style_map(scope, style, |read| read.typed_om_values(property))
}

pub(crate) fn computed_style_map_has_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
    property: &crate::style_engine::StyleMapProperty,
) -> Option<bool> {
    with_computed_style_map(scope, style, |read| read.typed_om_has(property))
}

pub(crate) fn computed_style_map_entries_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
) -> Option<StyleMapEntries> {
    with_computed_style_map(scope, style, |read| read.typed_om_entries())
}

fn with_computed_target<'s, R: Default>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
    target: StyleReadTarget<'_>,
    project: impl FnOnce(
        &mut v8::PinScope<'s, '_>,
        &PageScriptHost,
        DomHandle,
        super::StyleComputationContext,
    ) -> R,
) -> Option<R> {
    let (runtime_ptr, handle, mode) = style_runtime_and_handle_from_object(scope, style).ok()?;
    if mode != StyleMode::Computed {
        return None;
    }
    if style_object_read_target(scope, style, mode).is_err() {
        return Some(R::default());
    }
    let runtime = unsafe { &*runtime_ptr };
    let context = live_style_read_context(scope, style, runtime, handle, mode, target)?;
    Some(project(scope, runtime, handle, context))
}

pub(crate) fn computed_style_map_size_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
) -> Option<usize> {
    with_computed_target(
        scope,
        style,
        StyleReadTarget::Names,
        |scope, runtime, handle, context| {
            super::style_object_property_count_with_context(
                scope,
                style,
                runtime,
                handle,
                StyleMode::Computed,
                context,
            )
        },
    )
}

pub(crate) fn computed_style_property_names_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
) -> Option<Vec<String>> {
    with_computed_target(
        scope,
        style,
        StyleReadTarget::Names,
        |_, runtime, handle, context| {
            super::computed_names::computed_property_names(runtime, handle, context)
        },
    )
}

pub(crate) fn style_remove_property_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle, mode)) = style_runtime_and_handle_from_object(scope, args.this())
    else {
        throw_style_declaration_method_illegal_invocation(scope, "removeProperty");
        return;
    };
    let Some(parsed) = webidl::parse_args::<CssStyleDeclarationPropertyArgs>(scope, &args) else {
        rv.set_empty_string();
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
    let Some(property) = inline_property_id(&parsed.property) else {
        rv.set_empty_string();
        return;
    };
    let previous = unsafe { &*runtime_ptr }
        .element_inline_style_declaration_state(handle)
        .and_then(|state| state.block.declared_property_value(&property))
        .unwrap_or_default();
    set_inline_property_by_id(scope, runtime_ptr, handle, &property, "", false);
    rv.set(
        v8_string(scope, &previous)
            .unwrap_or_else(|| v8::String::empty(scope))
            .into(),
    );
}

pub(crate) fn style_get_property_priority_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle, mode)) = style_runtime_and_handle_from_object(scope, args.this())
    else {
        throw_style_declaration_method_illegal_invocation(scope, "getPropertyPriority");
        return;
    };
    let Some(parsed) = webidl::parse_args::<CssStyleDeclarationPropertyArgs>(scope, &args) else {
        rv.set(v8::String::empty(scope).into());
        return;
    };
    if style_object_read_target(scope, args.this(), mode).is_err() {
        rv.set(v8::String::empty(scope).into());
        return;
    }
    let priority = style_property_priority(unsafe { &*runtime_ptr }, handle, &parsed.property);
    if let Some(priority) = v8_string(scope, &priority) {
        rv.set(priority.into());
    } else {
        rv.set(v8::String::empty(scope).into());
    }
}

pub(crate) fn style_item_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'item' on 'CSSStyleDeclaration': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Ok((runtime_ptr, handle, mode)) = style_runtime_and_handle_from_object(scope, args.this())
    else {
        throw_style_declaration_method_illegal_invocation(scope, "item");
        return;
    };
    let Some(parsed) = webidl::parse_args::<CssStyleDeclarationItemArgs>(scope, &args) else {
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    if let Err(reason) = style_object_read_target(scope, args.this(), mode) {
        if style_object_lists_empty_computed_names(runtime, handle, reason)
            && let Some(name) =
                crate::style_engine::computed_longhand_name_at(parsed.index as usize)
            && let Some(name) = v8_string(scope, name)
        {
            rv.set(name.into());
            return;
        }
        rv.set_empty_string();
        return;
    }
    let Some(context) = live_style_read_context(
        scope,
        args.this(),
        runtime,
        handle,
        mode,
        StyleReadTarget::Names,
    ) else {
        return;
    };
    let Some(name) =
        style_property_name_at_with_context(runtime, handle, mode, context, parsed.index as usize)
    else {
        rv.set_empty_string();
        return;
    };
    if let Some(name) = v8_string(scope, &name) {
        rv.set(name.into());
    } else {
        rv.set_empty_string();
    }
}

fn throw_style_declaration_method_illegal_invocation(
    scope: &mut v8::PinScope<'_, '_>,
    method: &str,
) {
    throw_type_error(
        scope,
        &format!("Failed to execute '{method}' on 'CSSStyleDeclaration': Illegal invocation."),
    );
}
