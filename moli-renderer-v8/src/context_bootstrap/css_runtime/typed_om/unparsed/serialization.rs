use super::*;
use cssparser::serialize_identifier;
use style::moli_declaration_block::TypedInput;

struct Frame<'s> {
    owner: v8::Local<'s, v8::Object>,
    values: v8::Local<'s, v8::Array>,
    index: u32,
    close_fallback: bool,
}

pub(in super::super) fn snapshot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<TypedInput> {
    read(
        scope,
        object,
        TypedInput::Unparsed,
        TypedInput::VariableReference,
        |scope| {
            throw_type_error(scope, "Cyclic CSSUnparsedValue");
            None
        },
    )
}

pub(in super::super) fn serialize<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<String> {
    read(
        scope,
        object,
        std::convert::identity,
        |name| {
            let mut css = String::new();
            start_variable(&mut css, &name);
            css.push(')');
            css
        },
        |_| Some(String::new()),
    )
}

fn start_variable(text: &mut String, name: &str) {
    text.reserve("var()".len() + name.len());
    text.push_str("var(");
    serialize_identifier(name, text).expect("writing to a String cannot fail");
}

// One walk for both consumers. Only a whole, fallback-free reference
// has no adjoining author tokens and can be delivered as a decoded name.
fn read<'s, T>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    from_text: fn(String) -> T,
    from_variable: fn(String) -> T,
    on_cycle: fn(&mut v8::PinScope<'s, '_>) -> Option<T>,
) -> Option<T> {
    let mut stack = smallvec::SmallVec::<[Frame<'s>; 2]>::new();
    stack.push(Frame {
        owner: object,
        values: segments(scope, object)?,
        index: 0,
        close_fallback: false,
    });
    let mut active: Option<v8::Local<'s, v8::Set>> = None;
    let mut text = String::new();
    // Use an explicit stack: author-created fallback graphs can be deep or
    // cyclic, while sharing a fallback in separate branches remains valid.
    while let Some(frame) = stack.last_mut() {
        if text.len() > v8::String::MAX_LENGTH {
            crate::util::throw_range_error(scope, "CSS unparsed value is too large");
            return None;
        }
        let len = frame.values.length();
        if frame.index == len {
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
            if text.is_empty() {
                text = fragment;
            } else {
                text.push_str(&fragment);
            }
            continue;
        }
        let reference = v8::Local::<v8::Object>::try_from(value).ok()?;
        let variable = get_private_value(scope, reference, VARIABLE_SLOT)?;
        let variable = v8::Local::<v8::String>::try_from(variable)
            .ok()?
            .to_rust_string_lossy(scope);
        let fallback = get_private_value(scope, reference, FALLBACK_SLOT)?;
        // Check only the root. Escaping a control byte can take four bytes.
        // For oversized names the normal writer enforces the exact limit.
        if len == 1
            && !frame.close_fallback
            && fallback.is_null()
            && variable.len() <= (v8::String::MAX_LENGTH - "var()".len()) / 4
        {
            return Some(from_variable(variable));
        }
        start_variable(&mut text, &variable);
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
            // Stringification yields the empty string. A style map write must
            // reject the cycle before it is mistaken for an empty declaration.
            return on_cycle(scope);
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
    // A separator can make the serialized result longer than its input.
    let text = without_comments(text, true);
    if text.len() > v8::String::MAX_LENGTH {
        crate::util::throw_range_error(scope, "CSS unparsed value is too large");
        return None;
    }
    Some(from_text(text))
}

// Leave untouched runs in the original string. Serialized and computed
// values keep separators introduced by substitution, unlike parsed values.
pub(super) fn without_comments(source: String, separate: bool) -> String {
    use cssparser::{Parser, Token, TokenSerializationType};
    let mut output = String::new();
    let mut previous = TokenSerializationType::Nothing;
    let mut copied = 0;
    let mut offset = 0;
    // Visit nested tokens too. Copy entire runs of unchanged source at once.
    while offset < source.len() {
        let mut parser = Parser::new(&source[offset..]);
        let Ok(token) = parser.next_including_whitespace_and_comments() else {
            break;
        };
        let start = offset;
        let comment = matches!(token, Token::Comment(_));
        let next = token.serialization_type();
        let numeric = matches!(
            token,
            Token::Number { .. } | Token::Percentage { .. } | Token::Dimension { .. }
        )
        .then(|| token.clone());
        offset += parser.position().byte_index();
        let insert = !comment && separate && previous.needs_separator_when_before(next);
        if !comment {
            previous = next;
            if !insert && numeric.is_none() {
                continue;
            }
        }
        if copied == 0 {
            output.reserve(source.len());
        }
        output.push_str(&source[copied..start]);
        if insert {
            output.push_str("/**/");
        }
        if let Some(token) = numeric {
            moli_css_parse::serialize_css_token(&token, &source[start..offset], &mut output)
                .expect("writing to a string");
            copied = offset;
        } else {
            copied = if comment { offset } else { start };
        }
    }
    if copied == 0 {
        return source;
    }
    output.push_str(&source[copied..]);
    output
}
