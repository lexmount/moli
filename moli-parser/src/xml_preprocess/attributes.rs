//! Attribute declarations in the internal XML subset. Defaults enter the
//! start tag before namespace processing, including defaulted xmlns bindings.

use std::collections::{HashMap, HashSet};

use xmlparser::{Reference, Stream, Token, Tokenizer, XmlCharExt};

use super::{EntityResolver, escape_attribute_quote, literal, stream::Context};

#[derive(Default)]
pub(super) struct AttributeLists {
    elements: HashMap<String, ElementAttributes>,
    context: Context,
    tag: String,
}

#[derive(Default)]
struct ElementAttributes {
    // #IMPLIED and #REQUIRED also bind the name and normalization rule.
    tokenized: HashMap<String, bool>,
    defaults: Vec<(String, String)>,
}

impl AttributeLists {
    pub(super) fn is_empty(&self) -> bool {
        self.elements.is_empty()
    }

    pub(super) fn declare(
        &mut self,
        element: &str,
        input: &mut Stream<'_>,
        resolver: &mut EntityResolver,
    ) -> Option<()> {
        let attributes = self.elements.entry(element.to_owned()).or_default();
        while input.starts_with_space() {
            input.skip_spaces();
            if input.starts_with(b">") {
                break;
            }
            let name = input.consume_name().ok()?.as_str();
            input.consume_spaces().ok()?;
            let tokenized = attribute_type(input)?;
            input.consume_spaces().ok()?;
            let value = if input.starts_with(b"#REQUIRED") {
                input.advance(9);
                None
            } else if input.starts_with(b"#IMPLIED") {
                input.advance(8);
                None
            } else {
                if input.starts_with(b"#FIXED") {
                    input.advance(6);
                    input.consume_spaces().ok()?;
                }
                let raw = literal(input)?;
                let expanded = resolver.expand_entity_value(raw, &mut Vec::new())?;
                let value = normalize(&expanded, tokenized)?;
                let escaped = escape_attribute_quote(&value, Some(b'"'));
                resolver.reserve_cached(escaped.len())?;
                Some(format!(" {name}=\"{escaped}\""))
            };
            if !attributes.tokenized.contains_key(name) {
                attributes.tokenized.insert(name.to_owned(), tokenized);
                if let Some(value) = value {
                    attributes.defaults.push((name.to_owned(), value));
                }
            }
        }
        Some(())
    }

    // Only a start tag can need rewriting. Defer its emission until we
    // know which attributes were explicitly supplied, even across feeds.
    pub(super) fn feed(
        &mut self,
        input: &str,
        resolver: &mut EntityResolver,
        mut emit: impl FnMut(&str),
    ) {
        use Context::*;
        if matches!(self.context, Failed) {
            return;
        }
        let mut start = 0;
        let mut output = String::new();
        for (index, ch) in input.char_indices() {
            let before = self.context;
            self.context = before.advance(ch);
            match (before, self.context) {
                (Text, Open) => {
                    output.push_str(&input[start..index]);
                    start = index;
                }
                (Open, EndTag | Bang | Instruction(_)) if !self.tag.is_empty() => {
                    output.push_str(&self.tag);
                    self.tag.clear();
                }
                (StartTag | EmptyTag, Text) => {
                    self.tag.push_str(&input[start..=index]);
                    if self.write_tag(resolver, &mut output).is_none() {
                        self.context = Failed;
                        emit(&output);
                        return;
                    }
                    self.tag.clear();
                    start = index + 1;
                }
                _ => {}
            }
        }
        if matches!(self.context, Open | StartTag | Attribute(_) | EmptyTag) {
            self.tag.push_str(&input[start..]);
        } else {
            output.push_str(&input[start..]);
        }
        emit(&output);
    }

