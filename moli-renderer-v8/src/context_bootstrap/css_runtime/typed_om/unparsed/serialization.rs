use super::*;
use cssparser::serialize_identifier;

struct Frame<'s> {
    owner: v8::Local<'s, v8::Object>,
    values: v8::Local<'s, v8::Array>,
    index: u32,
    close_fallback: bool,
}

pub(in super::super) fn serialize<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<String> {
    let mut stack = vec![Frame {
        owner: object,
        values: segments(scope, object)?,
        index: 0,
        close_fallback: false,
    }];
    let mut active: Option<v8::Local<'s, v8::Set>> = None;
    let mut text = String::new();
    // Use an explicit stack: author-created fallback graphs can be deep or
    // cyclic, while sharing a fallback in separate branches remains valid.
    while let Some(frame) = stack.last_mut() {
        if text.len() > v8::String::MAX_LENGTH {
            crate::util::throw_range_error(scope, "CSS unparsed value is too large");
            return None;
        }
        if frame.index == frame.values.length() {
            if let Some(ancestors) = active {
                ancestors.delete(scope, frame.owner.into())?;
            }
            if frame.close_fallback {
                text.push(')');
            }
            stack.pop();
            continue;
        }
        if frame.index != 0 {
            text.push_str("/**/");
        }
        let value = frame.values.get_index(scope, frame.index)?;
        frame.index += 1;
        if let Ok(string) = v8::Local::<v8::String>::try_from(value) {
            let fragment = string.to_rust_string_lossy(scope);
            if fragment.len() > v8::String::MAX_LENGTH.saturating_sub(text.len()) {
                crate::util::throw_range_error(scope, "CSS unparsed value is too large");
                return None;
            }
            text.push_str(&fragment);
            continue;
        }
        let reference = v8::Local::<v8::Object>::try_from(value).ok()?;
        let variable = get_private_value(scope, reference, VARIABLE_SLOT)?
            .to_string(scope)?
            .to_rust_string_lossy(scope);
        text.push_str("var(");
        serialize_identifier(&variable, &mut text).ok()?;
        let fallback = get_private_value(scope, reference, FALLBACK_SLOT)?;
        if fallback.is_null() {
            text.push(')');
            continue;
        }
        let fallback = v8::Local::<v8::Object>::try_from(fallback).ok()?;
        let ancestors = match active {
            Some(set) => set,
            None => {
                let set = v8::Set::new(scope);
                set.add(scope, object.into())?;
                active = Some(set);
                set
            }
        };
        if ancestors.has(scope, fallback.into())? {
            return Some(String::new());
        }
        ancestors.add(scope, fallback.into())?;
        text.push(',');
        stack.push(Frame {
            owner: fallback,
            values: segments(scope, fallback)?,
            index: 0,
            close_fallback: true,
        });
    }
    Some(without_comments(&text, true))
}

// Reification exposes the concatenated string segments. Serializing an
// author-created CSSUnparsedValue must also preserve CSS token boundaries.
pub(super) fn without_comments(mut source: &str, separate: bool) -> String {
    use cssparser::{Parser, Token, TokenSerializationType};
    let mut output = String::with_capacity(source.len());
    let mut previous = TokenSerializationType::Nothing;
    // Include nested tokens and preserve their original spelling.
    while !source.is_empty() {
        let mut parser = Parser::new(source);
        let Ok(token) = parser.next_including_whitespace_and_comments() else {
            break;
        };
        let next = (!matches!(token, Token::Comment(_))).then(|| token.serialization_type());
        let (raw, rest) = source.split_at(parser.position().byte_index());
        source = rest;
        if let Some(next) = next {
            if separate && previous.needs_separator_when_before(next) {
                output.push_str("/**/");
            }
            output.push_str(raw);
            previous = next;
        }
    }
    output
}
