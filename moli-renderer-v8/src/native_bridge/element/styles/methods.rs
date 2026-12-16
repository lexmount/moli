use style::{
    Atom,
    properties::{ComputedValues, LonghandId, PropertyId},
    servo_arc::Arc as ServoArc,
};

use super::style_object_computation_context;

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

use super::declaration::{
    StyleMode, set_inline_style_property, style_property_name_at_with_context,
    style_property_names_with_context, style_property_priority,
    style_runtime_and_handle_from_object,
};
use super::public_layout::{live_style_read_context, read_live_style_property};
use super::{style_object_forces_empty_computed, style_object_lists_empty_computed_names};

pub(crate) fn style_set_property_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((_, _, mode)) = style_runtime_and_handle_from_object(scope, args.this()) else {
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
    set_style_property_from_object(
        scope,
        args.this(),
        &parsed.property,
        &parsed.value,
        parsed.priority.eq_ignore_ascii_case("important"),
    );
}

/// Mutate the native declaration without consulting author-overridable JS methods.
pub(crate) fn set_style_property_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
    property: &str,
    value: &str,
    priority: bool,
) {
    set_typed_style_property_from_object(scope, style, property, value, priority, None);
}

pub(crate) fn set_typed_style_property_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
    property: &str,
    value: &str,
    priority: bool,
    typed_values: Option<moli_css_parse::CssDeclaredNumericValues>,
) {
    let Ok((runtime_ptr, handle, mode)) = style_runtime_and_handle_from_object(scope, style) else {
        return;
    };
    if mode == StyleMode::Computed {
        return;
    }
    if property.starts_with("--") && !moli_css_parse::is_cssom_custom_property_name(property) {
        return;
    }
    set_live_inline_style_property(
        scope,
        runtime_ptr,
        handle,
        InlineStylePropertyUpdate {
            name: property,
            value,
            priority,
            typed_values,
        },
    );
}

pub(super) struct InlineStylePropertyUpdate<'a> {
    pub(super) name: &'a str,
    pub(super) value: &'a str,
    pub(super) priority: bool,
    pub(super) typed_values: Option<moli_css_parse::CssDeclaredNumericValues>,
}

pub(super) fn set_live_inline_style_property(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    property: InlineStylePropertyUpdate<'_>,
) {
    let InlineStylePropertyUpdate {
        name,
        value,
        priority,
        typed_values,
    } = property;
    moli_css_parse::ensure_stylo_browser_compat_prefs();
    if style::properties::PropertyId::parse_enabled_for_all_content(name).is_err() {
        return;
    }
    if !set_inline_style_property(
        scope,
        runtime_ptr,
        handle,
        name,
        value,
        priority,
        typed_values,
    ) {
        crate::custom_elements::dispatch_unchanged_attribute_changed_callback(
            scope,
            runtime_ptr,
            handle,
            "style",
        );
    }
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
    if style_object_forces_empty_computed(scope, args.this(), mode) {
        rv.set_empty_string();
        return;
    }
    let runtime = unsafe { &*runtime_ptr };
    let Some(value) =
        read_live_style_property(scope, args.this(), runtime, handle, mode, &parsed.property)
    else {
        return;
    };
    if let Some(value) = v8_string(scope, &value) {
        rv.set(value.into());
    } else {
        rv.set_empty_string();
    }
}

pub(crate) fn style_property_value_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
    property: &str,
) -> Option<String> {
    let Ok((runtime_ptr, handle, mode)) = style_runtime_and_handle_from_object(scope, style) else {
        return None;
    };
    if style_object_forces_empty_computed(scope, style, mode) {
        return Some(String::new());
    }
    let runtime = unsafe { &*runtime_ptr };
    read_live_style_property(scope, style, runtime, handle, mode, property)
}

pub(crate) fn style_property_names_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
) -> Option<Vec<String>> {
    let Ok((runtime_ptr, handle, mode)) = style_runtime_and_handle_from_object(scope, style) else {
        return None;
    };
    if style_object_forces_empty_computed(scope, style, mode) {
        return Some(Vec::new());
    }
    let runtime = unsafe { &*runtime_ptr };
    let context = live_style_read_context(scope, style, runtime, handle, mode, None)?;
    Some(style_property_names_with_context(
        runtime, handle, mode, context,
    ))
}

pub(crate) fn style_typed_numeric_values_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
    property: &str,
) -> Option<moli_css_parse::CssDeclaredNumericValues> {
    let (runtime_ptr, handle, StyleMode::Inline) =
        style_runtime_and_handle_from_object(scope, style).ok()?
    else {
        return None;
    };
    unsafe { &*runtime_ptr }
        .element_inline_style_declaration_state(handle)?
        .block
        .typed_numeric_values(property)
        .cloned()
}

pub(crate) fn style_typed_easing_values_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
    property: &str,
) -> Option<Vec<moli_css_parse::TypedEasingValue>> {
    let (runtime_ptr, handle, StyleMode::Inline) =
        style_runtime_and_handle_from_object(scope, style).ok()?
    else {
        return None;
    };
    unsafe { &*runtime_ptr }
        .element_inline_style_declaration_state(handle)?
        .block
        .typed_easing_values(property)
}

pub(crate) fn style_typed_component_value_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
    longhand: LonghandId,
) -> Option<moli_css_parse::ParsedTypedStyleValue> {
    let (runtime_ptr, handle, StyleMode::Inline) =
        style_runtime_and_handle_from_object(scope, style).ok()?
    else {
        return None;
    };
    unsafe { &*runtime_ptr }
        .element_inline_style_declaration_state(handle)?
        .block
        .typed_component_value(longhand)
}

