use super::*;

pub(in crate::native_bridge::element::styles) fn style_entries(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> Vec<StyleEntry> {
    runtime
        .element_inline_style_declaration_state(handle)
        .map_or_else(Vec::new, |state| {
            state
                .block
                .entries()
                .into_iter()
                .map(StyleEntry::from)
                .collect()
        })
}
