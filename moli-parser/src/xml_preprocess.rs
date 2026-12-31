use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    ops::Range,
    rc::Rc,
};

use xmlparser::{
    ElementEnd, EntityDefinition, Stream, Token as XmlTokenizerToken, Tokenizer as XmlTokenizer,
};

mod prolog;
mod stream;
pub(super) use prolog::XmlProlog;

const MAX_ENTITY_NESTING_DEPTH: usize = 32;
const MAX_ENTITY_EXPANSION_BYTES: usize = 1024 * 1024;

struct ExpansionCandidate {
    range: Range<usize>,
    attribute_quote: Option<u8>,
}

struct Edit {
    range: Range<usize>,
    replacement: String,
}

/// xml5ever rejects every internal DTD subset before it reaches declared
/// general entities. Translate the deliberately narrow subset that Moli can
/// account for into input xml5ever already understands. Unsupported subsets
/// stay untouched so the normal XML parsererror path remains authoritative.
pub(super) fn prepare_xml_for_xml5ever(source: &str) -> Cow<'_, str> {
    try_prepare_xml_for_xml5ever(source).map_or(Cow::Borrowed(source), Cow::Owned)
}

fn try_prepare_xml_for_xml5ever(source: &str) -> Option<String> {
    let mut tokens = XmlTokenizer::from(source);
    let start = loop {
        match tokens.next()?.ok()? {
            XmlTokenizerToken::Declaration { .. }
            | XmlTokenizerToken::Comment { .. }
            | XmlTokenizerToken::ProcessingInstruction { .. } => continue,
            XmlTokenizerToken::DtdStart { span, .. } => break span.end(),
            _ => return None,
        }
    };
    let mut declarations = HashMap::new();
    let subset = read_subset(source, start, &mut tokens, &mut declarations)?;
    if declarations.is_empty() {
        let mut prepared = source.to_owned();
        prepared.replace_range(subset, "");
        return Some(prepared);
    }

    let mut candidates = Vec::new();
    let mut element_depth = 0usize;
    for token in tokens {
        match token.ok()? {
            XmlTokenizerToken::Attribute { value, .. } => {
                let quote = value
                    .start()
                    .checked_sub(1)
                    .and_then(|index| source.as_bytes().get(index))
                    .copied()?;
                if !matches!(quote, b'\'' | b'"') {
                    return None;
                }
                candidates.push(ExpansionCandidate {
                    range: value.range(),
                    attribute_quote: Some(quote),
                });
            }
            XmlTokenizerToken::Text { text } if element_depth > 0 => {
                candidates.push(ExpansionCandidate {
                    range: text.range(),
                    attribute_quote: None,
                });
            }
            XmlTokenizerToken::ElementEnd { end, .. } => match end {
                ElementEnd::Open => element_depth = element_depth.checked_add(1)?,
                ElementEnd::Close(..) => element_depth = element_depth.saturating_sub(1),
                ElementEnd::Empty => {}
            },
            _ => {}
        }
    }

    let mut resolver = EntityResolver::new(declarations);
    let mut edits = vec![Edit {
        range: subset,
        replacement: String::new(),
    }];

    for candidate in candidates {
        let fragment = &source[candidate.range.clone()];
        let Some(expanded) =
            resolver.expand_document_fragment(fragment, candidate.attribute_quote)?
        else {
            continue;
        };
        edits.push(Edit {
            range: candidate.range,
            replacement: expanded,
        });
    }

    edits.sort_unstable_by_key(|edit| std::cmp::Reverse(edit.range.start));
    let mut prepared = source.to_owned();
    let mut following_start = source.len();
    for edit in edits {
        if edit.range.end > following_start {
            return None;
        }
        following_start = edit.range.start;
        prepared.replace_range(edit.range, &edit.replacement);
    }
    Some(prepared)
}