pub(crate) enum ComputedTypedStyleValue {
    Declaration(moli_css_parse::ParsedTypedStyleValue),
    CustomProperty {
        style: ServoArc<ComputedValues>,
        name: Atom,
    },
}

/// Typed OM observes computed values, before CSSOM resolves percentages and
/// auto sizes against layout. Reuse the declaration's document/viewport and
/// retained style observation rather than reading serialized used values.
pub(crate) fn computed_typed_style_value_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
    property: &str,
) -> Option<ComputedTypedStyleValue> {
    let (runtime_ptr, handle, StyleMode::Computed) =
        style_runtime_and_handle_from_object(scope, style).ok()?
    else {
        return None;
    };
    if style_object_forces_empty_computed(scope, style, StyleMode::Computed) {
        return None;
    }
    let runtime = unsafe { &*runtime_ptr };
    let context =
        style_object_computation_context(scope, style, runtime, handle, StyleMode::Computed);
    let read = super::ComputedStyleRead::new_with_context(runtime, handle, context);
    let computed = read.computed_values()?;
    let id = PropertyId::parse_enabled_for_all_content(property).ok()?;
    if let PropertyId::Custom(name) = id {
        return Some(ComputedTypedStyleValue::CustomProperty {
            style: computed,
            name,
        });
    }
    if let Some(longhand) = moli_css_parse::explicit_component_longhand(property) {
        let declaration = computed.computed_or_resolved_declaration(longhand, None);
        if let Some(value) = moli_css_parse::typed_component_value(&declaration) {
            return Some(ComputedTypedStyleValue::Declaration(value));
        }
    }
    if let Some(longhand) = id.longhand_id()
        && matches!(
            longhand.to_physical(computed.writing_mode),
            LonghandId::AccentColor
                | LonghandId::BackgroundColor
                | LonghandId::BorderTopColor
                | LonghandId::BorderRightColor
                | LonghandId::BorderBottomColor
                | LonghandId::BorderLeftColor
                | LonghandId::CaretColor
                | LonghandId::ColumnRuleColor
                | LonghandId::Fill
                | LonghandId::FloodColor
                | LonghandId::LightingColor
                | LonghandId::OutlineColor
                | LonghandId::StopColor
                | LonghandId::Stroke
                | LonghandId::TextDecorationColor
                | LonghandId::TextEmphasisColor
                | LonghandId::WebkitTextFillColor
                | LonghandId::WebkitTextStrokeColor
        )
    {
        // Resolve the foreground color from the sampled style before choosing
        // a Typed OM representation. Stylo also distinguishes caret auto
        // (which resolves to a color) from accent auto (a keyword).
        let mut context = style::values::resolved::Context {
            style: &computed,
            for_property: id,
            current_longhand: None,
        };
        let declaration = computed.computed_or_resolved_declaration(longhand, Some(&mut context));
        let mut css_text = String::new();
        declaration.to_css(&mut css_text).ok()?;
        let values = declaration
            .to_typed_value_list()
            .map(moli_css_parse::TypedStyleValueList::Native);
        return Some(ComputedTypedStyleValue::Declaration(
            moli_css_parse::ParsedTypedStyleValue {
                css_text,
                values,
                declaration_text: None,
            },
        ));
    }
    let mut css_text = String::new();
    computed
        .computed_or_resolved_property_value(id.clone(), None, &mut css_text)
        .ok()?;
    if css_text.is_empty() && id.as_shorthand().is_ok() {
        // Stylo cannot serialize every computed shorthand. Use this read's
        // shared CSSOM serializer, retaining one property-associated opaque
        // value rather than splitting a shorthand into keywords or layers.
        css_text = read.property(property);
    }
    if css_text.is_empty() {
        return None;
    }
    let values = moli_css_parse::computed_typed_style_value_list(&computed, &id);
    Some(ComputedTypedStyleValue::Declaration(
        moli_css_parse::ParsedTypedStyleValue {
            css_text,
            values,
            declaration_text: None,
        },
    ))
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
    let name = &parsed.property;
    let previous = unsafe { &*runtime_ptr }
        .element_inline_style_declaration_state(handle)
        .filter(|state| state.block.property_is_declared(name))
        .and_then(|state| state.block.property_value(name))
        .unwrap_or_default();
    set_live_inline_style_property(
        scope,
        runtime_ptr,
        handle,
        InlineStylePropertyUpdate {
            name,
            value: "",
            priority: false,
            typed_values: None,
        },
    );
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
    if style_object_forces_empty_computed(scope, args.this(), mode) {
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
    if style_object_forces_empty_computed(scope, args.this(), mode) {
        if style_object_lists_empty_computed_names(scope, runtime, args.this(), mode, handle)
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
    let Some(context) = live_style_read_context(scope, args.this(), runtime, handle, mode, None)
    else {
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

/// Whether this native CSS declaration represents computed rather than specified style.
pub(crate) fn style_declaration_is_computed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
) -> bool {
    style_runtime_and_handle_from_object(scope, style)
        .is_ok_and(|(_, _, mode)| mode == StyleMode::Computed)
}

pub(crate) fn clear_inline_style_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
) {
    let Ok((runtime_ptr, handle, StyleMode::Inline)) =
        style_runtime_and_handle_from_object(scope, style)
    else {
        return;
    };
    let base_url = unsafe { &*runtime_ptr }.element_inline_style_base_url(handle);
    super::declaration::set_inline_style_css_text(scope, runtime_ptr, handle, "", &base_url);
}
