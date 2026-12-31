//! Synchronous HTML fragment construction for literal, balanced flow content.
//!
//! Like Blink's HTMLFastPathParser, leave token repair, active formatting
//! reconstruction and observable parser work to the full tree builder.
//! Validate the whole input first. Replaying the same borrowed slices costs
//! one extra scan but needs no token tape and can never abandon a partial DOM.

mod references;

use super::{DomHost, HtmlFragmentContext, NativeNodeId};
use moli_dom::native::{ParserFragment, ParserFragmentContent as Content};

const MAX_DEPTH: usize = 256;
const MAX_ATTRIBUTES: usize = 16;

struct Frame<'a> {
    name: &'a str,
    content: Content,
    in_item: bool,
}

impl<'a> Frame<'a> {
    fn child(&self, spelling: &'a str) -> Option<Self> {
        // Keep the source slice on the open-element stack. The folded name
        // is only needed while applying the HTML content rules below.
        let mut scratch = [0; 16];
        let (name, content) = Content::for_start_tag(spelling, &mut scratch)?;
        match self.content {
            Content::List if name != "li" => return None,
            Content::Phrasing
                if matches!(content, Content::Flow | Content::List)
                    || matches!(name, "p" | "hr" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6") =>
            {
                return None;
            }
            Content::Void => return None,
            _ => {}
        }
        if name == "li" && self.in_item {
            return None;
        }
        Some(Self {
            name: spelling,
            content,
            in_item: name == "li" || (self.in_item && content != Content::List),
        })
    }
}

enum Token<'a> {
    Start(&'a str, &'a str),
    End(&'a str),
    Text(&'a str),
}

// The validator and the builder use different parts of the token.
// Inline both loops so borrowed slices need not cross a call boundary.
#[inline(always)]
fn token<'a>(source: &mut &'a str) -> Option<Token<'a>> {
    if let Some(rest) = source.strip_prefix('<') {
        // A name without attributes needs only one scan. Either ASCII
        // delimiter also marks a UTF-8 boundary.
        let end = rest.bytes().position(|c| matches!(c, b' ' | b'>'))?;
        let (name, suffix) = rest.split_at(end);
        if let Some(tail) = suffix.strip_prefix('>') {
            *source = tail;
            return Some(match name.strip_prefix('/') {
                Some(name) => Token::End(name),
                None => Token::Start(name, ""),
            });
        }
        // End tags with whitespace still need the full tokenizer.
        if name.starts_with('/') {
            return None;
        }
        let (attributes, tail) = suffix.split_once('>')?;
        *source = tail;
        Some(Token::Start(name, attributes))
    } else {
        let split = source.find('<').unwrap_or(source.len());
        let (text, tail) = source.split_at(split);
        *source = tail;
        Some(Token::Text(text))
    }
}

// Only space-separated lowercase names with literal, quoted values. A
// delimiter inside a quoted value causes the preflight to fail as a whole.
fn attribute<'a>(attributes: &mut &'a str) -> Option<(&'a str, &'a str)> {
    let (name, quoted) = attributes.strip_prefix(' ')?.split_once('=')?;
    let quote = *quoted.as_bytes().first()?;
    if !matches!(quote, b'\'' | b'"') {
        return None;
    }
    let (value, rest) = quoted[1..].split_once(char::from(quote))?;
    *attributes = rest;
    Some((name, value))
}

fn literal_attributes(mut attributes: &str) -> bool {
    let mut seen = [""; MAX_ATTRIBUTES];
    let mut count = 0;
    while !attributes.is_empty() {
        let Some((name, value)) = attribute(&mut attributes) else {
            return false;
        };
        if count == MAX_ATTRIBUTES
            || !name.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
            || !name
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
            || name.starts_with("on")
            || matches!(name, "is" | "customelementregistry" | "xmlns")
            || value.contains('<')
            || seen[..count].contains(&name)
        {
            return false;
        }
        seen[count] = name;
        count += 1;
    }
    true
}

