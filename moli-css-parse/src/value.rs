//! Serialize unparsed CSS token streams for CSSOM and Typed OM.

use cssparser::{Parser, Token, TokenSerializationType};

/// Serialize unparsed CSS, removing comments but retaining token boundaries.
pub fn serialize_unparsed_tokens(source: &str) -> String {
    serialize_token_streams(&[source], false)
}

/// Join CSSOM substitution results without allowing adjacent tokens to fuse.
pub fn join_css_token_streams(streams: &[&str]) -> String {
    serialize_token_streams(streams, true)
}

fn serialize_token_streams(streams: &[&str], preserve_comments: bool) -> String {
    let mut output = String::new();
    let mut previous = TokenSerializationType::Nothing;
    for &stream in streams {
        let mut source = stream;
        let mut pending = stream;
        // Read one raw token at a time. A component-value parser would consume
        // nested blocks and could synthesize closing tokens across fragments.
        while !source.is_empty() {
            let mut parser = Parser::new(source);
            let Ok(token) = parser.next_including_whitespace_and_comments().cloned() else {
                break;
            };
            let consumed = parser.position().byte_index();
            if !matches!(token, Token::Comment(_)) {
                let next = token.serialization_type();
                if previous.needs_separator_when_before(next) {
                    output.push_str("/**/");
                }
                let end = pending.len() - source.len() + consumed;
                output.push_str(&pending[..end]);
                previous = next;
                pending = &source[consumed..];
            } else if !preserve_comments {
                pending = &source[consumed..];
            }
            source = &source[consumed..];
        }
        if preserve_comments {
            output.push_str(pending);
        }
    }
    output
}
