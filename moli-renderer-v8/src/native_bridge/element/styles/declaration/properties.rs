use crate::{
    css_style::canonical_style_property_name,
    detached_css_style::css_style_declaration_exposes_property_name, document_runtime::DomHandle,
};

use super::super::super::super::PageScriptHost;
use super::StyleMode;
use super::values::computed_style_default_value;

pub(in crate::native_bridge::element::styles) fn known_style_property(property: &str) -> bool {
    css_style_declaration_exposes_property_name(property)
}

pub(in crate::native_bridge::element::styles) fn style_property_exists(
    runtime: &PageScriptHost,
    handle: DomHandle,
    mode: StyleMode,
    property: &str,
) -> bool {
    known_style_property(property)
        || runtime
            .element_inline_style_declaration_state(handle)
            .is_some_and(|state| {
                state
                    .block
                    .property_is_declared(&canonical_style_property_name(property))
            })
        || (mode == StyleMode::Computed
            && !computed_style_default_value(runtime, handle, property).is_empty())
}
