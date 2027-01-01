//! Only exact, semicolon-terminated text references. Leave ambiguous
//! ampersands, attribute state and parse-error recovery to html5ever.

use markup5ever::data::NAMED_ENTITIES;

// Includes the semicolon in CounterClockwiseContourIntegral;. Longer input
// (e.g. a long run of leading zeroes) uses the ordinary tokenizer.
const MAX_REFERENCE_BYTES: usize = 32;

fn numeric(raw: &str) -> Option<char> {
    let (digits, radix) = match raw.strip_prefix(['x', 'X']) {
        Some(hex) => (hex, 16),
        None => (raw, 10),
    };
    // from_str_radix would otherwise also accept a leading plus.
    if !digits.as_bytes().first()?.is_ascii_hexdigit() {
        return None;
    }
    let value = u32::from_str_radix(digits, radix).ok()?;
    let ch = char::from_u32(value)?;
    // html5ever's finish_numeric reports parse errors for controls and
    // noncharacters and remaps some C1 values. Surrogates and values above
    // U+10FFFF have already been rejected by from_u32.
    if ch.is_control() || (0xfdd0..=0xfdef).contains(&value) || value & 0xfffe == 0xfffe {
        return None;
    }
    Some(ch)
}

fn reference(name: &str) -> Option<(char, Option<char>)> {
    if let Some(number) = name.strip_prefix('#') {
        return Some((numeric(number.strip_suffix(';')?)?, None));
    }
    // Use the tokenizer's own case-sensitive table including the terminator.
    // A zero first code point denotes an incomplete prefix in this table.
    let &(first, second) = NAMED_ENTITIES.get(name)?;
    let first = char::from_u32(first).filter(|&c| c != '\0')?;
    let second = if second == 0 {
        None
    } else {
        Some(char::from_u32(second)?)
    };
    Some((first, second))
}

// Visit literal spans and decoded scalars, returning the unescaped suffix.
// A matched ASCII semicolon is always a UTF-8 boundary. Never truncate a
// string at the lookahead limit, which can fall within a multibyte scalar.
fn scan(mut text: &str, mut emit: impl FnMut(&str, char, Option<char>)) -> Option<&str> {
    while let Some((prefix, after)) = text.split_once('&') {
        let end = after
            .bytes()
            .take(MAX_REFERENCE_BYTES)
            .position(|b| b == b';')?;
        let (name, tail) = after.split_at(end + 1);
        let (first, second) = reference(name)?;
        emit(prefix, first, second);
        text = tail;
    }
    Some(text)
}

pub(super) fn valid(text: &str) -> bool {
    scan(text, |_, _, _| {}).is_some()
}

pub(super) fn decode<'a>(text: &'a str, scratch: &'a mut String) -> &'a str {
    scratch.clear();
    let tail = scan(text, |prefix, first, second| {
        scratch.push_str(prefix);
        scratch.push(first);
        if let Some(ch) = second {
            scratch.push(ch);
        }
    })
    .expect("preflighted text references");
    if scratch.is_empty() {
        return text;
    }
    scratch.push_str(tail);
    scratch
}
