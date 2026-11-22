use super::*;
use indexmap::IndexSet;

// Well-formed strings use the DOM's UTF-8 storage. When a content attribute
// contains unpaired surrogates, its original UTF-16 units are authoritative.
#[derive(Clone, Copy, Eq, PartialEq, Hash)]
pub(super) enum Token<'a> {
    Text(&'a str),
    Units(&'a [u16]),
}

impl Token<'_> {
    pub(super) fn to_v8<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Option<v8::Local<'s, v8::String>> {
        match self {
            Self::Text(text) => crate::util::v8_string(scope, text),
            Self::Units(units) => v8_string_from_utf16_units(scope, units),
        }
    }

    pub(super) fn matches(self, other: &[u16]) -> bool {
        match self {
            Self::Text(text) => text.encode_utf16().eq(other.iter().copied()),
            Self::Units(units) => units == other,
        }
    }

    fn to_units(self) -> Vec<u16> {
        match self {
            Self::Text(text) => text.encode_utf16().collect(),
            Self::Units(units) => units.to_vec(),
        }
    }
}

pub(super) fn attribute_tokens(
    runtime: &PageScriptHost,
    handle: DomHandle,
    kind: DomTokenListKind,
) -> Option<impl Iterator<Item = Token<'_>>> {
    let element = runtime.dom_host().node(handle)?.as_element()?;
    let name = token_list_attribute_name(kind);
    let attr = element.find_attribute(name)?;
    let units = element.attribute_ns_utf16_units("", name);
    let text = if units.is_some() { "" } else { attr.value() };
    Some(
        text.split_ascii_whitespace().map(Token::Text).chain(
            units
                .unwrap_or_default()
                .split(|unit| matches!(*unit, 0x09 | 0x0a | 0x0c | 0x0d | 0x20))
                .filter(|token| !token.is_empty())
                .map(Token::Units),
        ),
    )
}

pub(super) fn class_list_tokens(
    runtime: &PageScriptHost,
    handle: DomHandle,
    kind: DomTokenListKind,
) -> IndexSet<Vec<u16>> {
    existing_tokens(runtime, handle, kind).unwrap_or_default()
}

pub(super) fn existing_tokens(
    runtime: &PageScriptHost,
    handle: DomHandle,
    kind: DomTokenListKind,
) -> Option<IndexSet<Vec<u16>>> {
    Some(
        attribute_tokens(runtime, handle, kind)?
            .map(Token::to_units)
            .collect(),
    )
}

pub(super) fn set_class_list_tokens(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    kind: DomTokenListKind,
    tokens: &IndexSet<Vec<u16>>,
) {
    let mut value = Vec::new();
    for token in tokens {
        if !value.is_empty() {
            value.push(u16::from(b' '));
        }
        value.extend_from_slice(token);
    }
    super::super::reflection::set_reflected_attribute_utf16(
        scope,
        runtime_ptr,
        handle,
        token_list_attribute_name(kind),
        value,
    );
}

pub(super) fn token_list_attribute_name(kind: DomTokenListKind) -> &'static str {
    match kind {
        DomTokenListKind::Blocking => "blocking",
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
) -> impl Iterator<Item = Token<'_>> {
    let mut seen = std::collections::HashSet::new();
    attribute_tokens(runtime, handle, kind)
        .into_iter()
        .flatten()
        .filter(move |&token| seen.insert(token))
}
