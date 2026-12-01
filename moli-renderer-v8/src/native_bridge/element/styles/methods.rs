use style::{
    Atom,
    properties::{ComputedValues, LonghandId, PropertyDeclaration, PropertyId},
    servo_arc::Arc as ServoArc,
};
use style_traits::ToCss;

use super::style_object_computation_context;

use crate::{
    css_style::{
        CssStyleDeclarationItemArgs, CssStyleDeclarationPropertyArgs,
        CssStyleDeclarationSetPropertyArgs, CssStyleEntry as StyleEntry,
        canonical_style_property_name,
    },
    document_runtime::DomHandle,
    native_bridge::PageScriptHost,
    util::{throw_type_error, v8_string},
    webidl,
};

use super::declaration::{
    InlineStylePropertyWrite, StyleMode, all_shorthand_applies_to,
    cssom_style_property_affected_names_with_pdb, cssom_text_decoration_line_value_is_compat,
    expand_unresolved_box_shorthand_entries_for_mutation,
    parse_style_property_entries_for_cssom_fallback_write,
    parse_style_property_entries_for_cssom_write, set_inline_style_property_with_pdb_storage,
    set_style_entries_if_changed_with_inline_base_url, set_style_entries_with_inline_base_url,
    shorthand_longhands, style_base_url, style_entries, style_entries_for_style_object,
    style_property_name_at_with_context, style_property_names_with_context,
    style_property_priority, style_property_value, style_runtime_and_handle_from_object,
    supported_declared_property, try_commit_inline_animation_properties,
};
use super::public_layout::{live_style_read_context, read_live_style_property};
use super::style_object_forces_empty_computed;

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
    let name = canonical_style_property_name(property);
    if !supported_declared_property(&name) {
        return;
    }
    set_live_inline_style_property(
        scope,
        style,
        runtime_ptr,
        handle,
        InlineStylePropertyUpdate {
            name: &name,
            value,
            priority,
            typed_values,
        },
    );
}

pub(crate) fn commit_animation_style_declarations(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    declarations: Vec<PropertyDeclaration>,
) {
    let mut properties = declarations
        .into_iter()
        .filter_map(|declaration| {
            let mut value = String::new();
            declaration.to_css(&mut value).ok()?;
            Some((declaration.id().to_css_string(), value))
        })
        .collect::<Vec<_>>();
    if properties.is_empty() {
        return;
    }
    properties.sort_unstable_by(|left, right| left.0.cmp(&right.0));
    let runtime = unsafe { &*runtime_ptr };
    let inline_base = runtime.existing_element_inline_style_base_url(handle);
    let url = inline_base
        .clone()
        .unwrap_or_else(|| style_base_url(runtime, handle));
    if try_commit_inline_animation_properties(scope, runtime_ptr, handle, &properties, &url) {
        return;
    }
    let mut entries = style_entries(runtime, handle);
    let mut changed = false;
    for (name, value) in properties {
        let Some(parsed) = parse_style_property_entries_for_cssom_fallback_write(
            &entries,
            &name,
            &value,
            false,
            Some(&url),
        ) else {
            continue;
        };
        if parsed.entries.iter().all(|entry| {
            entries
                .iter()
                .rev()
                .find(|previous| previous.name == entry.name)
                .is_some_and(|previous| {
                    previous.value == entry.value && previous.priority == entry.priority
                })
        }) {
            continue;
        }
        expand_unresolved_box_shorthand_entries_for_mutation(&mut entries, &parsed.affected_names);
        retain_unaffected_style_entries(&mut entries, &name, &parsed.affected_names);
        entries.extend(parsed.entries);
        changed = true;
    }
    if changed {
        set_style_entries_if_changed_with_inline_base_url(
            scope,
            runtime_ptr,
            handle,
            &entries,
            inline_base.as_ref(),
            "",
            None,
        );
    }
}

