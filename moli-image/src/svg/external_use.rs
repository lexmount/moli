use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    fmt::Write,
    ops::Range,
    sync::Arc,
};

use roxmltree::{Attribute, Document, Node};
use simplecss::{AttributeOperator, Declaration, PseudoClass, StyleSheet};

use super::{MAX_ENCODED_SVG_BYTES, parse_svg_xml};

const SVG_NS: &str = "http://www.w3.org/2000/svg";
const XLINK_NS: &str = "http://www.w3.org/1999/xlink";
const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";

pub type SvgUseTargets = HashMap<usize, (Arc<SvgUseDocument>, String)>;

struct Definition {
    range: Range<usize>,
    elements: usize,
    parent: Option<usize>,
}

struct AncestorMarkup {
    opening: Range<usize>,
    closing: Range<usize>,
    parent: Option<usize>,
}

struct ElementStart {
    offset: usize,
    preceding_elements: usize,
    ancestor: Option<usize>,
}

/// The fetched document's inert markup, with its own author styles matched
/// before importing any nodes into an inline SVG scene.
pub struct SvgUseDocument {
    markup: String,
    prefix_offsets: Vec<usize>,
    references: Vec<(usize, String)>,
    definitions: HashMap<String, Definition>,
    ancestors: Vec<AncestorMarkup>,
    element_count: usize,
}

