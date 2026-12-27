use crate::{
    css_style::canonical_style_property_name,
    detached_css_style::css_style_declaration_exposes_property_name, document_runtime::DomHandle,
};

use super::super::super::super::PageScriptHost;

pub(in crate::native_bridge::element::styles) fn style_property_exists(
    runtime: &PageScriptHost,
    handle: DomHandle,
    property: &str,
) -> bool {
    css_style_declaration_exposes_property_name(property)
        || runtime
            .element_inline_style_declaration_state(handle)
            .is_some_and(|state| {
                state
                    .block
                    .property_is_declared(&canonical_style_property_name(property))
            })
}
