use cssparser::{Parser, Token, TokenSerializationType};
use style::typed_om::{UnparsedSegment, UnparsedValue, VariableReferenceValue};

struct Frame {
    variable: Option<String>,
    parts: UnparsedValue,
    text: String,
    previous: TokenSerializationType,
    blocks: usize,
}

impl Frame {
    fn new(variable: Option<String>) -> Self {
        Self {
            variable,
            parts: UnparsedValue::new(),
            text: String::new(),
            previous: TokenSerializationType::Nothing,
            blocks: 0,
        }
    }

    fn flush(&mut self) {
        if !self.text.is_empty() {
            self.parts
                .push(UnparsedSegment::String(std::mem::take(&mut self.text)));
        }
        self.previous = TokenSerializationType::Nothing;
    }
}

// Consume raw tokens without cssparser's component parser skipping nested
// blocks; the input has already passed Stylo's declaration-value validation.
fn next<'a>(source: &mut &'a str) -> Option<(Token<'a>, &'a str)> {
    let mut parser = Parser::new(source);
    let token = parser
        .next_including_whitespace_and_comments()
        .ok()?
        .clone();
    let (consumed, remaining) = source.split_at(parser.position().byte_index());
    *source = remaining;
    Some((token, consumed))
}

fn next_non_whitespace<'a>(source: &mut &'a str) -> Option<Token<'a>> {
    loop {
        let (token, _) = next(source)?;
        if !matches!(token, Token::WhiteSpace(_) | Token::Comment(_)) {
            return Some(token);
        }
    }
}

fn take_variable_reference(source: &mut &str) -> Option<(String, bool)> {
    let mut arguments = *source;
    let Token::Ident(name) = next_non_whitespace(&mut arguments)? else {
        return None;
    };
    style::custom_properties::parse_name(&name).ok()?;
    let has_fallback = match next_non_whitespace(&mut arguments)? {
        Token::CloseParenthesis => false,
        Token::Comma => true,
        _ => return None,
    };
    *source = arguments;
    Some((name.to_string(), has_fallback))
}

pub(super) fn reify(mut source: &str) -> Option<UnparsedValue> {
    let mut stack = vec![Frame::new(None)];
    while let Some((token, consumed)) = next(&mut source) {
        let frame = stack.last_mut()?;
        // A variable reference object can represent a literal custom property name.
        // Keep other first arguments in an unparsed function's token stream.
        if matches!(&token, Token::Function(name) if name.eq_ignore_ascii_case("var"))
            && let Some((variable, has_fallback)) = take_variable_reference(&mut source)
        {
            frame.flush();
            if has_fallback {
                stack.push(Frame::new(Some(variable)));
            } else {
                frame
                    .parts
                    .push(UnparsedSegment::VariableReference(VariableReferenceValue {
                        variable,
                        fallback: UnparsedValue::new(),
                        has_fallback: false,
                    }));
            }
            continue;
        }
        if matches!(token, Token::CloseParenthesis) && frame.blocks == 0 && frame.variable.is_some()
        {
            let mut completed = stack.pop()?;
            completed.flush();
            stack
                .last_mut()?
                .parts
                .push(UnparsedSegment::VariableReference(VariableReferenceValue {
                    variable: completed.variable?,
                    fallback: completed.parts,
                    has_fallback: true,
                }));
            continue;
        }
        match token {
            Token::Comment(_) => continue,
            Token::Function(_)
            | Token::ParenthesisBlock
            | Token::SquareBracketBlock
            | Token::CurlyBracketBlock => frame.blocks += 1,
            Token::CloseParenthesis | Token::CloseSquareBracket | Token::CloseCurlyBracket => {
                frame.blocks = frame.blocks.checked_sub(1)?
            }
            _ => {}
        }
        let kind = token.serialization_type();
        if frame.previous.needs_separator_when_before(kind) {
            frame.text.push_str("/**/");
        }
        crate::serialize_css_token(&token, consumed, &mut frame.text).ok()?;
        frame.previous = kind;
    }
    if stack.len() != 1 {
        return None;
    }
    let mut result = stack.pop()?;
    result.flush();
    Some(result.parts)
}