impl SvgUseDocument {
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let (xml, _) = parse_svg_xml(bytes).ok()?;
        let root = xml.root_element();
        if !root.has_tag_name((SVG_NS, "svg")) {
            return None;
        }
        let stylesheet = document_styles(&xml);
        let mut document = Self {
            markup: String::new(),
            prefix_offsets: Vec::new(),
            references: Vec::new(),
            definitions: HashMap::new(),
            ancestors: Vec::new(),
            element_count: 0,
        };
        let mut pending = vec![(root, None, None::<ElementStart>)];
        while let Some((node, parent, close)) = pending.pop() {
            if let Some(start) = close {
                let closing = document.markup.len();
                write!(document.markup, "</{}>", node.tag_name().name()).unwrap();
                if let Some(index) = start.ancestor {
                    document.ancestors[index].closing = closing..document.markup.len();
                }
                if let Some(id) =
                    unprefixed_attribute(node, "id").filter(|id| !id.value().is_empty())
                {
                    let range = start.offset..document.markup.len();
                    let elements = document.element_count - start.preceding_elements;
                    let first = document
                        .definitions
                        .entry(id.value().to_owned())
                        .or_insert_with(|| Definition {
                            range: range.clone(),
                            elements,
                            parent,
                        });
                    if start.offset < first.range.start {
                        *first = Definition {
                            range,
                            elements,
                            parent,
                        };
                    }
                }
            } else if node.is_text() {
                escape_xml(&mut document.markup, node.text().unwrap_or_default());
            } else if node.tag_name().namespace() == Some(SVG_NS)
                && !matches!(
                    node.tag_name().name(),
                    "script" | "style" | "foreignObject" | "metadata"
                )
            {
                let offset = document.markup.len();
                let preceding_elements = document.element_count;
                document.write_element(node, &stylesheet);
                let ancestor = node.children().any(|child| child.is_element()).then(|| {
                    let index = document.ancestors.len();
                    document.ancestors.push(AncestorMarkup {
                        opening: offset..document.markup.len(),
                        closing: 0..0,
                        parent,
                    });
                    index
                });
                pending.push((
                    node,
                    parent,
                    Some(ElementStart {
                        offset,
                        preceding_elements,
                        ancestor,
                    }),
                ));
                pending.extend(node.children().rev().map(|child| (child, ancestor, None)));
            }
            if document.markup.len() > MAX_ENCODED_SVG_BYTES {
                return None;
            }
        }
        Some(document)
    }

    pub fn retained_bytes(&self) -> usize {
        self.markup.capacity()
            + self.prefix_offsets.capacity() * size_of::<usize>()
            + self.references.capacity() * size_of::<(usize, String)>()
            + self
                .references
                .iter()
                .map(|(_, id)| id.capacity())
                .sum::<usize>()
            + self.definitions.capacity() * size_of::<(String, Definition)>()
            + self.definitions.keys().map(String::capacity).sum::<usize>()
            + self.ancestors.capacity() * size_of::<AncestorMarkup>()
    }

    fn write_element(&mut self, node: Node<'_, '_>, stylesheet: &StyleSheet<'_>) {
        self.element_count += 1;
        write!(self.markup, "<{}", node.tag_name().name()).unwrap();
        for attr in node.attributes() {
            let prefix = match attr.namespace() {
                None => "",
                Some(XLINK_NS) if attr.name() == "href" => "xlink:",
                Some(XML_NS) => "xml:",
                _ => continue,
            };
            let name = attr.name();
            let value = attr.value();
            if name == "style" {
                continue;
            }
            if name == "href" && href_attribute(node) != Some(attr) {
                continue;
            }
            write!(self.markup, " {prefix}{name}=\"").unwrap();
            match name {
                "id" if prefix.is_empty() && !value.is_empty() => self.write_id(value),
                "href" if value.starts_with('#') => self.write_fragment(&value[1..]),
                "fill" | "stroke" | "filter" | "clip-path" | "mask" | "marker" | "marker-start"
                | "marker-mid" | "marker-end" => self.write_css_value(value),
                _ => escape_xml(&mut self.markup, value),
            }
            self.markup.push('"');
        }
        let declarations = matched_declarations(stylesheet, node);
        let inline = unprefixed_attribute(node, "style");
        if !declarations.is_empty() || inline.is_some() {
            self.markup.push_str(" style=\"");
            for declaration in declarations {
                escape_xml(&mut self.markup, declaration.name);
                self.markup.push(':');
                self.write_css_value(declaration.value);
                finish_declaration(&mut self.markup, declaration.important);
            }
            if let Some(inline) = inline {
                self.write_css_value(inline.value());
            }
            self.markup.push('"');
        }
        self.markup.push('>');
    }

    fn write_id(&mut self, id: &str) {
        self.prefix_offsets.push(self.markup.len());
        escape_xml(&mut self.markup, id);
    }

    fn write_fragment(&mut self, id: &str) {
        self.markup.push('#');
        self.references.push((self.markup.len(), id.to_owned()));
        self.write_id(id);
    }

    fn write_css_value(&mut self, mut value: &str) {
        while let Some((before, after)) = value.split_once("url(") {
            escape_xml(&mut self.markup, before);
            self.markup.push_str("url(");
            let Some((url, rest)) = after.split_once(')') else {
                value = after;
                break;
            };
            let content = url.trim();
            let target = content
                .strip_prefix('"')
                .and_then(|quoted| quoted.strip_suffix('"'))
                .or_else(|| {
                    content
                        .strip_prefix('\'')
                        .and_then(|quoted| quoted.strip_suffix('\''))
                })
                .unwrap_or(content);
            if let Some(id) = target.strip_prefix('#') {
                self.write_fragment(id);
            } else {
                escape_xml(&mut self.markup, url);
            }
            self.markup.push(')');
            value = rest;
        }
        escape_xml(&mut self.markup, value);
    }

    fn references_in(&self, range: Range<usize>) -> impl Iterator<Item = &str> {
        let first = self
            .references
            .partition_point(|(offset, _)| *offset < range.start);
        self.references[first..]
            .iter()
            .take_while(move |(offset, _)| *offset < range.end)
            .map(|(_, id)| id.as_str())
    }

    /// Keep the selected definitions, their dependencies, and the ancestor
    /// tags they inherit from. usvg clones just the target subtree of a
    /// `<use>`, so an instance still inherits from its own host.
    fn append_definitions(
        &self,
        output: &mut String,
        prefix: &str,
        targets: Vec<&str>,
    ) -> Option<usize> {
        let mut pending = targets;
        let mut included_definitions = HashSet::new();
        let mut included_ancestors = HashSet::new();
        let mut spans = Vec::new();
        while let Some(id) = pending.pop() {
            if let Some(definition) = self.definitions.get(id)
                && included_definitions.insert(definition.range.start)
            {
                pending.extend(self.references_in(definition.range.clone()));
                spans.push((definition.range.clone(), definition.elements));
                let mut parent = definition.parent;
                while let Some(index) = parent
                    && included_ancestors.insert(index)
                {
                    let ancestor = &self.ancestors[index];
                    pending.extend(self.references_in(ancestor.opening.clone()));
                    spans.push((ancestor.opening.clone(), 1));
                    spans.push((ancestor.closing.clone(), 0));
                    parent = ancestor.parent;
                }
            }
        }
        // When a subtree is selected in full, it covers all ancestor tags
        // and definitions inside that range.
        spans.sort_unstable_by_key(|(range, _)| (range.start, Reverse(range.end)));
        let mut past = 0;
        let mut count = 0;
        for (range, elements) in spans {
            if range.start < past {
                continue;
            }
            let first = self
                .prefix_offsets
                .partition_point(|offset| *offset < range.start);
            let last = self
                .prefix_offsets
                .partition_point(|offset| *offset < range.end);
            if output.len() + range.len() + (last - first) * prefix.len() > MAX_ENCODED_SVG_BYTES {
                return None;
            }
            let mut start = range.start;
            for &offset in &self.prefix_offsets[first..last] {
                output.push_str(&self.markup[start..offset]);
                output.push_str(prefix);
                start = offset;
            }
            output.push_str(&self.markup[start..range.end]);
            past = range.end;
            count += elements;
        }
        Some(count)
    }
}