pub(super) struct InlineStylePropertyUpdate<'a> {
    pub(super) name: &'a str,
    pub(super) value: &'a str,
    pub(super) priority: bool,
    pub(super) typed_values: Option<moli_css_parse::CssDeclaredNumericValues>,
}

pub(super) fn set_live_inline_style_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    property: InlineStylePropertyUpdate<'_>,
) {
    if !try_write_inline_style_property(scope, style, runtime_ptr, handle, property) {
        crate::custom_elements::dispatch_unchanged_attribute_changed_callback(
            scope,
            runtime_ptr,
            handle,
            "style",
        );
    }
}

fn try_write_inline_style_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    property: InlineStylePropertyUpdate<'_>,
) -> bool {
    let InlineStylePropertyUpdate {
        name,
        value,
        priority,
        typed_values,
    } = property;
    match set_inline_style_property_with_pdb_storage(
        scope,
        runtime_ptr,
        handle,
        name,
        value,
        priority,
        typed_values.as_ref(),
    ) {
        InlineStylePropertyWrite::AttributeWritten => return true,
        InlineStylePropertyWrite::NoAttributeWrite => return false,
        InlineStylePropertyWrite::NeedsCompatibilityEntries => {}
    }
    let (style_object_entries, current_base_url) = {
        let runtime = unsafe { &*runtime_ptr };
        (
            style_entries_for_style_object(scope, style, runtime, handle),
            style_base_url(runtime, handle),
        )
    };
    let mut entries = style_object_entries.entries;
    let update_inline_style_base = name == "background-image" && !value.is_empty();
    if value.is_empty() {
        if !remove_style_entries(&mut entries, name) {
            return false;
        }
    } else if name == "all" {
        let Some(parsed_entries) = parse_style_property_entries_for_cssom_write(
            name,
            value,
            priority,
            Some(&current_base_url),
        ) else {
            return false;
        };
        entries.retain(|entry| entry.name != "all");
        entries.extend(parsed_entries.entries);
    } else {
        let Some(parsed_entries) = parse_style_property_entries_for_cssom_fallback_write(
            &entries,
            name,
            value,
            priority,
            Some(&current_base_url),
        ) else {
            return false;
        };
        expand_unresolved_box_shorthand_entries_for_mutation(
            &mut entries,
            &parsed_entries.affected_names,
        );
        retain_unaffected_style_entries(&mut entries, name, &parsed_entries.affected_names);
        entries.extend(parsed_entries.entries);
    }
    if update_inline_style_base {
        unsafe { &mut *runtime_ptr }
            .set_element_inline_style_base_url(handle, current_base_url.clone());
    }
    let inline_base_url = if update_inline_style_base {
        Some(current_base_url)
    } else {
        style_object_entries.base_url
    };
    set_style_entries_if_changed_with_inline_base_url(
        scope,
        runtime_ptr,
        handle,
        &entries,
        inline_base_url.as_ref(),
        name,
        typed_values,
    )
}

fn remove_style_entries(entries: &mut Vec<StyleEntry>, name: &str) -> bool {
    let before = entries.len();
    if name == "all" {
        entries.retain(|entry| entry.name != "all" && !all_shorthand_applies_to(&entry.name));
    } else if let Some(longhands) = shorthand_longhands(name) {
        entries.retain(|entry| {
            entry.name != name && !longhands.iter().any(|longhand| entry.name == *longhand)
        });
    } else if let Some(affected_names) = cssom_style_property_affected_names_with_pdb(name) {
        retain_unaffected_style_entries(entries, name, &affected_names);
    } else {
        entries.retain(|entry| entry.name != name);
    }
    entries.len() != before
}

