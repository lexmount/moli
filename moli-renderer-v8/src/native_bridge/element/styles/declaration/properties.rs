use crate::{
    css_style::canonical_style_property_name,
    detached_css_style::css_style_declaration_exposes_property_name, document_runtime::DomHandle,
};

use super::super::super::super::PageScriptHost;
use super::values::computed_style_default_value;
use super::{StyleMode, style_entries};

pub(in crate::native_bridge::element::styles) fn known_style_property(property: &str) -> bool {
    css_style_declaration_exposes_property_name(property)
}

pub(in crate::native_bridge::element::styles) fn all_shorthand_applies_to(property: &str) -> bool {
    !property.starts_with("--")
        && !matches!(property, "all" | "direction" | "unicode-bidi")
        && known_style_property(property)
}

pub(in crate::native_bridge::element::styles) use crate::css_style::css_wide_keyword;

pub(in crate::native_bridge::element::styles) fn font_variant_longhands() -> &'static [&'static str]
{
    &[
        "font-variant-ligatures",
        "font-variant-caps",
        "font-variant-alternates",
        "font-variant-numeric",
        "font-variant-east-asian",
        "font-variant-position",
        "font-variant-emoji",
    ]
}

pub(in crate::native_bridge::element::styles) fn serialize_font_variant_longhands(
    values: &[String],
) -> Option<String> {
    if values.len() != font_variant_longhands().len() {
        return None;
    }
    if values.iter().any(|value| css_wide_keyword(value).is_some()) {
        let first = values.first()?;
        return values
            .iter()
            .all(|value| value == first)
            .then(|| first.clone());
    }
    let non_normal = values
        .iter()
        .filter(|value| !value.eq_ignore_ascii_case("normal"))
        .collect::<Vec<_>>();
    if non_normal.is_empty() {
        return Some("normal".to_owned());
    }
    if values[0].eq_ignore_ascii_case("none") {
        return (non_normal.len() == 1).then(|| "none".to_owned());
    }
    Some(
        non_normal
            .into_iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(" "),
    )
}

pub(in crate::native_bridge::element::styles) fn transition_shorthand_longhands()
-> &'static [&'static str] {
    &[
        "transition-property",
        "transition-duration",
        "transition-timing-function",
        "transition-delay",
        "transition-behavior",
    ]
}

fn inline_style_has_property(runtime: &PageScriptHost, handle: DomHandle, property: &str) -> bool {
    let property = canonical_style_property_name(property);
    style_entries(runtime, handle)
        .iter()
        .any(|entry| entry.name == property)
}

pub(in crate::native_bridge::element::styles) fn style_property_exists(
    runtime: &PageScriptHost,
    handle: DomHandle,
    mode: StyleMode,
    property: &str,
) -> bool {
    known_style_property(property)
        || inline_style_has_property(runtime, handle, property)
        || (mode == StyleMode::Computed
            && !computed_style_default_value(runtime, handle, property).is_empty())
}
