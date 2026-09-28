use super::cssom_mutation::{commit_inline_style_declaration, parse_inline_css_text_with_base};
use super::inline_state::{
    inline_style_declaration_state_from_entries,
    inline_style_declaration_state_from_serialized_entries,
};
use super::*;

pub(in crate::native_bridge::element::styles) fn style_entries(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> Vec<StyleEntry> {
    if runtime.element_inline_style_csp_state(handle)
        == crate::style_engine::InlineStyleCspState::BlockedAttribute
    {
        return Vec::new();
    }
    if let Some(state) = runtime.element_inline_style_declaration_state(handle) {
        return state.entries();
    }
    parse_inline_css_text_with_base(&style_string(runtime, handle), None)
}

pub(super) fn style_entries_with_base(
    runtime: &PageScriptHost,
    handle: DomHandle,
    base_url: Option<&url::Url>,
) -> Vec<StyleEntry> {
    if runtime.element_inline_style_csp_state(handle)
        == crate::style_engine::InlineStyleCspState::BlockedAttribute
    {
        return Vec::new();
    }
    if let Some(state) = runtime.element_inline_style_declaration_state(handle) {
        return state.entries();
    }
    parse_inline_css_text_with_base(&style_string(runtime, handle), base_url)
}

pub(in crate::native_bridge::element::styles) fn style_entries_for_style_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> StyleObjectEntries {
    let base_url = get_private_value(scope, style, STYLE_DECLARATION_BASE_URL_SLOT)
        .and_then(|value| v8::Local::<v8::String>::try_from(value).ok())
        .and_then(|value| url::Url::parse(&value.to_rust_string_lossy(scope)).ok());
    let entries = style_entries_with_base(runtime, handle, base_url.as_ref());
    StyleObjectEntries { entries, base_url }
}

pub(in crate::native_bridge::element::styles) fn set_style_entries_with_inline_base_url(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    entries: &[StyleEntry],
    inline_base_url: Option<&url::Url>,
    property: &str,
) {
    let state = inline_style_declaration_state_from_entries(entries);
    let (css_text, override_text) = state.css_text_and_style_resolution_override();
    let mut state =
        inline_style_declaration_state_from_serialized_entries(state, &css_text, inline_base_url);
    if let Some(previous) = unsafe { &*runtime_ptr }.element_inline_style_declaration_state(handle)
    {
        state
            .block
            .retain_unaffected_typed_numeric_values(&previous.block, property);
    }
    commit_inline_style_declaration(
        scope,
        runtime_ptr,
        handle,
        state,
        Some(&css_text),
        override_text,
        inline_base_url,
    );
}

pub(in crate::native_bridge::element::styles) fn set_style_entries_if_changed_with_inline_base_url(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    entries: &[StyleEntry],
    inline_base_url: Option<&url::Url>,
    property: &str,
    typed_values: Option<moli_css_parse::CssDeclaredNumericValues>,
) -> bool {
    let state = inline_style_declaration_state_from_entries(entries);
    let (css_text, override_text) = state.css_text_and_style_resolution_override();
    let attribute_changed = style_string(unsafe { &*runtime_ptr }, handle) != css_text;
    let mut state =
        inline_style_declaration_state_from_serialized_entries(state, &css_text, inline_base_url);
    if let Some(previous) = unsafe { &*runtime_ptr }.element_inline_style_declaration_state(handle)
    {
        state
            .block
            .retain_unaffected_typed_numeric_values(&previous.block, property);
    }
    if let Some(typed_values) = typed_values {
        state
            .block
            .retain_typed_numeric_values(property, typed_values);
    }
    commit_inline_style_declaration(
        scope,
        runtime_ptr,
        handle,
        state,
        attribute_changed.then_some(css_text.as_str()),
        override_text,
        inline_base_url.filter(|_| attribute_changed),
    );
    attribute_changed
}