fn unprefixed_attribute<'a, 'input>(
    node: Node<'a, 'input>,
    name: &str,
) -> Option<Attribute<'a, 'input>> {
    node.attributes()
        .find(|attribute| attribute.name() == name && attribute.namespace().is_none())
}

fn href_attribute<'a, 'input>(node: Node<'a, 'input>) -> Option<Attribute<'a, 'input>> {
    unprefixed_attribute(node, "href").or_else(|| node.attribute_node((XLINK_NS, "href")))
}

fn escape_xml(output: &mut String, value: &str) {
    for character in value.chars() {
        match character {
            '&' => output.push_str("&amp;"),
            '<' => output.push_str("&lt;"),
            '>' => output.push_str("&gt;"),
            '"' => output.push_str("&quot;"),
            '\'' => output.push_str("&apos;"),
            _ => output.push(character),
        }
    }
}

fn document_styles<'a>(xml: &'a Document<'a>) -> StyleSheet<'a> {
    let mut stylesheet = StyleSheet::new();
    for element in xml.descendants().filter(|node| node.has_tag_name("style")) {
        if matches!(element.attribute("type"), None | Some("text/css"))
            && let Some(source) = element.text()
        {
            stylesheet.parse_more(source);
        }
    }
    stylesheet
}

// Match on the source tree, before ID remapping or copying definitions into
// another document. Let usvg handle declaration parsing and inheritance.
fn matched_declarations<'a, 'input>(
    stylesheet: &'a StyleSheet<'input>,
    node: Node<'_, '_>,
) -> Vec<&'a Declaration<'input>> {
    stylesheet
        .rules
        .iter()
        .filter(|rule| rule.selector.matches(&StyleNode(node)))
        .flat_map(|rule| &rule.declarations)
        .collect()
}

fn finish_declaration(markup: &mut String, important: bool) {
    if important {
        markup.push_str(" !important");
    }
    markup.push(';');
}

struct StyleNode<'a, 'input: 'a>(Node<'a, 'input>);

impl simplecss::Element for StyleNode<'_, '_> {
    fn parent_element(&self) -> Option<Self> {
        self.0.parent_element().map(Self)
    }

    fn prev_sibling_element(&self) -> Option<Self> {
        self.0.prev_sibling_element().map(Self)
    }

    fn has_local_name(&self, name: &str) -> bool {
        self.0.has_tag_name(name)
    }

    fn attribute_matches(&self, name: &str, operator: AttributeOperator) -> bool {
        self.0
            .attribute(name)
            .is_some_and(|value| operator.matches(value))
    }

    fn pseudo_class_matches(&self, class: PseudoClass) -> bool {
        matches!(class, PseudoClass::FirstChild) && self.0.prev_sibling_element().is_none()
    }
}

fn isolate_host_styles(
    source: &str,
    xml: &Document<'_>,
    edits: &mut Vec<(Range<usize>, String)>,
) -> Option<()> {
    let stylesheet = document_styles(xml);
    if stylesheet.rules.is_empty() {
        return Some(());
    }

    for node in xml.descendants().filter(Node::is_element) {
        if node.has_tag_name("style") {
            edits.extend(
                node.children()
                    .filter(Node::is_text)
                    .map(|child| (child.range(), String::new())),
            );
            continue;
        }
        let declarations = matched_declarations(&stylesheet, node);
        if declarations.is_empty() {
            continue;
        }
        let style = unprefixed_attribute(node, "style");
        let mut replacement = String::new();
        for declaration in declarations {
            escape_xml(&mut replacement, declaration.name);
            replacement.push(':');
            escape_xml(&mut replacement, declaration.value);
            finish_declaration(&mut replacement, declaration.important);
        }
        if let Some(style) = style {
            escape_xml(&mut replacement, style.value());
            edits.push((style.range_value(), replacement));
        } else {
            let start = node.range().start + 1;
            let name_end = start
                + source.get(start..)?.find(|character: char| {
                    character.is_ascii_whitespace() || matches!(character, '/' | '>')
                })?;
            edits.push((name_end..name_end, format!(" style=\"{replacement}\"")));
        }
    }
    Some(())
}

struct Import<'a> {
    document: &'a SvgUseDocument,
    prefix: String,
    targets: Vec<&'a str>,
}