    fn write_tag(&self, resolver: &mut EntityResolver, output: &mut String) -> Option<()> {
        let tag = &self.tag;
        let mut tokens = Tokenizer::from_fragment(tag, 0..tag.len());
        let Token::ElementStart { span, .. } = tokens.next()?.ok()? else {
            return None;
        };
        let Some(attributes) = self.elements.get(&tag[1..span.end()]) else {
            output.push_str(tag);
            return Some(());
        };
        let mut supplied = HashSet::new();
        let mut start = 0;
        for token in tokens {
            match token.ok()? {
                Token::Attribute {
                    span, local, value, ..
                } => {
                    let name = &tag[span.start()..local.end()];
                    if let Some(&tokenized) = attributes.tokenized.get(name) {
                        supplied.insert(name);
                        output.push_str(&tag[start..value.start()]);
                        output.push_str(&normalize(value.as_str(), tokenized)?);
                        start = value.end();
                    }
                }
                Token::ElementEnd { span, .. } => {
                    output.push_str(&tag[start..span.start()]);
                    for (name, default) in &attributes.defaults {
                        if !supplied.contains(name.as_str()) {
                            resolver.charge(default.len())?;
                            output.push_str(default);
                        }
                    }
                    output.push_str(&tag[span.start()..]);
                    return Some(());
                }
                _ => return None,
            }
        }
        None
    }

    pub(super) fn error(&self) -> Option<&'static str> {
        if matches!(self.context, Context::Failed) {
            Some("Could not apply XML attribute declarations")
        } else if !self.tag.is_empty() {
            Some("Unterminated XML start tag")
        } else {
            None
        }
    }
}

// XML 1.0 §3.3.1. Enumeration alternatives are Nmtokens, whereas a
// NOTATION list requires Names. Validity constraints need no validation here.
fn attribute_type(input: &mut Stream<'_>) -> Option<bool> {
    let notation = if input.starts_with(b"(") {
        false
    } else {
        match input.consume_name().ok()?.as_str() {
            "CDATA" => return Some(false),
            "ID" | "IDREF" | "IDREFS" | "ENTITY" | "ENTITIES" | "NMTOKEN" | "NMTOKENS" => {
                return Some(true);
            }
            "NOTATION" => {
                input.consume_spaces().ok()?;
                true
            }
            _ => return None,
        }
    };
    input.consume_byte(b'(').ok()?;
    loop {
        input.skip_spaces();
        if notation {
            input.skip_name().ok()?;
        } else if input.consume_chars(|_, c| c.is_xml_name()).ok()?.is_empty() {
            return None;
        }
        input.skip_spaces();
        if input.try_consume_byte(b')') {
            return Some(true);
        }
        input.consume_byte(b'|').ok()?;
    }
}

// XML 1.0 §3.3.3. Keep references encoded for xml5ever. Only a reference
// to U+0020 participates in the second space-collapsing step.
fn normalize(raw: &str, tokenized: bool) -> Option<String> {
    let mut input = Stream::from(raw);
    let mut output = String::with_capacity(raw.len());
    let mut space = false;
    while !input.at_end() {
        let start = input.pos();
        let is_space = match input.curr_byte().ok()? {
            b'<' => return None,
            b'&' => match input.consume_reference().ok()? {
                Reference::Char(c) => c == ' ',
                Reference::Entity(_) => return None,
            },
            b' ' | b'\t' | b'\r' | b'\n' => {
                if input.starts_with(b"\r\n") {
                    input.advance(2);
                } else {
                    input.advance(1);
                }
                true
            }
            _ => {
                input
                    .skip_chars(|_, c| !matches!(c, '<' | '&' | ' ' | '\t' | '\r' | '\n'))
                    .ok()?;
                false
            }
        };
        if is_space && tokenized {
            space = !output.is_empty();
        } else {
            if space || is_space {
                output.push(' ');
                space = false;
            }
            if !is_space {
                output.push_str(&raw[start..input.pos()]);
            }
        }
    }
    Some(output)
}
