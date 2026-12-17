use super::*;
pub(crate) use crate::webidl::dom_string_property_value as cssom_dom_string_property_value;

pub(crate) fn object_list_contains<'s>(
    objects: &[v8::Local<'s, v8::Object>],
    target: v8::Local<'s, v8::Object>,
) -> bool {
    objects
        .iter()
        .any(|candidate| candidate.strict_equals(target.into()))
}

pub(crate) fn dom_handle_from_marker_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Option<DomHandle> {
    if let Ok(value) = v8::Local::<v8::BigInt>::try_from(value) {
        let (index, lossless) = value.u64_value();
        return lossless.then(|| DomHandle::new(index as usize));
    }
    value
        .number_value(scope)
        .filter(|value| value.is_finite() && *value >= 0.0 && value.fract() == 0.0)
        .map(|value| DomHandle::new(value as usize))
}

pub(crate) fn constructor_document_base_url(
    scope: &mut v8::PinScope<'_, '_>,
    document_handle: Option<DomHandle>,
) -> Option<url::Url> {
    let host = context_host_ptr_from_global_bridge(scope)?;
    let host = unsafe { &*host };
    let document_handle = document_handle.unwrap_or_else(|| host.document_handle());
    host.dom_host()
        .node(document_handle)
        .and_then(Node::as_document)
        .map(|document| document.base_url().clone())
        .or_else(|| Some(host.document_url().clone()))
}

pub(crate) fn stylo_containing_rule_type_bits_for_parent_rule<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    parent_rule: v8::Local<'s, v8::Object>,
) -> Option<u32> {
    let mut bits = 0;
    let mut current = Some(parent_rule);
    while let Some(rule) = current {
        let rule_type = stylo_rule_type_for_css_rule_object(scope, rule)?;
        bits |= rule_type.bit();
        if rule_type == CssRuleType::SupportsCondition {
            bits |= CssRuleType::Style.bit();
        }
        current = get_private_value(scope, rule, CSS_RULE_PARENT_RULE_SLOT)
            .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok());
    }
    Some(bits)
}

pub(crate) fn stylo_containing_rule_type_for_stylo_rule_type(
    rule_type: CssRuleType,
) -> Option<CssRuleType> {
    (rule_type != CssRuleType::Keyframes
        && css_rule_nested_rules_slot_for_stylo_rule_type(rule_type).is_some())
    .then_some(rule_type)
}

pub(crate) fn css_nested_rule_block_with_stylo_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    parent_style_sheet: Option<v8::Local<'s, v8::Object>>,
    parent_rule: v8::Local<'s, v8::Object>,
    block_text: &str,
    rule_type: CssRuleType,
    style_rule_context: StyleRuleSelectorContext,
    wants_first_declaration_block: bool,
) -> Option<CssDetachedRuleListMutation> {
    let containing_rule_type_bits =
        stylo_containing_rule_type_bits_for_parent_rule(scope, parent_rule)?;
    let namespace_rule_texts = parent_style_sheet
        .map(|sheet| css_style_sheet_selector_namespace_context(scope, sheet))
        .unwrap_or_default()
        .stylo_parent_rule_texts();
    parse_nested_rule_block_snapshots_with_stylo(
        &namespace_rule_texts,
        block_text,
        rule_type,
        containing_rule_type_bits,
        stylo_parse_relative_rule_type(style_rule_context),
        wants_first_declaration_block,
    )
    .ok()
}

#[cfg(test)]
pub(crate) fn css_stylo_rule_type_is_insertable(rule_type: CssRuleType) -> Option<bool> {
    match rule_type {
        CssRuleType::Import
        | CssRuleType::Namespace
        | CssRuleType::LayerBlock
        | CssRuleType::LayerStatement
        | CssRuleType::Media
        | CssRuleType::Supports
        | CssRuleType::SupportsCondition
        | CssRuleType::Container
        | CssRuleType::Scope
        | CssRuleType::StartingStyle
        | CssRuleType::FontFace
        | CssRuleType::FontFeatureValues
        | CssRuleType::FontPaletteValues
        | CssRuleType::Keyframes
        | CssRuleType::Page
        | CssRuleType::CounterStyle
        | CssRuleType::Property
        | CssRuleType::Function => Some(true),
        CssRuleType::Style => None,
        _ => None,
    }
}

pub(crate) fn set_private_string(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
    slot: &'static str,
    value: &str,
) {
    if let Some(value) = v8_string(scope, value) {
        set_private_value(scope, object, slot, value.into());
    }
}