pub(super) fn retain_unaffected_style_entries(
    entries: &mut Vec<StyleEntry>,
    property: &str,
    affected_names: &[String],
) {
    entries.retain(|entry| {
        entry.name != property
            && !affected_names.iter().any(|name| name == &entry.name)
            && shorthand_longhands(&entry.name).is_none_or(|longhands| {
                !affected_names
                    .iter()
                    .any(|name| longhands.iter().any(|longhand| longhand == name))
            })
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
    if style_object_forces_empty_computed(scope, args.this(), mode) {
        rv.set_empty_string();
        return;
    }
    let Some(value) = read_live_style_property(
        scope,
        args.this(),
        runtime_ptr,
        handle,
        mode,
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
    read_live_style_property(scope, style, runtime_ptr, handle, mode, property)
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
    let runtime = unsafe { &*runtime_ptr };
    let base = runtime.existing_element_inline_style_base_url(handle);
    super::declaration::inline_style_declaration_state_for_handle(runtime, handle, base.as_ref())
        .block
        .typed_easing_values(property)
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
    let context = style_object_computation_context(scope, style);
    let read = super::ComputedStyleRead::new_with_context(runtime, handle, context);
    let computed = read.computed_values()?;
    let id = PropertyId::parse_enabled_for_all_content(property).ok()?;
    if let PropertyId::Custom(name) = id {
        return Some(ComputedTypedStyleValue::CustomProperty {
            style: computed,
            name,
        });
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
            moli_css_parse::ParsedTypedStyleValue { css_text, values },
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
        moli_css_parse::ParsedTypedStyleValue { css_text, values },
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
    if parsed.property.starts_with("--")
        && !moli_css_parse::is_cssom_custom_property_name(&parsed.property)
    {
        rv.set_empty_string();
        return;
    }
    let name = canonical_style_property_name(&parsed.property);
    let previous = style_property_value(unsafe { &*runtime_ptr }, handle, mode, &name);
    let previous = if name == "text-decoration"
        && cssom_text_decoration_line_value_is_compat(&style_property_value(
            unsafe { &*runtime_ptr },
            handle,
            mode,
            "text-decoration-line",
        )) {
        String::new()
    } else {
        previous
    };
    let write = set_inline_style_property_with_pdb_storage(
        scope,
        runtime_ptr,
        handle,
        &name,
        "",
        false,
        None,
    );
    if !matches!(write, InlineStylePropertyWrite::NeedsCompatibilityEntries) {
        if matches!(write, InlineStylePropertyWrite::NoAttributeWrite) {
            crate::custom_elements::dispatch_unchanged_attribute_changed_callback(
                scope,
                runtime_ptr,
                handle,
                "style",
            );
        }
        rv.set(
            v8_string(scope, &previous)
                .unwrap_or_else(|| v8::String::empty(scope))
                .into(),
        );
        return;
    }
    if name != "all" && previous.is_empty() {
        if supported_declared_property(&name) {
            crate::custom_elements::dispatch_unchanged_attribute_changed_callback(
                scope,
                runtime_ptr,
                handle,
                "style",
            );
        }
        rv.set_empty_string();
        return;
    }
    let style_object_entries =
        style_entries_for_style_object(scope, args.this(), unsafe { &*runtime_ptr }, handle);
    let mut entries = style_object_entries.entries;
    let inline_base_url = style_object_entries.base_url;
    let removed = remove_style_entries(&mut entries, &name);
    if name == "all" && previous.is_empty() && !removed {
        crate::custom_elements::dispatch_unchanged_attribute_changed_callback(
            scope,
            runtime_ptr,
            handle,
            "style",
        );
        rv.set_empty_string();
        return;
    }
    set_style_entries_with_inline_base_url(
        scope,
        runtime_ptr,
        handle,
        &entries,
        inline_base_url.as_ref(),
        &name,
    );
    if let Some(previous) = v8_string(scope, &previous) {
        rv.set(previous.into());
    } else {
        rv.set_empty_string();
    }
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
    if style_object_forces_empty_computed(scope, args.this(), mode) {
        rv.set_empty_string();
        return;
    }
    let runtime = unsafe { &*runtime_ptr };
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
    let base_url = style_base_url(unsafe { &*runtime_ptr }, handle);
    super::declaration::set_inline_style_css_text_with_pdb_storage(
        scope,
        runtime_ptr,
        handle,
        "",
        &base_url,
    );
}
