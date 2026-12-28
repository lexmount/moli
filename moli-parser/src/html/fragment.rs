//! Synchronous HTML fragment construction for literal, balanced flow content.
//!
//! Like Blink's HTMLFastPathParser, leave token repair, active formatting
//! reconstruction and observable parser work to the full tree builder.
//! Validate the whole input first. Replaying the same borrowed slices costs
//! one extra scan but needs no token tape and can never abandon a partial DOM.

use super::{DomHost, HtmlFragmentContext, NativeNodeId};
use moli_dom::native::ParserFragment;

const MAX_DEPTH: usize = 256;
const MAX_ATTRIBUTES: usize = 16;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Content {
    Flow,
    Phrasing,
    List,
    Void,
}

// Both the source and its context must use ordinary HTML insertion rules.
// A list resets list-item scope. Phrasing containers cannot open blocks that
// would implicitly close a paragraph or disrupt an active formatting element.
fn content(name: &str) -> Option<Content> {
    Some(match name {
        "address" | "article" | "aside" | "blockquote" | "div" | "figcaption" | "figure"
        | "footer" | "header" | "li" | "main" | "nav" | "section" => Content::Flow,
        "ol" | "ul" => Content::List,
        "abbr" | "b" | "bdi" | "bdo" | "cite" | "code" | "data" | "dfn" | "em" | "i" | "kbd"
        | "label" | "mark" | "output" | "q" | "s" | "samp" | "small" | "span" | "strong"
        | "sub" | "sup" | "time" | "u" | "var" | "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
            Content::Phrasing
        }
        "br" | "wbr" | "hr" => Content::Void,
        _ => return None,
    })
}

struct Frame<'a> {
    name: &'a str,
    content: Content,
    in_item: bool,
}

impl<'a> Frame<'a> {
    fn child(&self, name: &'a str) -> Option<Self> {
        let content = content(name)?;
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
            name,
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

fn token<'a>(source: &mut &'a str) -> Option<Token<'a>> {
    if let Some(rest) = source.strip_prefix('<') {
        let (tag, tail) = rest.split_once('>')?;
        *source = tail;
        if let Some(name) = tag.strip_prefix('/') {
            return Some(Token::End(name));
        }
        let split = tag.find(' ').unwrap_or(tag.len());
        let (name, attributes) = tag.split_at(split);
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

fn valid(context: &str, mut source: &str) -> bool {
    // Tokenizer preprocessing, character references, and raw text require
    // the full parser. The allowlist below excludes raw-text contexts.
    if source.contains(['\r', '\0', '&']) {
        return false;
    }
    let context_content = match context {
        "body" => Content::Flow,
        _ => match content(context) {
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
                if stack.len() == MAX_DEPTH || (!attrs.is_empty() && !literal_attributes(attrs)) {
                    return false;
                }
                if child.content != Content::Void {
                    stack.push(frame);
                    frame = child;
                }
            }
            Some(Token::End(name)) if name == frame.name => {
                let Some(parent) = stack.pop() else {
                    return false;
                };
                frame = parent;
            }
            Some(Token::Text(text)) => {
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
    mut source: &str,
) -> bool {
    if context.name.ns != html5ever::ns!(html) || !valid(&context.name.local, source) {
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
        let ancestors = std::iter::successors(Some(context_node), |node| node.parent());
        for (depth, node) in ancestors.enumerate() {
            if depth == MAX_DEPTH || node.value().is_html_element_named("form") {
                return false;
            }
        }
    }
    ParserFragment::build(host, fragment, document, |builder| {
        // The preflight bounded the attributes on each token. Reuse the same
        // borrowed slices for every tag and allocate only the final attributes.
        let mut attributes = [("", ""); MAX_ATTRIBUTES];
        // No callbacks, parser pauses or parse failures beyond this point.
        while !source.is_empty() {
            match token(&mut source).expect("preflighted token") {
                Token::Start(name, mut attrs) => {
                    let mut count = 0;
                    while !attrs.is_empty() {
                        attributes[count] = attribute(&mut attrs).expect("preflighted attribute");
                        count += 1;
                    }
                    builder.start(
                        name.into(),
                        &attributes[..count],
                        content(name) == Some(Content::Void),
                    );
                }
                Token::End(_) => builder.end(),
                Token::Text(text) => builder.text(text),
            }
        }
    })
}