/// Add imported definitions after the original elements so their style and
/// geometry indices still correspond to the live SVG subtree.
pub fn expand_external_svg_uses(source: &str, targets: &SvgUseTargets) -> Option<(String, usize)> {
    let (xml, _) = parse_svg_xml(source.as_bytes()).ok()?;
    let root = xml.root_element();
    let ids = root
        .descendants()
        .filter_map(|node| unprefixed_attribute(node, "id"))
        .collect::<Vec<_>>();
    let mut imports = Vec::<Import<'_>>::new();
    let mut document_slots = HashMap::new();
    let mut edits = Vec::new();
    let mut next_prefix = 0;
    for (index, node) in root.descendants().filter(Node::is_element).enumerate() {
        let Some((document, id)) = targets.get(&index) else {
            continue;
        };
        if !node.has_tag_name((SVG_NS, "use")) || !document.definitions.contains_key(id) {
            continue;
        }
        let href = href_attribute(node)?;
        let slot = *document_slots
            .entry(Arc::as_ptr(document))
            .or_insert_with(|| {
                let prefix = loop {
                    let prefix = format!("__moli_svg_use_{next_prefix}_");
                    next_prefix += 1;
                    if !ids.iter().any(|id| id.value().starts_with(&prefix)) {
                        break prefix;
                    }
                };
                imports.push(Import {
                    document,
                    prefix,
                    targets: Vec::new(),
                });
                imports.len() - 1
            });
        let import = &mut imports[slot];
        import.targets.push(id);
        let mut href_value = format!("#{}", import.prefix);
        escape_xml(&mut href_value, id);
        edits.push((href.range_value(), href_value));
    }
    if imports.is_empty() {
        return None;
    }
    isolate_host_styles(source, &xml, &mut edits)?;
    // The external documents start with SVG's initial paint values, while
    // the instanced graphics inherit through the host's <use> element.
    let mut definitions = String::from(
        r#"<defs xmlns:xlink="http://www.w3.org/1999/xlink" color="black" fill="black" stroke="none" fill-opacity="1" stroke-opacity="1">"#,
    );
    let mut element_count = 1;
    for import in imports {
        element_count +=
            import
                .document
                .append_definitions(&mut definitions, &import.prefix, import.targets)?;
    }
    definitions.push_str("</defs>");
    let insert = source.rfind("</")?;
    edits.push((insert..insert, definitions));
    edits.sort_unstable_by_key(|(range, _)| range.start);
    let mut rewritten = String::new();
    let mut cursor = 0;
    for (range, value) in edits {
        rewritten.push_str(source.get(cursor..range.start)?);
        rewritten.push_str(&value);
        cursor = range.end;
        if rewritten.len() > MAX_ENCODED_SVG_BYTES {
            return None;
        }
    }
    rewritten.push_str(&source[cursor..]);
    (rewritten.len() <= MAX_ENCODED_SVG_BYTES).then_some((rewritten, element_count))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_sprite_imports_only_the_selected_symbol_and_its_dependencies() {
        const SYMBOLS: usize = 512;
        let path = "M0 0h1v1h-1z ".repeat(33);
        let mut sprite = String::from(
            r##"<svg xmlns="http://www.w3.org/2000/svg"><defs color="red">
            <linearGradient id="base"><stop stop-color="currentColor"/></linearGradient>
            <linearGradient id="color" href="#base"/></defs>"##,
        );
        for index in 0..SYMBOLS {
            write!(
                sprite,
                r#"<symbol id="icon-{index}"><path d="{path}" fill="url(#color)"/></symbol>"#,
            )
            .unwrap();
        }
        sprite.push_str("</svg>");
        assert!(sprite.len() > 200 * 1024);
        let document = Arc::new(SvgUseDocument::from_bytes(sprite.as_bytes()).unwrap());
        let mut expanded_bytes = 0;
        for index in 0..SYMBOLS {
            let id = format!("icon-{index}");
            let source = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg"><use href="sprite.svg#{id}"/></svg>"#,
            );
            let targets = HashMap::from([(1, (document.clone(), id))]);
            let (expanded, added_elements) = expand_external_svg_uses(&source, &targets).unwrap();
            assert_eq!(added_elements, 8);
            assert!(expanded.contains("<defs color=\"red\">"));
            assert!(expanded.contains("fill=\"url(#__moli_svg_use_0_color)\""));
            assert!(expanded.contains("href=\"#__moli_svg_use_0_base\""));
            expanded_bytes += expanded.len();
        }
        assert!(
            expanded_bytes < 512 * 1024,
            "{expanded_bytes} scene XML bytes"
        );
    }
}
