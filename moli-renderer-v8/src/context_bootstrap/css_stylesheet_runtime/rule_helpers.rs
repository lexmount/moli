use super::*;
pub(crate) use crate::webidl::dom_string_property_value as cssom_dom_string_property_value;
use style::stylesheets::CssRuleTypes;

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

pub(crate) fn rule_nesting_for_parent<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    parent_rule: v8::Local<'s, v8::Object>,
) -> Option<(CssRuleTypes, Option<CssRuleType>)> {
    let mut containing = CssRuleTypes::default();
    let mut relative = None;
    let mut current = Some(parent_rule);
    while let Some(rule) = current {
        let rule_type = stylo_rule_type_for_css_rule_object(scope, rule)?;
        containing.insert(rule_type);
        let rule_type = if matches!(
            rule_type,
            CssRuleType::SupportsCondition
                | CssRuleType::Mixin
                | CssRuleType::Private
                | CssRuleType::ApplyBlock
                | CssRuleType::ContentsBlock
        ) {
            containing.insert(CssRuleType::Style);
            CssRuleType::Style
        } else {
            rule_type
        };
        // The innermost style rule or @scope determines relative selector parsing.
        if relative.is_none() && matches!(rule_type, CssRuleType::Style | CssRuleType::Scope) {
            relative = Some(rule_type);
        }
        current = get_private_object(scope, rule, CSS_RULE_PARENT_RULE_SLOT);
    }
    Some((containing, relative))
}

pub(crate) fn stylo_containing_rule_type_for_stylo_rule_type(
    rule_type: CssRuleType,
) -> Option<CssRuleType> {
    (rule_type != CssRuleType::Keyframes
        && css_rule_nested_rules_slot_for_stylo_rule_type(rule_type).is_some())
    .then_some(rule_type)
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

pub(crate) fn css_supports_condition_rule_name_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if let Some(Some(name)) = with_css_rule_native_binding(scope, instance.target(), |binding| {
        binding.supports_condition_name()
    }) {
        rv.set(v8_dynamic_string_value(scope, &name));
    }
}

pub(crate) fn css_supports_rule_matches_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let matches =
        with_css_rule_native_binding(scope, instance.target(), |binding| binding.supports_rule())
            .flatten()
            .is_some_and(|rule| {
                with_supports_lookup(
                    rule.condition.references_name(),
                    || {
                        let sheet = get_private_object(
                            scope,
                            instance.target(),
                            CSS_RULE_PARENT_STYLE_SHEET_SLOT,
                        )?;
                        media_list::stylesheet_document(scope, sheet)
                    },
                    |lookup| rule.matches(&lookup),
                )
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

// [PutForwards=cssText] observes overrides on both the rule and its declaration.
pub(crate) fn forward_rule_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) {
    let Some(style) = args
        .this()
        .get(scope, crate::util::v8str(scope, "style").into())
    else {
        return;
    };
    let Ok(style) = v8::Local::<v8::Object>::try_from(style) else {
        crate::util::throw_type_error(scope, "The style getter did not return an object.");
        return;
    };
    let _ = style.set(
        scope,
        crate::util::v8str(scope, "cssText").into(),
        args.get(0),
    );
}