fn valid<const REFERENCES: bool, const INITIAL: bool>(context: &str, mut source: &str) -> bool {
    let context_content = match context {
        "body" => Content::Flow,
        _ => match Content::for_tag(context) {
            Some(content) if content != Content::Void => content,
            _ => return false,
        },
    };
    let mut stack = Vec::new();
    let mut frame = Frame {
        name: context,
        content: context_content,
        in_item: context == "li",
    };
    while !source.is_empty() {
        match token(&mut source) {
            Some(Token::Start(name, attrs)) => {
                let Some(child) = frame.child(name) else {
                    return false;
                };
                if stack.len() == MAX_DEPTH
                    || (!attrs.is_empty()
                        && (INITIAL
                            || !literal_attributes(attrs)
                            || (REFERENCES && attrs.contains('&'))))
                {
                    return false;
                }
                if child.content != Content::Void {
                    stack.push(frame);
                    frame = child;
                }
            }
            Some(Token::End(name))
                if name == frame.name || name.eq_ignore_ascii_case(frame.name) =>
            {
                let Some(parent) = stack.pop() else {
                    return false;
                };
                frame = parent;
            }
            Some(Token::Text(text)) => {
                if REFERENCES && !references::valid(text) {
                    return false;
                }
                if frame.content == Content::List && !text.bytes().all(|c| c.is_ascii_whitespace())
                {
                    return false;
                }
            }
            _ => return false,
        }
    }
    stack.is_empty()
}

pub(super) fn try_parse(
    host: &mut DomHost,
    fragment: NativeNodeId,
    document: NativeNodeId,
    context: &HtmlFragmentContext,
    source: &str,
) -> bool {
    if context.name.ns != html5ever::ns!(html) {
        return false;
    }
    // Keep borrowed text on the common path. Tokenizer preprocessing still
    // requires the full parser, as does a reference in an attribute.
    if source.contains('\r') || source.contains('\0') {
        return false;
    }
    if source.contains('&') {
        parse::<true>(host, fragment, document, context, source)
    } else {
        parse::<false>(host, fragment, document, context, source)
    }
}

fn parse<const REFERENCES: bool>(
    host: &mut DomHost,
    fragment: NativeNodeId,
    document: NativeNodeId,
    context: &HtmlFragmentContext,
    source: &str,
) -> bool {
    if !valid::<REFERENCES, false>(&context.name.local, source) {
        return false;
    }
    if let Some(element) = context.element {
        let Some(context_node) = host.dom().node_ref(element) else {
            return false;
        };
        if context_node.value().owner_document() != Some(document)
            || !context_node
                .value()
                .is_html_element_named(&context.name.local)
        {
            return false;
        }
        if !supported_ancestors(context_node) {
            return false;
        }
    }
    ParserFragment::build(host, fragment, document, |builder| {
        replay::<REFERENCES>(builder, source);
    })
}

fn supported_ancestors(context: moli_dom::native::NodeRef<'_>) -> bool {
    std::iter::successors(Some(context), |node| node.parent())
        .enumerate()
        .all(|(depth, node)| depth < MAX_DEPTH && !node.value().is_html_element_named("form"))
}

pub(super) fn try_initial_contents(
    host: &mut DomHost,
    target: NativeNodeId,
    source: &str,
) -> Option<moli_dom::native::DomMutationEffects> {
    let context = host.dom().node_ref(target)?;
    let node = context.value();
    let name = node.local_name()?;
    if source.is_empty()
        || !node.is_html_element_named(name)
        || Content::for_tag(name).is_none()
        || source.contains('\r')
        || source.contains('\0')
        || (node.is_connected() && !supported_ancestors(context))
    {
        return None;
    }
    // An unsupported token must route the entire string to the ordinary
    // fragment builder before any mutation. There is no partial commit.
    if source.contains('&') {
        if !valid::<true, true>(name, source) {
            return None;
        }
        ParserFragment::build_initial_contents(host, target, |builder| {
            replay::<true>(builder, source)
        })
    } else {
        if !valid::<false, true>(name, source) {
            return None;
        }
        ParserFragment::build_initial_contents(host, target, |builder| {
            replay::<false>(builder, source)
        })
    }
}

fn replay<const REFERENCES: bool>(builder: &mut ParserFragment<'_>, mut source: &str) {
    // The preflight bounded the attributes on each token. Reuse the same
    // borrowed slices for every tag and allocate only the final attributes.
    let mut attributes = [("", ""); MAX_ATTRIBUTES];
    // Reuse one buffer for all escaped runs. The builder copies each
    // final text value before the next token can reuse this buffer.
    let mut scratch = String::new();
    // No callbacks, parser pauses or parse failures beyond this point.
    while !source.is_empty() {
        match token(&mut source).expect("preflighted token") {
            Token::Start(name, mut attrs) => {
                let mut count = 0;
                while !attrs.is_empty() {
                    attributes[count] = attribute(&mut attrs).expect("preflighted attribute");
                    count += 1;
                }
                builder.start(name, &attributes[..count]);
            }
            Token::End(_) => builder.end(),
            Token::Text(text) if REFERENCES => builder.text(references::decode(text, &mut scratch)),
            Token::Text(text) => builder.text(text),
        }
    }
}
