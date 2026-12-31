use std::collections::HashMap;

use super::{XmlTokenizer, XmlTokenizerToken, is_xml_space, read_subset, stream::EntityStream};

const DECLARATION_OPEN: &str = "<!";

/// Retain the doctype across feeds and only scan the document body when
/// the internal subset actually declared entities.
#[derive(Default)]
pub(crate) struct XmlProlog {
    state: State,
    pending: String,
    entities: Option<Box<EntityStream>>,
}

#[derive(Default, Clone, Copy)]
enum State {
    #[default]
    Between,
    Open,
    Bang,
    Comment(u8),
    Instruction(bool),
    Doctype,
    Quoted(u8),
    Declaration,
    DeclarationQuoted(u8),
    AfterSubset,
    Done,
}

impl XmlProlog {
    pub(crate) fn feed(&mut self, input: &str, mut emit: impl FnMut(&str)) {
        use State::*;

        if matches!(self.state, Done) {
            self.feed_body(input, emit);
            return;
        }
        let mut start = 0;
        for (index, byte) in input.bytes().enumerate() {
            self.state = match (self.state, byte) {
                (Between, b'<') => Open,
                (Between, b) if is_xml_space(b) => Between,
                (Open, b'?') => Instruction(false),
                (Open, b'!') => Bang,
                (Bang, b'-') => Comment(0),
                (Bang, b'D') if self.pending.is_empty() => {
                    // The opening "<!" can already have reached xml5ever.
                    emit(&input[..index]);
                    start = index;
                    self.pending.push_str(DECLARATION_OPEN);
                    Doctype
                }
                (Instruction(true), b'>') | (Comment(2), b'>') => Between,
                (Instruction(_), b) => Instruction(b == b'?'),
                (Comment(n), b'-') => Comment((n + 1).min(2)),
                (Comment(_), _) => Comment(0),
                (Doctype, b'\'' | b'"') => Quoted(byte),
                (Quoted(q), b) if b == q => Doctype,
                (Quoted(q), _) => Quoted(q),
                (Doctype, b'[') => Between,
                (Between, b']') if !self.pending.is_empty() => AfterSubset,
                (Bang, b'E') if !self.pending.is_empty() => Declaration,
                (Declaration, b'\'' | b'"') => DeclarationQuoted(byte),
                (DeclarationQuoted(q), b) if b == q => Declaration,
                (DeclarationQuoted(q), _) => DeclarationQuoted(q),
                (Declaration, b'>') => Between,
                (Declaration, _) => Declaration,
                (AfterSubset, b) if is_xml_space(b) => AfterSubset,
                (AfterSubset, b'>') => {
                    self.pending.push_str(&input[start..=index]);
                    start = index + 1;
                    self.process_subset();
                    Done
                }
                (Doctype, b'>') => Done,
                (Doctype, _) => Doctype,
                _ => Done,
            };
            if matches!(self.state, Done) {
                if !self.pending.is_empty() {
                    emit(&self.pending[DECLARATION_OPEN.len()..]);
                    self.pending = String::new();
                }
                self.feed_body(&input[start..], emit);
                return;
            }
        }
        if self.pending.is_empty() {
            emit(input);
        } else {
            self.pending.push_str(&input[start..]);
        }
    }

    fn process_subset(&mut self) {
        let mut tokens = XmlTokenizer::from(self.pending.as_str());
        let mut declarations = HashMap::new();
        if let Some(Ok(XmlTokenizerToken::DtdStart { span, .. })) = tokens.next()
            && let Some(range) =
                read_subset(&self.pending, span.end(), &mut tokens, &mut declarations)
        {
            self.pending.replace_range(range, "");
            if !declarations.is_empty() {
                self.entities = Some(Box::new(EntityStream::new(declarations)));
            }
        }
    }

    fn feed_body(&mut self, input: &str, mut emit: impl FnMut(&str)) {
        if let Some(entities) = &mut self.entities {
            entities.feed(input, emit);
        } else {
            emit(input);
        }
    }

    pub(crate) fn entity_error(&self) -> Option<&'static str> {
        self.entities.as_deref().and_then(EntityStream::error)
    }
}
