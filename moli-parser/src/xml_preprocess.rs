use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    ops::Range,
    rc::Rc,
};

use xmlparser::{Stream, Token as XmlTokenizerToken, Tokenizer as XmlTokenizer};

mod attributes;
mod prolog;
mod stream;
use attributes::AttributeLists;
pub(super) use prolog::XmlProlog;
use stream::XmlBody;

const MAX_ENTITY_NESTING_DEPTH: usize = 32;
const MAX_ENTITY_EXPANSION_BYTES: usize = 1024 * 1024;

/// xml5ever rejects internal subsets. Feed it the same expanded document as
/// the incremental parser, leaving unsupported input on the parsererror path.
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
    let (subset, body) = read_subset(source, start)?;
    let mut prepared = String::with_capacity(source.len());
    prepared.push_str(&source[..subset.start]);
    if let Some(mut body) = body {
        body.feed(&source[subset.end..], |part| prepared.push_str(part));
        if body.error().is_some() {
            return None;
        }
    } else {
        prepared.push_str(&source[subset.end..]);
    }
    Some(prepared)
}

// xmlparser skips ATTLIST and NOTATION at the first '>', including one
// inside a literal. Read declarations with its XML name and literal rules.
fn read_subset(source: &str, start: usize) -> Option<(Range<usize>, Option<Box<XmlBody>>)> {
    let mut input = Stream::from_substr(source, start..source.len());
    let mut resolver = EntityResolver::default();
    let mut attributes = AttributeLists::default();
    loop {
        input.skip_spaces();
        if input.try_consume_byte(b']') {
            let end = input.pos();
            input.skip_spaces();
            input.consume_byte(b'>').ok()?;
            let body = (!resolver.declarations.is_empty() || !attributes.is_empty())
                .then(|| Box::new(XmlBody::new(resolver, attributes)));
            return Some((start - 1..end, body));
        }
        if input.starts_with(b"<!--") || input.starts_with(b"<?") {
            let mut tokens = XmlTokenizer::from_fragment(source, input.pos()..source.len());
            let token = tokens.next()?.ok()?;
            match token {
                XmlTokenizerToken::Comment { span, .. }
                | XmlTokenizerToken::ProcessingInstruction { span, .. } => {
                    input.advance(span.len())
                }
                _ => return None,
            }
            continue;
        }
        input.skip_string(b"<!").ok()?;
        let kind = input.consume_name().ok()?.as_str();
        input.consume_spaces().ok()?;
        let name = input.consume_name().ok()?.as_str();
        match kind {
            "ELEMENT" => {
                input.consume_spaces().ok()?;
                if input.starts_with(b"EMPTY") {
                    input.advance(5);
                } else if input.starts_with(b"ANY") {
                    input.advance(3);
                } else {
                    element_content_model(&mut input)?;
                }
            }
            "ATTLIST" => attributes.declare(name, &mut input, &mut resolver)?,
            "NOTATION" => {
                input.consume_spaces().ok()?;
                external_id(&mut input, true)?;
            }
            "ENTITY" => {
                if is_predefined_entity(name) {
                    return None;
                }
                input.consume_spaces().ok()?;
                if matches!(input.curr_byte().ok()?, b'\'' | b'"') {
                    let value = literal(&mut input)?;
                    if value.contains('%') {
                        return None;
                    }
                    resolver
                        .declarations
                        .entry(name.to_owned())
                        .or_insert_with(|| value.to_owned());
                } else {
                    // Only unparsed entities are metadata. Their external
                    // identifiers are never opened or used as replacement text.
                    external_id(&mut input, false)?;
                    input.consume_spaces().ok()?;
                    input.skip_string(b"NDATA").ok()?;
                    input.consume_spaces().ok()?;
                    input.skip_name().ok()?;
                }
            }
            _ => return None,
        }
        input.skip_spaces();
        input.consume_byte(b'>').ok()?;
    }
}

fn literal<'a>(input: &mut Stream<'a>) -> Option<&'a str> {
    let quote = input.consume_quote().ok()?;
    let value = input.consume_chars(|_, c| c != char::from(quote)).ok()?;
    input.consume_byte(quote).ok()?;
    Some(value.as_str())
}

fn external_id(input: &mut Stream<'_>, notation: bool) -> Option<()> {
    let kind = input.consume_name().ok()?.as_str();
    input.consume_spaces().ok()?;
    match kind {
        "SYSTEM" => {}
        "PUBLIC" => {
            let public = literal(input)?;
            if !public
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b" \r\n-'()+,./:=?;!*#@$_%".contains(&b))
            {
                return None;
            }
            if notation && !input.starts_with_space() {
                return Some(());
            }
            input.consume_spaces().ok()?;
            if notation && input.starts_with(b">") {
                return Some(());
            }
        }
        _ => return None,
    }
    literal(input)?;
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

