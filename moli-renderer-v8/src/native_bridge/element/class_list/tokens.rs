use super::*;
use indexmap::IndexSet;

pub(super) fn class_list_tokens(
    runtime: &PageScriptHost,
    handle: DomHandle,
    kind: DomTokenListKind,
) -> Vec<String> {
    existing_tokens(runtime, handle, kind).unwrap_or_default()
}

pub(super) fn existing_tokens(
    runtime: &PageScriptHost,
    handle: DomHandle,
    kind: DomTokenListKind,
) -> Option<Vec<String>> {
    runtime
        .dom_host()
        .dom()
        .find_attribute(handle, token_list_attribute_name(kind))
        .map(|attr| {
            attr.value()
                .split_ascii_whitespace()
                .collect::<IndexSet<_>>()
                .into_iter()
                .map(str::to_owned)
                .collect()
        })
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