// The subset has no DOM representation. Keep its general entities for the
// remainder of the document, including subsequent parser feeds.
fn read_subset(
    source: &str,
    start: usize,
    tokens: &mut XmlTokenizer<'_>,
    declarations: &mut HashMap<String, String>,
) -> Option<Range<usize>> {
    let mut cursor = start;
    for token in tokens {
        let token = token.ok()?;
        let span = token.span();
        // xmlparser silently skips ELEMENT, ATTLIST and NOTATION declarations.
        // Only accept element models, which do not supply attributes or values.
        element_declarations(source.get(cursor..span.start())?)?;
        cursor = span.end();
        match token {
            XmlTokenizerToken::DtdEnd { .. } => return Some(start - 1..span.start() + 1),
            XmlTokenizerToken::Comment { .. } | XmlTokenizerToken::ProcessingInstruction { .. } => {
                continue;
            }
            XmlTokenizerToken::EntityDeclaration {
                name, definition, ..
            } => {
                if is_parameter_entity_declaration(span.as_str())
                    || is_predefined_entity(name.as_str())
                {
                    return None;
                }
                let EntityDefinition::EntityValue(value) = definition else {
                    return None;
                };
                if value.as_str().contains('%') {
                    return None;
                }
                declarations
                    .entry(name.as_str().to_owned())
                    .or_insert_with(|| value.as_str().to_owned());
            }
            _ => return None,
        }
    }
    None
}

fn element_declarations(source: &str) -> Option<()> {
    let mut input = Stream::from(source);
    input.skip_spaces();
    while !input.at_end() {
        input.skip_string(b"<!ELEMENT").ok()?;
        input.consume_spaces().ok()?;
        input.skip_name().ok()?;
        input.consume_spaces().ok()?;
        if input.starts_with(b"EMPTY") {
            input.advance(5);
        } else if input.starts_with(b"ANY") {
            input.advance(3);
        } else {
            element_content_model(&mut input)?;
        }
        input.skip_spaces();
        input.consume_byte(b'>').ok()?;
        input.skip_spaces();
    }
    Some(())
}

fn element_content_model(input: &mut Stream<'_>) -> Option<()> {
    input.consume_byte(b'(').ok()?;
    input.skip_spaces();
    if input.starts_with(b"#PCDATA") {
        input.advance(7);
        input.skip_spaces();
        let mut has_names = false;
        while input.try_consume_byte(b'|') {
            input.skip_spaces();
            input.skip_name().ok()?;
            input.skip_spaces();
            has_names = true;
        }
        input.consume_byte(b')').ok()?;
        return (input.try_consume_byte(b'*') || !has_names).then_some(());
    }

    // Each nested group is either a choice or a sequence. Track its separator
    // iteratively so parsing depth does not consume the call stack.
    let mut groups = vec![None];
    loop {
        input.skip_spaces();
        if input.try_consume_byte(b'(') {
            groups.push(None);
            continue;
        }
        input.skip_name().ok()?;
        loop {
            if matches!(input.curr_byte().ok(), Some(b'?' | b'*' | b'+')) {
                input.advance(1);
            }
            if groups.is_empty() {
                return Some(());
            }
            input.skip_spaces();
            let next = input.curr_byte().ok()?;
            input.advance(1);
            match next {
                b')' => {
                    groups.pop();
                }
                b'|' | b',' if *groups.last_mut()?.get_or_insert(next) == next => break,
                _ => return None,
            }
        }
    }
}

fn is_parameter_entity_declaration(span: &str) -> bool {
    span.strip_prefix("<!ENTITY")
        .is_some_and(|remainder| remainder.trim_start().starts_with('%'))
}

fn is_predefined_entity(name: &str) -> bool {
    matches!(name, "amp" | "lt" | "gt" | "apos" | "quot")
}

fn is_xml_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r')
}