fn is_predefined_entity(name: &str) -> bool {
    matches!(name, "amp" | "lt" | "gt" | "apos" | "quot")
}

fn is_xml_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r')
}

#[derive(Default)]
struct EntityResolver {
    declarations: HashMap<String, String>,
    cache: HashMap<String, Rc<str>>,
    failed: HashSet<String>,
    cached_expansion_bytes: usize,
    inserted_expansion_bytes: usize,
}

impl EntityResolver {
    fn append_replacement(
        &mut self,
        name: &str,
        attribute_quote: Option<u8>,
        output: &mut String,
    ) -> Option<()> {
        let replacement = self.resolve(name, &mut Vec::new())?;
        let replacement = escape_attribute_quote(&replacement, attribute_quote);
        self.charge(replacement.len())?;
        output.push_str(&replacement);
        Some(())
    }

    fn charge(&mut self, bytes: usize) -> Option<()> {
        self.inserted_expansion_bytes = self.inserted_expansion_bytes.checked_add(bytes)?;
        if self.inserted_expansion_bytes > MAX_ENTITY_EXPANSION_BYTES {
            return None;
        }
        Some(())
    }

    fn reserve_cached(&mut self, bytes: usize) -> Option<()> {
        let total = self.cached_expansion_bytes.checked_add(bytes)?;
        if total > MAX_ENTITY_EXPANSION_BYTES {
            return None;
        }
        self.cached_expansion_bytes = total;
        Some(())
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

        if self.reserve_cached(expanded.len()).is_none() {
            self.failed.insert(name.to_owned());
            return None;
        }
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
    fn xml_attribute_defaults_obey_declaration_order_and_explicit_values() {
        let source = concat!(
            "<!DOCTYPE r [",
            "<!ATTLIST v id ID #IMPLIED ref IDREF #REQUIRED mode (1|2) '2'>",
            "<!ATTLIST v mode CDATA 'later' id CDATA 'ignored' a CDATA #FIXED 'x>y'>",
            "<!ATTLIST other custom NMTOKENS '  a &#32; b \r\n c  '>",
            "]><r><v/><v mode='1' a='explicit'/><other/><other custom='  a\t b &#9;  c '/></r>",
        );
        assert_eq!(
            prepare_xml_for_xml5ever(source),
            concat!(
                "<!DOCTYPE r ><r><v mode=\"2\" a=\"x>y\"/><v mode='1' a='explicit'/>",
                "<other custom=\"a b c\"/><other custom='a b &#9; c'/></r>",
            )
        );
    }

    #[test]
    fn xml_attribute_defaults_handle_references_and_notation_metadata() {
        let source = concat!(
            "<!DOCTYPE r [",
            "<!ENTITY text 'a\"b &amp; &lt;'><!ENTITY item '<v/>'>",
            "<!NOTATION txt PUBLIC 'Text'><!ENTITY file SYSTEM 'doc.txt' NDATA txt>",
            "<!ATTLIST v label CDATA '&text; &#65;' format NOTATION (txt) 'txt' data ENTITY 'file'>",
            "]><r>&item;<!--<v/>--><![CDATA[<v/>]]><?pi <v/>?></r>",
        );
        assert_eq!(
            prepare_xml_for_xml5ever(source),
            concat!(
                "<!DOCTYPE r ><r><v label=\"a&quot;b &amp; &lt; &#65;\" format=\"txt\" data=\"file\"/>",
                "<!--<v/>--><![CDATA[<v/>]]><?pi <v/>?></r>",
            )
        );
    }

    #[test]
    fn leaves_unsupported_or_recursive_subsets_for_the_xml_parser() {
        for source in [
            "<!DOCTYPE foo [<!ATTLIST foo id ID>]><foo/>",
            "<!DOCTYPE foo [<!ATTLIST foo a (x|) 'x'>]><foo/>",
            "<!DOCTYPE foo [<!ATTLIST foo a CDATA #FIXED>]><foo/>",
            "<!DOCTYPE foo [<!ATTLIST foo a CDATA '&missing;'>]><foo/>",
            "<!DOCTYPE foo [<!ATTLIST foo a CDATA '<'>]><foo/>",
            "<!DOCTYPE foo [<!NOTATION txt PUBLIC>]><foo/>",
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
