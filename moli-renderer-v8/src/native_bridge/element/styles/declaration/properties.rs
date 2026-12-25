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