pub(crate) fn v8_string_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    values: &[String],
) -> v8::Local<'s, v8::Array> {
    let elements: Vec<_> = values
        .iter()
        .map(|name| v8_dynamic_string_value(scope, name))
        .collect();
    let array = v8::Array::new_with_elements(scope, &elements);
    let _ = array.set_integrity_level(scope, v8::IntegrityLevel::Frozen);
    array
}

pub(crate) fn set_private_u32(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
    slot: &'static str,
    value: u32,
) {
    set_private_value(
        scope,
        object,
        slot,
        v8::Integer::new_from_unsigned(scope, value).into(),
    );
}

pub(crate) fn set_private_u64(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
    slot: &'static str,
    value: u64,
) {
    set_private_value(
        scope,
        object,
        slot,
        v8::BigInt::new_from_u64(scope, value).into(),
    );
}

pub(crate) fn private_string<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    slot: &'static str,
) -> String {
    get_private_value(scope, object, slot)
        .and_then(|value| value.to_string(scope))
        .map(|value| value.to_rust_string_lossy(scope))
        .unwrap_or_default()
}

pub(crate) fn private_u32<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    slot: &'static str,
) -> Option<u32> {
    get_private_value(scope, object, slot).and_then(|value| value.uint32_value(scope))
}

pub(crate) fn private_u64<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    slot: &'static str,
) -> Option<u64> {
    get_private_value(scope, object, slot)
        .and_then(|value| v8::Local::<v8::BigInt>::try_from(value).ok())
        .and_then(|value| {
            let (id, lossless) = value.u64_value();
            (lossless && id != 0).then_some(id)
        })
}

pub(crate) fn css_rule_snapshots_contain_nested_rules(rule_snapshots: &[CssRuleSnapshot]) -> bool {
    rule_snapshots
        .iter()
        .any(|rule_snapshot| rule_snapshot.rule_type != CssRuleType::NestedDeclarations)
}

pub(crate) fn lightweight_css_style_object_css_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
) -> String {
    lightweight_css_style_css_text(scope, style).unwrap_or_else(|| {
        style
            .get(scope, v8str(scope, "cssText").into())
            .and_then(|value| value.to_string(scope))
            .map(|value| value.to_rust_string_lossy(scope))
            .unwrap_or_default()
    })
}

#[cfg(test)]
pub(crate) fn keyframes_name_candidate_matches(name: &str, serialized_name: &str) -> bool {
    css_keyframes_rule_name_from_css_text(&format!("@keyframes {serialized_name} {{}}"))
        .is_some_and(|parsed_name| parsed_name == name)
}

pub(crate) fn css_supports_condition_rule_name_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if let Some(Some(name)) = with_css_rule_native_binding(scope, args.this(), |binding| {
        binding.supports_condition_name()
    }) {
        rv.set(v8_dynamic_string_value(scope, &name));
    }
}

pub(crate) fn css_supports_rule_matches_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if !ensure_css_rule_object(scope, args.this(), "CSSSupportsRule", "matches") {
        return;
    }
    let matches = css_condition_rule_read_from_object(scope, args.this())
        .filter(|view| view.rule_type == CssRuleType::Supports)
        .is_some_and(|view| {
            css_supports_condition_text_in_document(&view.condition_text, || {
                let sheet =
                    get_private_object(scope, args.this(), CSS_RULE_PARENT_STYLE_SHEET_SLOT)?;
                media_list::stylesheet_document(scope, sheet)
            })
        });
    rv.set_bool(matches);
}

pub(crate) fn v8_dynamic_string_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: &str,
) -> v8::Local<'s, v8::Value> {
    v8_string(scope, value)
        .map(Into::into)
        .unwrap_or_else(|| v8::String::empty(scope).into())
}

pub(crate) fn css_descriptor_rule_style_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
    interface: &str,
    rule_type: u32,
) {
    if !ensure_css_rule_type_object(scope, args.this(), interface, "style", rule_type) {
        return;
    }
    let Some(css_text) =
        cssom_dom_string_property_value(scope, args.get(0), "CSSStyleDeclaration", "cssText")
    else {
        return;
    };
    let style = if rule_type == CSS_RULE_MARGIN_RULE_TYPE {
        css_margin_rule_style_object(scope, args.this())
    } else if rule_type == CSS_RULE_FONT_FACE_RULE_TYPE {
        css_font_face_rule_style_object(scope, args.this())
    } else if rule_type == CSS_RULE_PAGE_RULE_TYPE {
        css_page_rule_style_object(scope, args.this())
    } else {
        return;
    };
    set_style_object_css_text(scope, style, &css_text);
}

pub(crate) fn set_style_object_css_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
    css_text: &str,
) {
    let _ = set_lightweight_css_style_css_text(scope, style, css_text);
}
