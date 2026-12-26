use super::*;
use style::{
    properties::CSSWideKeyword,
    values::computed::font::{FamilyName, FontFamilyNameSyntax},
};

pub(crate) fn normalize_insert_rule_index(index: u32, rules_len: u32) -> Option<u32> {
    (index <= rules_len).then_some(index)
}

pub(crate) fn parse_insert_rule_args<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    rules_len: u32,
) -> Option<CssStyleSheetInsertRuleArgs> {
    let parsed = webidl::parse_args::<CssStyleSheetInsertRuleArgs>(scope, args)?;
    let index = parsed.index;
    let Some(index) = normalize_insert_rule_index(index, rules_len) else {
        webidl::throw_index_size_error(scope);
        return None;
    };
    Some(CssStyleSheetInsertRuleArgs { index, ..parsed })
}

pub(crate) fn parse_grouping_rule_insert_rule_args<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    rules_len: u32,
) -> Option<CssGroupingRuleInsertRuleArgs> {
    let parsed = webidl::parse_args::<CssGroupingRuleInsertRuleArgs>(scope, args)?;
    let index = parsed.index;
    let Some(index) = normalize_insert_rule_index(index, rules_len) else {
        webidl::throw_index_size_error(scope);
        return None;
    };
    Some(CssGroupingRuleInsertRuleArgs { index, ..parsed })
}

pub(crate) fn stylo_parse_relative_rule_type(
    style_rule_context: StyleRuleSelectorContext,
) -> Option<CssRuleType> {
    match style_rule_context {
        StyleRuleSelectorContext::Nested => Some(CssRuleType::Style),
        StyleRuleSelectorContext::Scope => Some(CssRuleType::Scope),
        StyleRuleSelectorContext::TopLevel => None,
    }
}

pub(crate) fn css_style_rule_selector_context_for_parent_rule<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    parent_rule: Option<v8::Local<'s, v8::Object>>,
) -> StyleRuleSelectorContext {
    let mut current = parent_rule;
    while let Some(rule) = current {
        match css_rule_current_stylo_rule_type_from_object(scope, rule) {
            Some(CssRuleType::Style) => return StyleRuleSelectorContext::Nested,
            Some(CssRuleType::Scope) => return StyleRuleSelectorContext::Scope,
            _ => {}
        }
        current = get_private_value(scope, rule, CSS_RULE_PARENT_RULE_SLOT)
            .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok());
    }
    StyleRuleSelectorContext::TopLevel
}

pub(crate) fn font_feature_values_map_values_are_supported(slot: &str, values: &[u32]) -> bool {
    match slot {
        CSS_FONT_FEATURE_VALUES_RULE_ANNOTATION_SLOT
        | CSS_FONT_FEATURE_VALUES_RULE_ORNAMENTS_SLOT
        | CSS_FONT_FEATURE_VALUES_RULE_STYLISTIC_SLOT
        | CSS_FONT_FEATURE_VALUES_RULE_SWASH_SLOT => values.len() == 1,
        CSS_FONT_FEATURE_VALUES_RULE_CHARACTER_VARIANT_SLOT => (1..=2).contains(&values.len()),
        CSS_FONT_FEATURE_VALUES_RULE_STYLESET_SLOT => !values.is_empty(),
        _ => false,
    }
}

pub(crate) fn css_rule_css_text_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let css_text = css_rule_serialized_css_text(scope, instance.target());
    rv.set(v8_dynamic_string_value(scope, &css_text));
}

pub(crate) fn css_rule_css_text_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(css_text) = cssom_dom_string_property_value(scope, args.get(0), "CSSRule", "cssText")
    else {
        return;
    };
    let this = instance.target();
    if let Some(binding) = css_rule_isolated_binding(scope, this) {
        let _ = replace_isolated_css_rule_text(scope, this, binding, &css_text);
    } else if css_rule_native_rule_type(scope, this) == Some(CssRuleType::Keyframe) {
        apply_live_stylesheet_keyframe_rule_replacement_mutation(scope, this, &css_text);
    } else {
        apply_live_stylesheet_css_rule_replacement_mutation(scope, this, &css_text);
    }
    rv.set_undefined();
}

fn is_chromium_generic_font_family(value: &str) -> bool {
    // FontFamily::InferredTypeFor performs case-sensitive comparisons.
    matches!(
        value,
        "cursive" | "fantasy" | "monospace" | "sans-serif" | "serif" | "system-ui" | "math"
    )
}

fn cssom_font_feature_values_family_syntax(value: &str) -> FontFamilyNameSyntax {
    // Blink gates `revert-rule` through its runtime feature state here. Use
    // Stylo's enabled CSS-wide keyword set so Moli's enabled feature surface
    // makes the same decision, even when it differs from default Chromium.
    let requires_quotes = CSSWideKeyword::from_ident(value).is_ok()
        || value.eq_ignore_ascii_case("default")
        || is_chromium_generic_font_family(value)
        || !crate::css_style::is_unescaped_font_family_identifier(value);
    if requires_quotes {
        FontFamilyNameSyntax::Quoted
    } else {
        FontFamilyNameSyntax::Identifiers
    }
}

// CSSFontFeatureValuesRule classifies each raw comma-separated family
// independently, including any quotes or escapes supplied by the caller.
pub(crate) fn normalize_cssom_font_feature_values_families(value: &str) -> Vec<FamilyName> {
    value
        .split(',')
        .map(str::trim)
        .filter(|family| !family.is_empty())
        .map(|family| FamilyName {
            name: style::Atom::from(family),
            syntax: cssom_font_feature_values_family_syntax(family),
        })
        .collect()
}

pub(crate) fn css_page_rule_selector_text_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let selector = with_css_rule_native_binding(scope, instance.target(), |binding| {
        binding.page_selector_text()
    })
    .flatten()
    .unwrap_or_default();
    rv.set(v8_dynamic_string_value(scope, &selector));
}

pub(crate) fn css_page_rule_selector_text_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(selector) =
        cssom_dom_string_property_value(scope, args.get(0), "CSSPageRule", "selectorText")
    else {
        return;
    };
    apply_css_page_rule_selector_mutation(scope, instance.target(), &selector);
}

pub(crate) fn css_style_rule_selector_text_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let selector_text =
        css_style_rule_selector_text_from_live_stylesheet_rule(scope, instance.target())
            .unwrap_or_default();
    rv.set(v8_dynamic_string_value(scope, &selector_text));
}

pub(crate) fn css_style_rule_selector_text_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(selector) =
        cssom_dom_string_property_value(scope, args.get(0), "CSSStyleRule", "selectorText")
    else {
        return;
    };
    apply_css_style_rule_selector_mutation(scope, instance.target(), &selector);
    rv.set_undefined();
}
