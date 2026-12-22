use super::*;
use indexmap::IndexSet;

pub(super) fn class_list_tokens(
    runtime: &PageScriptHost,
    handle: DomHandle,
    kind: DomTokenListKind,
) -> Vec<String> {
    runtime
        .dom_host()
        .get_attribute(handle, token_list_attribute_name(kind))
        .map(|value| {
            value
                .split_ascii_whitespace()
                .map(str::to_owned)
                .collect::<IndexSet<_>>()
                .into_iter()
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn set_class_list_tokens(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    kind: DomTokenListKind,
    tokens: &[String],
) {
    let value = tokens.join(" ");
    set_reflected_attribute(
        scope,
        runtime_ptr,
        handle,
        token_list_attribute_name(kind),
        &value,
    );
}

pub(super) fn token_list_attribute_name(kind: DomTokenListKind) -> &'static str {
    match kind {
        DomTokenListKind::Class => "class",
        DomTokenListKind::Part => "part",
        DomTokenListKind::Rel => "rel",
        DomTokenListKind::HtmlFor => "for",
        DomTokenListKind::Sizes => "sizes",
    }
}

/// Read-only indexed operations need unique tokens in source order. Stop
/// scanning as soon as the requested position is reached.
pub(super) fn indexed_tokens(
    runtime: &PageScriptHost,
    handle: DomHandle,
    kind: DomTokenListKind,
) -> impl Iterator<Item = &str> {
    let mut seen = std::collections::HashSet::new();
    runtime
        .dom_host()
        .dom()
        .find_attribute(handle, token_list_attribute_name(kind))
        .into_iter()
        .flat_map(|attribute| attribute.value().split_ascii_whitespace())
        .filter(move |&token| seen.insert(token))
}