struct EntityResolver {
    declarations: HashMap<String, String>,
    cache: HashMap<String, Rc<str>>,
    failed: HashSet<String>,
    cached_expansion_bytes: usize,
    inserted_expansion_bytes: usize,
}

impl EntityResolver {
    fn new(declarations: HashMap<String, String>) -> Self {
        Self {
            declarations,
            cache: HashMap::new(),
            failed: HashSet::new(),
            cached_expansion_bytes: 0,
            inserted_expansion_bytes: 0,
        }
    }

    fn append_replacement(
        &mut self,
        name: &str,
        attribute_quote: Option<u8>,
        output: &mut String,
    ) -> Option<()> {
        let replacement = self.resolve(name, &mut Vec::new())?;
        let replacement = escape_attribute_quote(&replacement, attribute_quote);
        self.inserted_expansion_bytes = self
            .inserted_expansion_bytes
            .checked_add(replacement.len())?;
        if self.inserted_expansion_bytes > MAX_ENTITY_EXPANSION_BYTES {
            return None;
        }
        output.push_str(&replacement);
        Some(())
    }

    fn expand_document_fragment(
        &mut self,
        fragment: &str,
        attribute_quote: Option<u8>,
    ) -> Option<Option<String>> {
        let mut output = String::with_capacity(fragment.len());
        let mut cursor = 0;
        let mut changed = false;

        while let Some(relative_ampersand) = fragment[cursor..].find('&') {
            let ampersand = cursor + relative_ampersand;
            output.push_str(&fragment[cursor..ampersand]);
            let Some(relative_semicolon) = fragment[ampersand + 1..].find(';') else {
                output.push_str(&fragment[ampersand..]);
                cursor = fragment.len();
                break;
            };
            let semicolon = ampersand + 1 + relative_semicolon;
            let name = &fragment[ampersand + 1..semicolon];
            if self.declarations.contains_key(name) {
                self.append_replacement(name, attribute_quote, &mut output)?;
                changed = true;
            } else {
                output.push_str(&fragment[ampersand..=semicolon]);
            }
            cursor = semicolon + 1;
        }
        output.push_str(&fragment[cursor..]);

        Some(changed.then_some(output))
    }

    fn resolve(&mut self, name: &str, stack: &mut Vec<String>) -> Option<Rc<str>> {
        if let Some(cached) = self.cache.get(name) {
            return Some(Rc::clone(cached));
        }
        if self.failed.contains(name)
            || stack.len() >= MAX_ENTITY_NESTING_DEPTH
            || stack.iter().any(|ancestor| ancestor == name)
        {
            self.failed.insert(name.to_owned());
            return None;
        }

        let raw = self.declarations.get(name)?.to_owned();
        stack.push(name.to_owned());
        let expanded = self.expand_entity_value(&raw, stack);
        stack.pop();
        let Some(expanded) = expanded else {
            self.failed.insert(name.to_owned());
            return None;
        };

        let cached_expansion_bytes = self.cached_expansion_bytes.checked_add(expanded.len())?;
        if cached_expansion_bytes > MAX_ENTITY_EXPANSION_BYTES {
            self.failed.insert(name.to_owned());
            return None;
        }
        self.cached_expansion_bytes = cached_expansion_bytes;
        let expanded: Rc<str> = Rc::from(expanded);
        self.cache.insert(name.to_owned(), Rc::clone(&expanded));
        Some(expanded)
    }

    fn expand_entity_value(&mut self, value: &str, stack: &mut Vec<String>) -> Option<String> {
        let mut output = String::with_capacity(value.len());
        let mut cursor = 0;

        while let Some(relative_ampersand) = value[cursor..].find('&') {
            let ampersand = cursor + relative_ampersand;
            push_bounded(&mut output, &value[cursor..ampersand])?;
            let Some(relative_semicolon) = value[ampersand + 1..].find(';') else {
                push_bounded(&mut output, &value[ampersand..])?;
                cursor = value.len();
                break;
            };
            let semicolon = ampersand + 1 + relative_semicolon;
            let reference = &value[ampersand + 1..semicolon];
            if self.declarations.contains_key(reference) {
                let replacement = self.resolve(reference, stack)?;
                push_bounded(&mut output, &replacement)?;
            } else {
                push_bounded(&mut output, &value[ampersand..=semicolon])?;
            }
            cursor = semicolon + 1;
        }
        push_bounded(&mut output, &value[cursor..])?;
        Some(output)
    }
}

