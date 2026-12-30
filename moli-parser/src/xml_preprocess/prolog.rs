use super::{XmlTokenizer, XmlTokenizerToken, is_xml_space, read_subset};

const DECLARATION_OPEN: &str = "<!";

/// Locate the doctype in the prolog without looking into the document body.
/// Only the doctype needs to be retained across feeds. Comments and
/// processing instructions in the prolog still reach the tokenizer immediately.
#[derive(Default)]
pub(crate) struct XmlProlog {
    state: State,
    pending: String,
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
    AfterSubset,
    Done,
}

impl XmlProlog {
    pub(crate) fn feed(&mut self, input: &str, mut emit: impl FnMut(&str)) {
        use State::*;

        if matches!(self.state, Done) {
            emit(input);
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
                (Declaration, b'>') => Between,
                (Declaration, _) => Declaration,
                (AfterSubset, b) if is_xml_space(b) => AfterSubset,
                (AfterSubset, b'>') => {
                    self.pending.push_str(&input[start..=index]);
                    start = index + 1;
                    self.remove_metadata_subset();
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
                emit(&input[start..]);
                return;
            }
        }
        if self.pending.is_empty() {
            emit(input);
        } else {
            self.pending.push_str(&input[start..]);
        }
    }

    fn remove_metadata_subset(&mut self) {
        let mut tokens = XmlTokenizer::from(self.pending.as_str());
        if let Some(Ok(XmlTokenizerToken::DtdStart { span, .. })) = tokens.next()
            && let Some(range) = read_subset(&self.pending, span.end(), &mut tokens, None)
        {
            self.pending.replace_range(range, "");
        }
    }
}
