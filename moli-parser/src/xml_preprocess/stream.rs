use std::collections::HashMap;

use xmlparser::XmlCharExt;

use super::EntityResolver;

/// Track where references are permitted without retaining entire tags, text
/// nodes or CDATA sections. xml5ever still parses the expanded input, including
/// any markup in an entity's replacement text.
pub(super) struct EntityStream {
    resolver: EntityResolver,
    context: Context,
    depth: usize,
    reference: String,
    longest_name: usize,
}

#[derive(Clone, Copy)]
enum Context {
    Text,
    Open,
    StartTag,
    Attribute(char),
    EmptyTag,
    EndTag,
    Bang,
    Comment(u8),
    Cdata(u8),
    Instruction(bool),
    Failed,
}

impl EntityStream {
    pub(super) fn new(declarations: HashMap<String, String>) -> Self {
        let longest_name = declarations
            .keys()
            .map(String::len)
            .max()
            .unwrap_or_default();
        Self {
            resolver: EntityResolver::new(declarations),
            context: Context::Text,
            depth: 0,
            reference: String::new(),
            longest_name,
        }
    }

    pub(super) fn feed(&mut self, input: &str, mut emit: impl FnMut(&str)) {
        use Context::*;

        if matches!(self.context, Failed) {
            return;
        }
        let mut output = String::new();
        let mut start = 0;
        for (index, ch) in input.char_indices() {
            if !self.reference.is_empty() {
                if ch == ';' {
                    if self.complete_reference(&mut output).is_none() {
                        self.context = Failed;
                        emit(&output);
                        return;
                    }
                    self.reference.clear();
                    start = index + 1;
                    continue;
                }
                // The buffer includes the leading '&'. Once a name cannot
                // match any declaration, let xml5ever consume it as usual.
                if ch.is_xml_name() && self.reference.len() <= self.longest_name {
                    self.reference.push(ch);
                    continue;
                }
                output.push_str(&self.reference);
                self.reference.clear();
                start = index;
            }
            if ch == '&'
                && (matches!(self.context, Attribute(_))
                    || (matches!(self.context, Text) && self.depth != 0))
            {
                output.push_str(&input[start..index]);
                self.reference.push('&');
            } else {
                self.advance(ch);
            }
        }
        if self.reference.is_empty() {
            if output.is_empty() {
                emit(&input[start..]);
                return;
            }
            output.push_str(&input[start..]);
        }
        emit(&output);
    }

    fn complete_reference(&mut self, output: &mut String) -> Option<()> {
        let name = &self.reference[1..];
        if !self.resolver.declarations.contains_key(name) {
            output.push_str(&self.reference);
            output.push(';');
            return Some(());
        }
        let quote = match self.context {
            Context::Attribute(quote) => Some(quote as u8),
            _ => None,
        };
        self.resolver.append_replacement(name, quote, output)
    }

    fn advance(&mut self, ch: char) {
        use Context::*;
        self.context = match (self.context, ch) {
            (Text, '<') => Open,
            (Open, '?') => Instruction(false),
            (Open, '!') => Bang,
            (Open, '/') => EndTag,
            (Open, _) => StartTag,
            (Bang, '[') => Cdata(0),
            (Bang, _) => Comment(0),
            (Instruction(true), '>') | (Comment(2), '>') | (Cdata(2), '>') => Text,
            (Instruction(_), ch) => Instruction(ch == '?'),
            (Comment(n), '-') => Comment((n + 1).min(2)),
            (Comment(_), _) => Comment(0),
            (Cdata(n), ']') => Cdata((n + 1).min(2)),
            (Cdata(_), _) => Cdata(0),
            (StartTag, '\'' | '"') => Attribute(ch),
            (Attribute(quote), ch) if ch == quote => StartTag,
            (StartTag, '/') => EmptyTag,
            (EmptyTag, '>') => Text,
            (StartTag, '>') => {
                self.depth += 1;
                Text
            }
            (EndTag, '>') => {
                self.depth = self.depth.saturating_sub(1);
                Text
            }
            (context, _) => context,
        };
    }

    pub(super) fn error(&self) -> Option<&'static str> {
        if matches!(self.context, Context::Failed) {
            Some("Could not expand XML entity")
        } else if !self.reference.is_empty() {
            Some("Unterminated XML entity reference")
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{EntityStream, HashMap};
    use crate::xml_preprocess::MAX_ENTITY_EXPANSION_BYTES;

    #[test]
    fn xml_expansion_budget_is_shared_across_feeds_and_attributes() {
        let mut stream = EntityStream::new(HashMap::from([("word".into(), "value".into())]));
        stream.resolver.inserted_expansion_bytes = MAX_ENTITY_EXPANSION_BYTES - 10;
        let mut output = String::new();
        for input in ["<root key='&wo", "rd;'>", "&word;", "&word;", "</root>"] {
            stream.feed(input, |part| output.push_str(part));
        }
        assert_eq!(output, "<root key='value'>value");
        assert!(stream.error().is_some());
    }
}