fn escape_attribute_quote(replacement: &str, quote: Option<u8>) -> Cow<'_, str> {
    match quote {
        Some(b'\'') if replacement.contains('\'') => {
            Cow::Owned(replacement.replace('\'', "&apos;"))
        }
        Some(b'"') if replacement.contains('"') => Cow::Owned(replacement.replace('"', "&quot;")),
        _ => Cow::Borrowed(replacement),
    }
}

fn push_bounded(output: &mut String, fragment: &str) -> Option<()> {
    if output.len().checked_add(fragment.len())? > MAX_ENTITY_EXPANSION_BYTES {
        return None;
    }
    output.push_str(fragment);
    Some(())
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use super::prepare_xml_for_xml5ever;

    #[test]
    fn expands_general_entities_and_removes_the_internal_subset() {
        let source = concat!(
            "<!DOCTYPE foo [",
            "<!ENTITY a \"A\">",
            "<!ENTITY b \"&a;B\">",
            "<!ENTITY node \"<bar>&b;</bar>\">",
            "<!ENTITY quote \"'\">",
            "]>",
            "<foo attr='&quote;'>&node;</foo>"
        );

        assert_eq!(
            prepare_xml_for_xml5ever(source),
            "<!DOCTYPE foo ><foo attr='&apos;'><bar>AB</bar></foo>"
        );
    }

    #[test]
    fn uses_the_first_duplicate_entity_declaration() {
        let source = "<!DOCTYPE foo [<!ENTITY x \"first\"><!ENTITY x \"second\">]><foo>&x;</foo>";

        assert_eq!(
            prepare_xml_for_xml5ever(source),
            "<!DOCTYPE foo ><foo>first</foo>"
        );
    }

    #[test]
    fn element_models_do_not_change_the_doctype_or_the_element_tree() {
        for model in [
            "EMPTY",
            "ANY",
            "(#PCDATA)",
            "(#PCDATA|one|two)*",
            "(one?, (two|three)+)*",
        ] {
            let source = format!(
                "<!DOCTYPE foo [<!ELEMENT foo {model}><!--note--><?pi info?><!ELEMENT one EMPTY><!ENTITY text 'body'>]><foo>&text;</foo>"
            );
            assert_eq!(
                prepare_xml_for_xml5ever(&source),
                "<!DOCTYPE foo ><foo>body</foo>"
            );
        }
    }

    #[test]
    fn leaves_unsupported_or_recursive_subsets_for_the_xml_parser() {
        for source in [
            "<!DOCTYPE foo [<!ATTLIST foo id ID #IMPLIED>]><foo/>",
            "<!DOCTYPE foo [<!ELEMENT foo>]><foo/>",
            "<!DOCTYPE foo [<!ELEMENT foo (a, b|c)>]><foo/>",
            "<!DOCTYPE foo [<!ELEMENT foo (#PCDATA|x)>]><foo/>",
            "<!DOCTYPE foo [<!ENTITY % pe \"value\">]><foo/>",
            "<!DOCTYPE foo [<!ENTITY external SYSTEM \"entity.xml\">]><foo/>",
            "<!DOCTYPE foo [<!ENTITY loop \"&loop;\">]><foo>&loop;</foo>",
        ] {
            assert!(matches!(
                prepare_xml_for_xml5ever(source),
                Cow::Borrowed(unchanged) if unchanged == source
            ));
        }
    }
}
