use std::borrow::Cow;

use xmlparser::XmlCharExt;

use super::{EntityResolver, attributes::AttributeLists};

/// Expand entities before applying declarations, so that markup supplied
/// by an entity gets the same defaults as literal start tags.
pub(super) struct XmlBody {
    entities: EntityStream,
    attributes: AttributeLists,
}

impl XmlBody {
    pub(super) fn new(resolver: EntityResolver, attributes: AttributeLists) -> Self {
        Self {
            entities: EntityStream::new(resolver),
            attributes,
        }
    }

    pub(super) fn feed(&mut self, input: &str, mut emit: impl FnMut(&str)) {
        let expanded = self.entities.expand(input);
        if self.attributes.is_empty() {
            emit(&expanded);
        } else {
            self.attributes
                .feed(&expanded, &mut self.entities.resolver, emit);
        }
    }

    pub(super) fn error(&self) -> Option<&'static str> {
        self.entities.error().or_else(|| self.attributes.error())
    }
}

/// Track where references are permitted without retaining entire tags, text
/// nodes or CDATA sections. xml5ever still parses the expanded input, including
/// any markup in an entity's replacement text.
struct EntityStream {
    resolver: EntityResolver,
    context: Context,
    depth: usize,
    reference: String,
    longest_name: usize,
}

#[derive(Clone, Copy, Default)]
pub(super) enum Context {
    #[default]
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
    fn new(resolver: EntityResolver) -> Self {
        let longest_name = resolver
            .declarations
            .keys()
            .map(String::len)
            .max()
            .unwrap_or_default();
        Self {
            resolver,
            context: Context::Text,
            depth: 0,
            reference: String::new(),
            longest_name,
        }
    }

    fn expand<'a>(&mut self, input: &'a str) -> Cow<'a, str> {
        use Context::*;

        if self.longest_name == 0 {
            return Cow::Borrowed(input);
        }
        if matches!(self.context, Failed) {
            return Cow::Borrowed("");
        }
        let mut output = String::new();
        let mut start = 0;
        for (index, ch) in input.char_indices() {
            if !self.reference.is_empty() {
                if ch == ';' {
                    if self.complete_reference(&mut output).is_none() {
                        self.context = Failed;
                        return Cow::Owned(output);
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
                match (self.context, ch) {
                    (StartTag, '>') => self.depth += 1,
                    (EndTag, '>') => self.depth = self.depth.saturating_sub(1),
                    _ => {}
                }
                self.context = self.context.advance(ch);
            }
        }
        if self.reference.is_empty() {
            if output.is_empty() {
                return Cow::Borrowed(&input[start..]);
            }
            output.push_str(&input[start..]);
        }
        Cow::Owned(output)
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

impl Context {
    pub(super) fn advance(self, ch: char) -> Self {
        use Context::*;
        match (self, ch) {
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
            (EmptyTag | StartTag | EndTag, '>') => Text,
            (context, _) => context,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{EntityResolver, EntityStream};
    use crate::xml_preprocess::MAX_ENTITY_EXPANSION_BYTES;

    #[test]
    fn xml_expansion_budget_is_shared_across_feeds_and_attributes() {
        let mut stream = EntityStream::new(EntityResolver {
            declarations: [("word".into(), "value".into())].into(),
            ..EntityResolver::default()
        });
        stream.resolver.inserted_expansion_bytes = MAX_ENTITY_EXPANSION_BYTES - 10;
        let mut output = String::new();
        for input in ["<root key='&wo", "rd;'>", "&word;", "&word;", "</root>"] {
            output.push_str(&stream.expand(input));
        }
        assert_eq!(output, "<root key='value'>value");
        assert!(stream.error().is_some());
    }

    #[test]
    fn xml_attribute_defaults_share_the_entity_expansion_budget() {
        let source = "<!DOCTYPE r [<!ENTITY word 'ok'><!ATTLIST v a CDATA 'x'>]><r/>";
        let (_, body) = crate::xml_preprocess::read_subset(source, "<!DOCTYPE r [".len()).unwrap();
        let mut body = body.unwrap();
        body.entities.resolver.inserted_expansion_bytes = MAX_ENTITY_EXPANSION_BYTES - 8;
        let mut output = String::new();
        body.feed("<r>&word;<v/>", |part| output.push_str(part));
        assert_eq!(output, "<r>ok<v a=\"x\"/>");
        assert!(body.error().is_none());
        body.feed("<v/></r>", |_| {});
        assert!(body.error().is_some());
    }
}
