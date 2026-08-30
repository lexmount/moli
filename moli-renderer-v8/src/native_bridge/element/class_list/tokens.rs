use super::*;
use indexmap::IndexSet;

pub(super) fn class_list_tokens(
    runtime: &PageScriptHost,
    handle: DomHandle,
    kind: DomTokenListKind,
) -> IndexSet<String> {
    existing_tokens(runtime, handle, kind).unwrap_or_default()
}

pub(super) fn attribute_tokens(
    runtime: &PageScriptHost,
    handle: DomHandle,
    kind: DomTokenListKind,
) -> Option<impl Iterator<Item = &str>> {
    runtime
        .dom_host()
        .dom()
        .find_attribute(handle, token_list_attribute_name(kind))
        .map(|attr| attr.value().split_ascii_whitespace())
}

pub(super) fn existing_tokens(
    runtime: &PageScriptHost,
    handle: DomHandle,
    kind: DomTokenListKind,
) -> Option<IndexSet<String>> {
    attribute_tokens(runtime, handle, kind).map(|tokens| tokens.map(str::to_owned).collect())
}

pub(super) fn set_class_list_tokens(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    kind: DomTokenListKind,
    tokens: &IndexSet<String>,
) {
    let mut value = String::new();
    for token in tokens {
        if !value.is_empty() {
            value.push(' ');
        }
        value.push_str(token);
    }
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
        DomTokenListKind::Sandbox => "sandbox",
        DomTokenListKind::Sizes => "sizes",
        DomTokenListKind::Controls => "controlslist",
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
    attribute_tokens(runtime, handle, kind)
        .into_iter()
        .flatten()
        .filter(move |&token| seen.insert(token))
}
