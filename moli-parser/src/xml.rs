use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
    collections::HashMap,
    ops::ControlFlow,
    rc::Rc,
};

use url::Url;
use xml5ever::{
    Attribute as XmlAttribute, ExpandedName as XmlExpandedName, QualName as XmlQualName,
    driver::{XmlParseOpts, parse_document as parse_xml_document},
    interface::{ElementFlags as XmlElementFlags, QuirksMode as XmlQuirksMode},
    tendril::{StrTendril as XmlStrTendril, TendrilSink as XmlTendrilSink},
    tokenizer::XmlTokenizerOpts,
    tree_builder::{NodeOrText as XmlNodeOrText, TreeSink as XmlTreeSinkBase, XmlTreeSink},
};
use xmlparser::{
    ElementEnd as XmlElementEnd, ExternalId as XmlExternalId, Reference as XmlReference,
    Stream as XmlTokenStream, Token as XmlTokenizerToken, Tokenizer as XmlTokenizer,
};

use super::{
    dom_host::ParserDomHost, html_chunks, xml_preprocess::prepare_xml_for_xml5ever,
    xml_tree_viewer::transform_document_to_xml_tree_view,
};
use moli_dom::native::{
    Attribute as NativeAttribute, DomHost, NativeDom, NativeNodeId, Node, ParserConstruction,
};

mod fragment;
pub use fragment::{ParsedXmlFragment, XmlFragmentParseError};

const XML_NAMESPACE: &str = "http://www.w3.org/XML/1998/namespace";
const XMLNS_NAMESPACE: &str = "http://www.w3.org/2000/xmlns/";

// xml5ever tests discard_bom on every feed, even after a script pause.
// Strip at most one initial XML signature before the first feed instead.
pub(super) fn xml_parse_opts() -> XmlParseOpts {
    XmlParseOpts {
        tokenizer: XmlTokenizerOpts {
            discard_bom: false,
            ..XmlTokenizerOpts::default()
        },
        ..XmlParseOpts::default()
    }
}

pub(super) fn without_xml_signature(input: &str) -> &str {
    input.strip_prefix('\u{feff}').unwrap_or(input)
}

#[derive(Debug, Clone, Default)]
pub struct XmlParser;

struct XmlPrepassError {
    detail: String,
    discard_partial_tree: bool,
}

impl XmlPrepassError {
    fn tree(detail: impl Into<String>) -> Self {
        Self {
            detail: detail.into(),
            discard_partial_tree: false,
        }
    }

    fn namespace(detail: impl Into<String>) -> Self {
        Self {
            detail: detail.into(),
            discard_partial_tree: true,
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct XmlParseHandle {
    pub(super) node_id: NativeNodeId,
    pub(super) element_name: Option<Rc<XmlQualName>>,
}

struct XmlDocumentSink<'a> {
    target: RefCell<XmlLiveTreeSinkTarget<'a>>,
    quirks_mode: Cell<XmlQuirksMode>,
}

struct XmlLiveTreeSinkTarget<'a> {
    construction: ParserConstruction,
    dom_host: ParserDomHost<'a>,
    document_handle: NativeNodeId,
}

impl XmlParser {
    pub fn parse(&self, final_url: Url, xml: String) -> NativeDom {
        self.parse_dom_host(final_url, &xml).into_dom()
    }

    /// Parses a top-level XML navigation and applies Chromium's source-tree
    /// presentation when the document has no associated style information.
    /// DOMParser and child-document callers must use the raw parser entry point.
    pub fn parse_top_level_document(&self, final_url: Url, xml: String) -> NativeDom {
        let (host, lexical_error) = self.parse_document(final_url, &xml);
        let document = host.into_dom();
        if lexical_error {
            document
        } else {
            transform_document_to_xml_tree_view(document)
        }
    }

    /// Returns the owned, unstyled document. The source is only borrowed
    /// during tokenization, including the lexical error check.
    pub fn parse_dom_host(&self, final_url: Url, xml: &str) -> DomHost {
        self.parse_document(final_url, xml).0
    }

    fn parse_document(&self, final_url: Url, xml: &str) -> (DomHost, bool) {
        let (target, lexical_error) =
            Self::parse_raw(XmlLiveTreeSinkTarget::new_owned(final_url), xml);
        (target.dom_host.into_owned(), lexical_error)
    }

    /// Use the same recovery and doctype handling as parse_dom_host.
    pub fn parse_raw_into_document(
        &self,
        host: &mut DomHost,
        document: NativeNodeId,
        xml: &str,
    ) -> Option<()> {
        let mut target = XmlLiveTreeSinkTarget::new_borrowed(host, document)?;
        target.construction = ParserConstruction::inert();
        Self::parse_raw(target, xml);
        Some(())
    }

    fn parse_raw<'host>(
        target: XmlLiveTreeSinkTarget<'host>,
        xml: &str,
    ) -> (XmlLiveTreeSinkTarget<'host>, bool) {
        let prepared = prepare_xml_for_xml5ever(xml);
        let xml = prepared.as_ref();
        let sink = XmlDocumentSink::new(target);
        if sink.note_lexical_errors(xml).is_break() {
            return (sink.finish(), true);
        }
        let prepass_error = xml_element_stack_error(xml);
        let mut target = sink.parse_tokens(xml);
        // xml5ever recovers from some mismatched element stacks. DOMParser must
        // expose an XML parsererror document instead of that recovered tree.
        if let Some(error) = prepass_error {
            target.dom_host.push_parse_error(error.detail);
            if error.discard_partial_tree {
                let document_handle = target.document_handle;
                for child in target
                    .dom_host
                    .child_handles(document_handle)
                    .collect::<Vec<_>>()
                {
                    let _ = target.dom_host.remove_child(document_handle, child);
                }
            }
        }
        (target, false)
    }

    /// Parses an inert XML tree directly into an empty XML Document that
    /// already belongs to `dom_host`.
    ///
    /// The mutable borrow is retained by the tree sink for exactly this
    /// synchronous parser call. Script elements remain inert; executable
    /// top-level and child Documents must use `XmlDocumentStream` instead.
    pub fn parse_inert_tree_into_document(
        &self,
        dom_host: &mut DomHost,
        document_handle: NativeNodeId,
        xml: &str,
    ) -> Option<()> {
        let target = XmlLiveTreeSinkTarget::new_borrowed(dom_host, document_handle)?;
        let sink = XmlDocumentSink::new(target);
        let prepared = prepare_xml_for_xml5ever(xml);
        let xml = prepared.as_ref();
        if sink.note_lexical_errors(xml).is_break() {
            sink.finish();
            return Some(());
        }
        // The streaming XML tokenizer does not expand internal DTD entities.
        // Inert documents can resolve them up front through the same tree sink.
        if let Some((name, external_id)) = xmlparser::Tokenizer::from(xml)
            .map_while(Result::ok)
            .take_while(|token| !matches!(token, xmlparser::Token::ElementStart { .. }))
            .find_map(|token| match token {
                xmlparser::Token::DtdStart {
                    name, external_id, ..
                } => Some((name, external_id)),
                _ => None,
            })
        {
            sink.parse_internal_subset(xml, name.as_str(), external_id);
            sink.finish();
            return Some(());
        }
        sink.parse_tokens(xml);
        Some(())
    }
}

type XmlNamespaceBindings = HashMap<String, Vec<String>>;

fn xml_element_stack_error(xml: &str) -> Option<XmlPrepassError> {
    let mut pending_start_name = None;
    let mut pending_used_prefixes = Vec::new();
    let mut pending_declared_prefixes = Vec::new();
    let mut pending_attributes = Vec::new();
    let mut open_elements = Vec::new();
    let mut active_prefixes = HashMap::from([("xml".to_owned(), vec![XML_NAMESPACE.to_owned()])]);

    for token in XmlTokenizer::from(xml) {
        match token {
            Ok(XmlTokenizerToken::ElementStart { prefix, local, .. }) => {
                let prefix = prefix.as_str();
                if !prefix.is_empty() {
                    pending_used_prefixes.push(prefix.to_owned());
                }
                pending_start_name = Some(qualified_xml_name(prefix, local.as_str()));
            }
            Ok(XmlTokenizerToken::Attribute {
                prefix,
                local,
                value,
                ..
            }) => {
                let prefix = prefix.as_str();
                if prefix == "xmlns" || (prefix.is_empty() && local.as_str() == "xmlns") {
                    let Some(namespace) = xml_namespace_attribute_value(value.as_str()) else {
                        return Some(XmlPrepassError::namespace("Invalid XML namespace value"));
                    };
                    let declared_prefix = if prefix == "xmlns" {
                        local.as_str()
                    } else {
                        ""
                    };
                    if !xml_namespace_declaration_is_valid(declared_prefix, &namespace) {
                        return Some(XmlPrepassError::namespace(
                            "Invalid XML namespace declaration",
                        ));
                    }
                    pending_declared_prefixes.push((declared_prefix.to_owned(), namespace));
                } else if !prefix.is_empty() {
                    pending_used_prefixes.push(prefix.to_owned());
                    pending_attributes.push((prefix.to_owned(), local.as_str().to_owned()));
                }
            }
            Ok(XmlTokenizerToken::ElementEnd { end, .. }) => match end {
                end @ (XmlElementEnd::Open | XmlElementEnd::Empty) => {
                    let is_open = matches!(end, XmlElementEnd::Open);
                    let Some(name) = pending_start_name.take() else {
                        return Some(XmlPrepassError::tree(if is_open {
                            "XML start tag is missing a name"
                        } else {
                            "XML empty-element tag is missing a name"
                        }));
                    };
                    for (prefix, namespace) in &pending_declared_prefixes {
                        active_prefixes
                            .entry(prefix.clone())
                            .or_default()
                            .push(namespace.clone());
                    }
                    if let Some(error) = xml_start_namespace_error(
                        &active_prefixes,
                        &pending_used_prefixes,
                        &pending_attributes,
                    ) {
                        return Some(error);
                    }
                    pending_used_prefixes.clear();
                    pending_attributes.clear();
                    if is_open {
                        let prefixes = pending_declared_prefixes
                            .drain(..)
                            .map(|(prefix, _)| prefix)
                            .collect::<Vec<_>>();
                        open_elements.push((name, prefixes));
                    } else {
                        for (prefix, _) in pending_declared_prefixes.drain(..) {
                            pop_xml_namespace_binding(&mut active_prefixes, &prefix);
                        }
                    }
                }
                XmlElementEnd::Close(prefix, local) => {
                    let closing_name = qualified_xml_name(prefix.as_str(), local.as_str());
                    let Some((open_name, declared_prefixes)) = open_elements.pop() else {
                        return Some(XmlPrepassError::tree(format!(
                            "XML end tag </{closing_name}> has no matching start tag"
                        )));
                    };
                    if open_name != closing_name {
                        return Some(XmlPrepassError::tree(format!(
                            "XML end tag </{closing_name}> does not match <{open_name}>"
                        )));
                    }
                    for prefix in declared_prefixes {
                        pop_xml_namespace_binding(&mut active_prefixes, &prefix);
                    }
                }
            },
            Ok(_) => {}
            Err(error) => return Some(XmlPrepassError::tree(error.to_string())),
        }
    }

    if let Some(name) = pending_start_name {
        Some(XmlPrepassError::tree(format!(
            "XML start tag <{name}> is incomplete"
        )))
    } else {
        open_elements
            .last()
            .map(|(name, _)| XmlPrepassError::tree(format!("XML element <{name}> is not closed")))
    }
}

fn xml_namespace_declaration_is_valid(prefix: &str, namespace: &str) -> bool {
    match prefix {
        "xmlns" => false,
        "xml" => namespace == XML_NAMESPACE,
        _ => {
            namespace != XML_NAMESPACE
                && namespace != XMLNS_NAMESPACE
                && (prefix.is_empty() || !namespace.is_empty())
        }
    }
}

fn xml_start_namespace_error(
    namespaces: &XmlNamespaceBindings,
    used_prefixes: &[String],
    attributes: &[(String, String)],
) -> Option<XmlPrepassError> {
    for prefix in used_prefixes {
        if namespaces
            .get(prefix)
            .and_then(|values| values.last())
            .is_none_or(String::is_empty)
        {
            return Some(XmlPrepassError::namespace(format!(
                "XML namespace prefix `{prefix}` is not declared"
            )));
        }
    }
    // xml5ever drops attributes with duplicate expanded names without an
    // error. Validate before that recovery loses their original identities.
    let mut expanded_names = std::collections::HashSet::new();
    for (prefix, local) in attributes {
        let namespace = namespaces
            .get(prefix)
            .and_then(|values| values.last())
            .map(String::as_str)
            .unwrap_or("");
        if !expanded_names.insert((namespace, local)) {
            return Some(XmlPrepassError::namespace(format!(
                "Duplicate XML attribute {{{namespace}}}{local}"
            )));
        }
    }
    None
}

fn pop_xml_namespace_binding(namespaces: &mut XmlNamespaceBindings, prefix: &str) {
    if let Some(values) = namespaces.get_mut(prefix) {
        values.pop();
        if values.is_empty() {
            namespaces.remove(prefix);
        }
    }
}

fn uses_xhtml_entity_dtd(external_id: Option<XmlExternalId<'_>>) -> bool {
    let Some(XmlExternalId::Public(public_id, _)) = external_id else {
        return false;
    };
    // The HTML standard maps these public identifiers to its set of named entities.
    [
        "-//W3C//DTD XHTML 1.0 Transitional//EN",
        "-//W3C//DTD XHTML 1.1//EN",
        "-//W3C//DTD XHTML 1.0 Strict//EN",
        "-//W3C//DTD XHTML 1.0 Frameset//EN",
        "-//W3C//DTD XHTML Basic 1.0//EN",
        "-//W3C//DTD XHTML 1.1 plus MathML 2.0//EN",
        "-//W3C//DTD XHTML 1.1 plus MathML 2.0 plus SVG 1.1//EN",
        "-//W3C//DTD MathML 2.0//EN",
        "-//WAPFORUM//DTD XHTML Mobile 1.0//EN",
        "-//WAPFORUM//DTD XHTML Mobile 1.1//EN",
        "-//WAPFORUM//DTD XHTML Mobile 1.2//EN",
    ]
    .into_iter()
    .any(|known_id| {
        public_id
            .as_str()
            .split_ascii_whitespace()
            .eq(known_id.split(' '))
    })
}

fn validate_xml_references(mut input: &str, allow_xhtml_entities: bool) -> Result<(), String> {
    while let Some(ampersand) = input.find('&') {
        input = &input[ampersand..];
        let mut stream = XmlTokenStream::from(input);
        let reference = stream
            .consume_reference()
            .map_err(|_| "Invalid XML character reference".to_owned())?;
        if let XmlReference::Entity(name) = reference
            && (!allow_xhtml_entities
                || markup5ever::data::NAMED_ENTITIES
                    .get(&input[1..stream.pos()])
                    .is_none_or(|&(codepoint, _)| codepoint == 0))
        {
            return Err(format!("Undeclared XML entity &{name};"));
        }
        input = &input[stream.pos()..];
    }
    Ok(())
}

fn xml_namespace_attribute_value(mut input: &str) -> Option<String> {
    let mut value = String::new();
    while let Some(character) = input.chars().next() {
        if character == '&' {
            let mut stream = XmlTokenStream::from(input);
            let XmlReference::Char(character) = stream.consume_reference().ok()? else {
                return None;
            };
            value.push(character);
            input = &input[stream.pos()..];
        } else {
            input = &input[character.len_utf8()..];
            match character {
                '\r' => {
                    input = input.strip_prefix('\n').unwrap_or(input);
                    value.push(' ');
                }
                '\n' | '\t' => value.push(' '),
                _ => value.push(character),
            }
        }
    }
    Some(value)
}

fn qualified_xml_name(prefix: &str, local_name: &str) -> String {
    if prefix.is_empty() {
        local_name.to_owned()
    } else {
        format!("{prefix}:{local_name}")
    }
}

impl XmlParseHandle {
    pub(super) fn new(node_id: NativeNodeId, element_name: Option<Rc<XmlQualName>>) -> Self {
        Self {
            node_id,
            element_name,
        }
    }
}

impl PartialEq for XmlParseHandle {
    fn eq(&self, other: &Self) -> bool {
        self.node_id == other.node_id
    }
}

impl Eq for XmlParseHandle {}

impl<'a> XmlDocumentSink<'a> {
    fn parse_tokens(self, xml: &str) -> XmlLiveTreeSinkTarget<'a> {
        let mut parser = parse_xml_document(self, xml_parse_opts());
        for chunk in html_chunks(without_xml_signature(xml)) {
            parser.process(XmlStrTendril::from(chunk));
        }
        parser.finish()
    }

    fn parse_internal_subset(
        &self,
        source: &str,
        doctype: &str,
        external_id: Option<xmlparser::ExternalId<'_>>,
    ) {
        let tree = match roxmltree::Document::parse_with_options(
            source,
            roxmltree::ParsingOptions {
                allow_dtd: true,
                nodes_limit: 262_144,
                entity_resolver: None,
            },
        ) {
            Ok(tree) => tree,
            Err(error) => {
                self.parse_error(Cow::Owned(error.to_string()));
                return;
            }
        };
        let (public_id, system_id) = match external_id {
            Some(xmlparser::ExternalId::Public(public, system)) => {
                (public.as_str(), system.as_str())
            }
            Some(xmlparser::ExternalId::System(system)) => ("", system.as_str()),
            None => ("", ""),
        };
        let mut target = self.target.borrow_mut();
        let target = &mut *target;
        target.append_doctype(doctype.into(), public_id.into(), system_id.into());
        let mut parents = vec![(target.document_handle, tree.root().children())];
        while let Some((parent, children)) = parents.last_mut() {
            let parent = *parent;
            let Some(node) = children.next() else {
                let _ = target
                    .construction
                    .finish_children(&mut target.dom_host, parent);
                parents.pop();
                continue;
            };
            let child = match node.node_type() {
                roxmltree::NodeType::Element => {
                    let name = node.tag_name();
                    let namespace = name.namespace().unwrap_or_default();
                    let name = XmlQualName::new(
                        node.lookup_prefix(namespace).map(Into::into),
                        namespace.into(),
                        name.name().into(),
                    );
                    let attrs = node
                        .attributes()
                        .map(|attribute| {
                            let prefix = source[attribute.range_qname()]
                                .split_once(':')
                                .map(|(prefix, _)| prefix.into());
                            XmlAttribute {
                                name: XmlQualName::new(
                                    prefix,
                                    attribute.namespace().unwrap_or_default().into(),
                                    attribute.name().into(),
                                ),
                                value: attribute.value().into(),
                            }
                        })
                        .collect();
                    let child = target.create_element(name, attrs);
                    parents.push((child.node_id, node.children()));
                    child
                }
                roxmltree::NodeType::Text => {
                    target.append(
                        parent,
                        XmlNodeOrText::AppendText(node.text().unwrap_or_default().into()),
                    );
                    continue;
                }
                roxmltree::NodeType::Comment => {
                    target.create_comment(node.text().unwrap_or_default().into())
                }
                roxmltree::NodeType::PI => {
                    let pi = node.pi().expect("processing instruction");
                    target.create_processing_instruction(
                        pi.target.into(),
                        pi.value.unwrap_or_default().into(),
                    )
                }
                roxmltree::NodeType::Root => unreachable!("children of the XML document"),
            };
            target.append(parent, XmlNodeOrText::AppendNode(child));
        }
    }

    /// Stop before tree construction for invalid references or a malformed
    /// prologue. Keep partial trees for other tokenizer errors in the body.
    fn note_lexical_errors(&self, source: &str) -> ControlFlow<()> {
        let mut saw_document_element = false;
        let mut standalone = false;
        let mut allow_xhtml_entities = false;
        for token in XmlTokenizer::from(source) {
            match token {
                Ok(XmlTokenizerToken::ElementStart { .. }) => saw_document_element = true,
                Ok(XmlTokenizerToken::Declaration {
                    standalone: Some(true),
                    ..
                }) => {
                    standalone = true;
                }
                Ok(
                    XmlTokenizerToken::DtdStart { external_id, .. }
                    | XmlTokenizerToken::EmptyDtd { external_id, .. },
                ) => {
                    allow_xhtml_entities = !standalone && uses_xhtml_entity_dtd(external_id);
                }
                Ok(
                    XmlTokenizerToken::Text { text }
                    | XmlTokenizerToken::Attribute { value: text, .. },
                ) => {
                    // Internal entities have already been expanded. xml5ever
                    // accepts the HTML entity table even without a declaration.
                    if let Err(detail) =
                        validate_xml_references(text.as_str(), allow_xhtml_entities)
                    {
                        self.parse_error(Cow::Owned(detail));
                        return ControlFlow::Break(());
                    }
                }
                Err(error) => {
                    self.parse_error(Cow::Owned(error.to_string()));
                    return if saw_document_element {
                        ControlFlow::Continue(())
                    } else {
                        ControlFlow::Break(())
                    };
                }
                Ok(_) => {}
            }
        }
        ControlFlow::Continue(())
    }

    fn new(target: XmlLiveTreeSinkTarget<'a>) -> Self {
        Self {
            target: RefCell::new(target),
            quirks_mode: Cell::new(XmlQuirksMode::NoQuirks),
        }
    }
}

impl XmlLiveTreeSinkTarget<'static> {
    fn new_owned(final_url: Url) -> Self {
        let dom_host = DomHost::from_dom(NativeDom::new_xml(final_url));
        let document_handle = dom_host.document_handle();
        Self {
            construction: ParserConstruction::default(),
            dom_host: ParserDomHost::Owned(Box::new(dom_host)),
            document_handle,
        }
    }
}

impl<'a> XmlLiveTreeSinkTarget<'a> {
    fn new_borrowed(dom_host: &'a mut DomHost, document_handle: NativeNodeId) -> Option<Self> {
        let is_empty_xml_document = dom_host
            .node(document_handle)
            .and_then(Node::as_document)
            .is_some_and(|document| !document.is_html_document())
            && dom_host.child_handles(document_handle).next().is_none();
        if !is_empty_xml_document {
            return None;
        }
        Some(Self {
            construction: ParserConstruction::default(),
            dom_host: ParserDomHost::Borrowed(dom_host),
            document_handle,
        })
    }

    fn document_handle(&self) -> XmlParseHandle {
        XmlParseHandle::new(self.document_handle, None)
    }

    fn create_element(&mut self, name: XmlQualName, attrs: Vec<XmlAttribute>) -> XmlParseHandle {
        let element_name = Rc::new(name.clone());
        let attributes = attrs
            .into_iter()
            .map(|attribute| {
                NativeAttribute::new(
                    attribute.name.local.to_string(),
                    attribute.name.ns.to_string(),
                    attribute
                        .name
                        .prefix
                        .as_ref()
                        .map(|prefix| prefix.to_string()),
                    attribute.value.to_string(),
                )
            })
            .collect::<Vec<_>>();
        let namespace = name.ns.to_string();
        let keep_registry_null = namespace == "http://www.w3.org/1999/xhtml"
            && attributes.iter().any(|attribute| {
                attribute.namespace().is_empty()
                    && attribute.local_name() == "customelementregistry"
            });
        let node_id = self.construction.create_element(
            &mut self.dom_host,
            self.document_handle,
            name.local.to_string(),
            namespace,
            name.prefix.as_ref().map(|prefix| prefix.to_string()),
        );
        self.dom_host
            .add_attrs_if_missing_for_parser(node_id, attributes);
        if keep_registry_null
            && let Some(element) = self
                .dom_host
                .node_mut(node_id)
                .and_then(|node| node.data_mut().as_element_mut())
        {
            element.mark_keep_custom_element_registry_null();
        }
        XmlParseHandle::new(node_id, Some(element_name))
    }

    fn create_comment(&mut self, text: String) -> XmlParseHandle {
        XmlParseHandle::new(
            self.dom_host
                .create_comment_for_document(self.document_handle, &text),
            None,
        )
    }

    fn create_cdata(&mut self, text: String) -> XmlParseHandle {
        XmlParseHandle::new(
            self.dom_host
                .create_cdata_section_for_document(self.document_handle, &text),
            None,
        )
    }

    fn create_processing_instruction(&mut self, target: String, data: String) -> XmlParseHandle {
        XmlParseHandle::new(
            self.dom_host.create_processing_instruction_for_document(
                self.document_handle,
                &target,
                &data,
            ),
            None,
        )
    }

    fn append_text(&mut self, parent_id: NativeNodeId, text: String) {
        if parent_id == self.document_handle && text.trim().is_empty() {
            return;
        }
        self.insert_text_node(parent_id, None, text);
    }

    fn insert_text_node(
        &mut self,
        parent_id: NativeNodeId,
        reference_child: Option<NativeNodeId>,
        text: String,
    ) {
        if parent_id == self.document_handle && text.trim().is_empty() {
            return;
        }
        if text.is_empty() || self.dom_host.node(parent_id).is_none() {
            return;
        }

        if let Some(reference_child) = reference_child {
            if self
                .dom_host
                .node(reference_child)
                .and_then(Node::as_text)
                .is_some()
            {
                if let Some(text_node) = self
                    .dom_host
                    .node_mut(reference_child)
                    .and_then(|node| node.data_mut().as_text_mut())
                {
                    let mut merged = text;
                    merged.push_str(text_node.data());
                    text_node.set_data(merged);
                }
                return;
            }

            if let Some(previous) = self
                .dom_host
                .node(reference_child)
                .and_then(Node::prev_sibling)
                && self
                    .dom_host
                    .node(previous)
                    .and_then(Node::as_text)
                    .is_some()
            {
                if let Some(text_node) = self
                    .dom_host
                    .node_mut(previous)
                    .and_then(|node| node.data_mut().as_text_mut())
                {
                    let mut merged = text_node.data().to_owned();
                    merged.push_str(&text);
                    text_node.set_data(merged);
                }
                return;
            }
        } else if let Some(last_child) = self.dom_host.node(parent_id).and_then(Node::last_child)
            && self
                .dom_host
                .node(last_child)
                .and_then(Node::as_text)
                .is_some()
        {
            if let Some(text_node) = self
                .dom_host
                .node_mut(last_child)
                .and_then(|node| node.data_mut().as_text_mut())
            {
                let mut merged = text_node.data().to_owned();
                merged.push_str(&text);
                text_node.set_data(merged);
            }
            return;
        }

        let text_node = self
            .dom_host
            .create_text_node_for_document(self.document_handle, text);
        if let Some(reference_child) = reference_child {
            let Some(parent) = self
                .dom_host
                .node(reference_child)
                .and_then(Node::parent_node)
            else {
                return;
            };
            let _ = self
                .dom_host
                .insert_before(parent, text_node, Some(reference_child));
        } else {
            let _ = self.dom_host.append_child(parent_id, text_node);
        }
    }

    fn append(&mut self, parent_id: NativeNodeId, child: XmlNodeOrText<XmlParseHandle>) {
        let parent_id = self.template_contents_id(parent_id).unwrap_or(parent_id);
        match child {
            XmlNodeOrText::AppendNode(handle) => {
                if self.is_xml_declaration_processing_instruction(handle.node_id) {
                    return;
                }
                let _ = self.dom_host.append_child(parent_id, handle.node_id);
            }
            XmlNodeOrText::AppendText(text) => self.append_text(parent_id, text.to_string()),
        }
    }

    fn append_before_sibling(
        &mut self,
        sibling_id: NativeNodeId,
        child: XmlNodeOrText<XmlParseHandle>,
    ) {
        let Some(parent_id) = self.dom_host.node(sibling_id).and_then(Node::parent_node) else {
            return;
        };
        match child {
            XmlNodeOrText::AppendNode(handle) => {
                if self.is_xml_declaration_processing_instruction(handle.node_id) {
                    return;
                }
                let _ = self
                    .dom_host
                    .insert_before(parent_id, handle.node_id, Some(sibling_id));
            }
            XmlNodeOrText::AppendText(text) => {
                self.insert_text_node(parent_id, Some(sibling_id), text.to_string());
            }
        }
    }

    fn append_based_on_parent_node(
        &mut self,
        element_id: NativeNodeId,
        prev_element_id: NativeNodeId,
        child: XmlNodeOrText<XmlParseHandle>,
    ) {
        if self
            .dom_host
            .node(element_id)
            .and_then(Node::parent_node)
            .is_some()
        {
            self.append_before_sibling(element_id, child);
        } else {
            self.append(prev_element_id, child);
        }
    }

    fn append_doctype(&mut self, name: String, public_id: String, system_id: String) {
        let doctype = self.dom_host.create_document_type_for_document(
            self.document_handle,
            &name,
            &public_id,
            &system_id,
        );
        let _ = self.dom_host.append_child(self.document_handle, doctype);
    }

    fn is_xml_declaration_processing_instruction(&self, node_id: NativeNodeId) -> bool {
        self.dom_host
            .node(node_id)
            .and_then(Node::as_processing_instruction)
            .is_some_and(|pi| pi.target().eq_ignore_ascii_case("xml"))
    }

    fn template_contents_handle(&self, node_id: NativeNodeId) -> Option<XmlParseHandle> {
        self.dom_host
            .parser_template_contents_handle(node_id)
            .map(|handle| XmlParseHandle::new(handle, None))
    }

    fn template_contents_id(&self, node_id: NativeNodeId) -> Option<NativeNodeId> {
        self.dom_host.parser_template_contents_handle(node_id)
    }

    fn add_attrs_if_missing(&mut self, node_id: NativeNodeId, attrs: Vec<XmlAttribute>) {
        let Some(node) = self.dom_host.node_mut(node_id) else {
            return;
        };
        let Some(element) = node.data_mut().as_element_mut() else {
            return;
        };

        for attribute in attrs {
            let already_exists = element.attributes().iter().any(|existing| {
                existing.namespace() == AsRef::<str>::as_ref(&attribute.name.ns)
                    && existing.local_name() == AsRef::<str>::as_ref(&attribute.name.local)
                    && existing.prefix()
                        == attribute.name.prefix.as_ref().map(|prefix| prefix.as_ref())
            });

            if !already_exists {
                element.set_attribute(
                    attribute.name.local.to_string(),
                    attribute.name.ns.to_string(),
                    attribute.name.prefix.map(|prefix| prefix.to_string()),
                    attribute.value.to_string(),
                );
            }
        }
    }

    fn remove_from_parent(&mut self, node_id: NativeNodeId) {
        let Some(parent_id) = self.dom_host.node(node_id).and_then(Node::parent_node) else {
            return;
        };
        let _ = self.dom_host.remove_child(parent_id, node_id);
    }

    fn reparent_children(&mut self, node_id: NativeNodeId, new_parent_id: NativeNodeId) {
        let child_ids = self.dom_host.child_handles(node_id).collect::<Vec<_>>();
        for child_id in child_ids {
            let _ = self.dom_host.append_child(new_parent_id, child_id);
        }
    }
}

impl<'host> XmlTreeSinkBase for XmlDocumentSink<'host> {
    type Handle = XmlParseHandle;
    type Output = XmlLiveTreeSinkTarget<'host>;
    type ElemName<'a>
        = XmlExpandedName<'a>
    where
        Self: 'a;

    fn finish(self) -> Self::Output {
        let target = self.target.into_inner();
        target.construction.finish();
        target
    }

    fn parse_error(&self, err: Cow<'static, str>) {
        self.target
            .borrow_mut()
            .dom_host
            .push_parse_error(err.into_owned());
    }

    fn get_document(&self) -> Self::Handle {
        self.target.borrow().document_handle()
    }

    fn elem_name<'a>(&'a self, target: &'a Self::Handle) -> Self::ElemName<'a> {
        target
            .element_name
            .as_deref()
            .expect("xml5ever requested the name of a non-element node")
            .expanded()
    }

    fn create_element(
        &self,
        name: XmlQualName,
        attrs: Vec<XmlAttribute>,
        _flags: XmlElementFlags,
    ) -> Self::Handle {
        self.target.borrow_mut().create_element(name, attrs)
    }

    fn create_comment(&self, text: XmlStrTendril) -> Self::Handle {
        self.target.borrow_mut().create_comment(text.to_string())
    }

    fn create_pi(&self, target: XmlStrTendril, data: XmlStrTendril) -> Self::Handle {
        self.target
            .borrow_mut()
            .create_processing_instruction(target.to_string(), data.to_string())
    }

    fn append(&self, parent: &Self::Handle, child: XmlNodeOrText<Self::Handle>) {
        self.target.borrow_mut().append(parent.node_id, child);
    }

    fn append_before_sibling(&self, sibling: &Self::Handle, child: XmlNodeOrText<Self::Handle>) {
        self.target
            .borrow_mut()
            .append_before_sibling(sibling.node_id, child);
    }

    fn append_based_on_parent_node(
        &self,
        element: &Self::Handle,
        prev_element: &Self::Handle,
        child: XmlNodeOrText<Self::Handle>,
    ) {
        self.target.borrow_mut().append_based_on_parent_node(
            element.node_id,
            prev_element.node_id,
            child,
        );
    }

    fn append_doctype_to_document(
        &self,
        name: XmlStrTendril,
        public_id: XmlStrTendril,
        system_id: XmlStrTendril,
    ) {
        self.target.borrow_mut().append_doctype(
            name.to_string(),
            public_id.to_string(),
            system_id.to_string(),
        );
    }

    fn get_template_contents(&self, target: &Self::Handle) -> Self::Handle {
        self.target
            .borrow()
            .template_contents_handle(target.node_id)
            .unwrap_or_else(|| target.clone())
    }

    fn same_node(&self, left: &Self::Handle, right: &Self::Handle) -> bool {
        left == right
    }

    fn pop(&self, node: &Self::Handle) {
        let target = &mut *self.target.borrow_mut();
        target
            .construction
            .finish_children_without_runtime(&mut target.dom_host, node.node_id);
    }

    fn set_quirks_mode(&self, mode: XmlQuirksMode) {
        self.quirks_mode.set(mode);
    }

    fn add_attrs_if_missing(&self, target: &Self::Handle, attrs: Vec<XmlAttribute>) {
        self.target
            .borrow_mut()
            .add_attrs_if_missing(target.node_id, attrs);
    }

    fn remove_from_parent(&self, target: &Self::Handle) {
        self.target.borrow_mut().remove_from_parent(target.node_id);
    }

    fn reparent_children(&self, node: &Self::Handle, new_parent: &Self::Handle) {
        self.target
            .borrow_mut()
            .reparent_children(node.node_id, new_parent.node_id);
    }
}

impl XmlTreeSink for XmlDocumentSink<'_> {
    fn create_cdata(&self, text: XmlStrTendril) -> Self::Handle {
        self.target.borrow_mut().create_cdata(text.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::XmlParser;
    use moli_dom::native::{DomHost, NativeDom, NativeNodeId, Node, NodeType};
    use url::Url;

    #[test]
    fn xml_parser_consumes_one_signature_and_keeps_feff_at_input_boundaries() {
        let url = Url::parse("https://example.test/decoded.xml").unwrap();
        let prefix = "<r title=\"";
        let fill = "a".repeat(crate::STREAM_CHUNK_BYTES - prefix.len());
        let xml = format!("\u{feff}{prefix}{fill}\u{feff}b\">\u{feff}ok</r>");
        let host = XmlParser.parse_dom_host(url.clone(), &xml);
        let mut borrowed = DomHost::from_dom(NativeDom::new_xml(url));
        let document = borrowed.document_handle();
        XmlParser
            .parse_inert_tree_into_document(&mut borrowed, document, &xml)
            .unwrap();
        for host in [&host, &borrowed] {
            assert!(host.dom().parse_errors().is_empty());
            let root = host.dom().document_element_handle().unwrap();
            assert_eq!(
                host.get_attribute(root, "title"),
                Some(format!("{fill}\u{feff}b"))
            );
            assert_eq!(host.text_content(root).as_deref(), Some("\u{feff}ok"));
        }
    }

    #[test]
    fn xml_parser_discards_recovered_tree_after_doctype_error() {
        let url = Url::parse("https://example.test/doctype.xml").unwrap();
        let invalid = XmlParser.parse(
            url.clone(),
            concat!(
                "<!DOCTYPE html PUBLIC \"-//W3C//DTD XHTML 1.0 Strict//EN\">",
                "<html><div id=\"test\"/></html>"
            )
            .to_owned(),
        );
        assert!(!invalid.parse_errors().is_empty());
        assert!(
            invalid
                .child_ids(invalid.document_node_id())
                .all(|child| !invalid.node(child).is_some_and(Node::is_element))
        );

        let mut host = DomHost::from_dom(NativeDom::new_html(url.clone()));
        let document = host.create_detached_xml_document();
        XmlParser
            .parse_inert_tree_into_document(
                &mut host,
                document,
                "<!DOCTYPE html PUBLIC \"public\"><html><div/></html>",
            )
            .unwrap();
        assert!(host.child_handles(document).next().is_none());
        assert!(!host.snapshot_document().parse_errors().is_empty());

        for system_id in ["", "x"] {
            let valid = XmlParser.parse(
                url.clone(),
                format!(
                    "<!DOCTYPE html PUBLIC \"-//W3C//DTD XHTML 1.0 Strict//EN\" \"{system_id}\"><html/>"
                ),
            );
            assert!(
                valid.parse_errors().is_empty(),
                "system ID `{system_id}` should be accepted: {:?}",
                valid.parse_errors()
            );
        }
    }

    #[test]
    fn xml_parser_rejects_malformed_attributes_without_rejecting_distinct_namespaces() {
        let prologue = "<html xmlns='http://www.w3.org/1999/xhtml' xml:lang='en' lang='en'><body>";
        for fragment in [
            "<span novalue/>",
            "<span =\"noattr\"/>",
            "<span xmlns:='urn:test'/>",
            "<span data-test=testing/>",
            "<8:test xmlns:8='urn:test'/>",
            "<span xmlns:p1 xmlns:p2='urn:test'/>",
        ] {
            for source in [
                fragment.to_owned(),
                format!("{prologue}{fragment}</body></html>"),
            ] {
                let dom = XmlParser.parse(
                    Url::parse("https://xml.test/malformed.xml").unwrap(),
                    source.clone(),
                );
                assert!(
                    !dom.parse_errors().is_empty(),
                    "{source} must report malformed XML"
                );
            }
        }
        let valid = format!(
            "{prologue}<span data-test='testing' xmlns:p='urn:test' p:attr='x'/></body></html>"
        );
        let dom = XmlParser.parse(Url::parse("https://xml.test/valid.xml").unwrap(), valid);
        assert!(dom.parse_errors().is_empty(), "{:?}", dom.parse_errors());
    }

    #[test]
    fn xml_numeric_references_follow_xml_chars_without_html_replacements() {
        for unit in [
            0x9, 0xa, 0xd, 0x20, 0x7f, 0x80, 0x85, 0x91, 0x9f, 0xd7ff, 0xe000, 0xfdd0, 0xfdef,
            0xfffd, 0x10000, 0x1fffe, 0x1ffff, 0x10ffff,
        ] {
            let expected = char::from_u32(unit).unwrap().to_string();
            for reference in [format!("&#{unit};"), format!("&#x{unit:X};")] {
                for quote in ['\'', '"'] {
                    let source = format!(
                        "<root xmlns:p='urn:test' p:v={quote}{reference}{quote}>{reference}</root>"
                    );
                    let dom = XmlParser.parse(
                        Url::parse("https://xml.test/character-reference.xml").unwrap(),
                        source.clone(),
                    );
                    assert!(
                        dom.parse_errors().is_empty(),
                        "{source}: {:?}",
                        dom.parse_errors()
                    );
                    let root = dom.document_element_node_id().unwrap();
                    let element = dom.node(root).and_then(Node::as_element).unwrap();
                    let attribute = element
                        .attributes()
                        .iter()
                        .find(|attribute| attribute.namespace() == "urn:test")
                        .unwrap();
                    assert_eq!(attribute.value(), expected, "{source}");
                    assert_eq!(
                        dom.text_content(root).as_deref(),
                        Some(expected.as_str()),
                        "{source}"
                    );
                }
            }
        }
    }

    #[test]
    fn xml_numeric_references_reject_values_outside_xml_char() {
        for value in [
            "0",
            "1",
            "8",
            "11",
            "12",
            "14",
            "31",
            "55296",
            "57343",
            "65534",
            "65535",
            "1114112",
            "999999999999999999999999999999999999",
        ] {
            for source in [
                format!("<root v='&#{value};'/>"),
                format!("<root>&#{value};</root>"),
            ] {
                let dom = XmlParser.parse(
                    Url::parse("https://xml.test/invalid-character-reference.xml").unwrap(),
                    source.clone(),
                );
                assert!(!dom.parse_errors().is_empty(), "{source}");
            }
        }
    }

    #[test]
    fn xml_named_references_require_a_declaration() {
        let url = Url::parse("https://xml.test/entities.xml").unwrap();
        let xhtml_doctype = "<!DOCTYPE root PUBLIC '-//W3C//DTD XHTML 1.0 Strict//EN' 'x'>";

        for source in [
            "<root>&times;</root>".to_owned(),
            "<root value='&times;'/>".to_owned(),
            "<root>missing &amp</root>".to_owned(),
            "<!DOCTYPE root SYSTEM 'x'><root>&times;</root>".to_owned(),
            format!("{xhtml_doctype}<root>&missing;</root>"),
            format!("<?xml version='1.0' standalone='yes'?>{xhtml_doctype}<root>&times;</root>"),
        ] {
            let dom = XmlParser.parse(url.clone(), source.clone());
            assert!(!dom.parse_errors().is_empty(), "{source}");
        }

        for source in [
            "<root value='&apos;&gt;'>&amp;&lt;&quot;&#215;</root>".to_owned(),
            "<root><![CDATA[&times;]]><!--&times;--><?literal &times;?></root>".to_owned(),
            "<!DOCTYPE root [<!ENTITY times 'value'>]><root value='&times;'>&times;</root>"
                .to_owned(),
            format!("{xhtml_doctype}<root value='&times;'>&times;</root>"),
            "<!DOCTYPE root PUBLIC ' -//W3C//DTD XHTML\n 1.0 Strict//EN ' 'x'><root>&times;</root>"
                .to_owned(),
        ] {
            let dom = XmlParser.parse(url.clone(), source.clone());
            assert!(
                dom.parse_errors().is_empty(),
                "{source}: {:?}",
                dom.parse_errors()
            );
        }
    }

    #[test]
    fn xml_style_children_finish_at_close() {
        for namespace in ["http://www.w3.org/1999/xhtml", "http://www.w3.org/2000/svg"] {
            let document = XmlParser.parse(
                Url::parse("https://example.test/style.xml").unwrap(),
                format!("<style xmlns='{namespace}'>p {{ color: blue; }}</style>"),
            );
            let root = document.document_element_node_id().unwrap();
            assert!(
                !document
                    .node(root)
                    .and_then(Node::as_element)
                    .unwrap()
                    .style_children_parsing()
            );
        }
    }

    #[test]
    fn xml_parser_records_unclosed_and_mismatched_elements() {
        for (index, source) in [
            "<root>",
            "<root><child></root>",
            "<root></other>",
            "</root>",
        ]
        .into_iter()
        .enumerate()
        {
            let dom = XmlParser.parse(
                Url::parse(&format!("https://example.test/invalid-{index}.xml")).unwrap(),
                source.to_owned(),
            );
            assert!(
                !dom.parse_errors().is_empty(),
                "source `{source}` should be rejected"
            );
        }

        for (index, source) in ["<root/>", "<root><child/></root>"].into_iter().enumerate() {
            let dom = XmlParser.parse(
                Url::parse(&format!("https://example.test/valid-{index}.xml")).unwrap(),
                source.to_owned(),
            );
            assert!(
                dom.parse_errors().is_empty(),
                "source `{source}`: {:?}",
                dom.parse_errors()
            );
        }

        let declared = XmlParser.parse(
            Url::parse("https://example.test/declared-prefix.xml").unwrap(),
            "<x:root xmlns:x='urn:test' x:value='ok'/>".to_owned(),
        );
        assert!(declared.parse_errors().is_empty());

        let undeclared = XmlParser.parse(
            Url::parse("https://example.test/undeclared-prefix.xml").unwrap(),
            "<root x:value='invalid'/>".to_owned(),
        );
        assert!(!undeclared.parse_errors().is_empty());
        assert!(
            undeclared
                .child_ids(undeclared.document_node_id())
                .all(|child| !undeclared.node(child).is_some_and(Node::is_element))
        );
    }

    #[test]
    fn xml_attribute_defaults_participate_in_namespace_resolution() {
        let dom = XmlParser.parse(
            Url::parse("https://example.test/attrs.xml").unwrap(),
            concat!(
                "<!DOCTYPE r [<!ATTLIST r xmlns CDATA 'urn:default' xmlns:p CDATA 'urn:declared' ",
                "p:value CDATA 'default' value CDATA 'plain'>]>",
                "<r xmlns:p='urn:explicit' value='given'/>",
            )
            .to_owned(),
        );
        assert!(dom.parse_errors().is_empty(), "{:?}", dom.parse_errors());
        let root = dom
            .node(document_element(&dom))
            .unwrap()
            .as_element()
            .unwrap();
        assert_eq!(root.namespace(), "urn:default");
        assert_eq!(root.attribute("value"), Some("given"));
        let value = root
            .attributes()
            .iter()
            .find(|attr| attr.name() == "p:value")
            .unwrap();
        assert_eq!(value.namespace(), "urn:explicit");
        assert_eq!(value.value(), "default");
    }

    #[test]
    fn xml_parser_preserves_namespace_declarations_as_dom_attributes() {
        let dom = XmlParser.parse(
            Url::parse("https://example.test/catalog.xml").unwrap(),
            concat!(
                "<catalog data-before='1' xmlns='urn:catalog&amp;items' ",
                "data-middle='2' xmlns:m='urn:meta' data-after='3'>",
                "<m:item xmlns='urn:nested'/>",
                "</catalog>"
            )
            .to_owned(),
        );
        let root = document_element(&dom);
        let root_attributes = dom
            .node(root)
            .and_then(Node::as_element)
            .expect("catalog element")
            .attributes();

        assert_eq!(
            root_attributes
                .iter()
                .map(|attribute| attribute.name())
                .collect::<Vec<_>>(),
            [
                "data-before",
                "xmlns",
                "data-middle",
                "xmlns:m",
                "data-after"
            ]
        );
        assert_eq!(
            root_attributes[1].namespace(),
            "http://www.w3.org/2000/xmlns/"
        );
        assert_eq!(root_attributes[1].prefix(), None);
        assert_eq!(root_attributes[1].local_name(), "xmlns");
        assert_eq!(root_attributes[1].value(), "urn:catalog&items");
        assert_eq!(
            root_attributes[3].namespace(),
            "http://www.w3.org/2000/xmlns/"
        );
        assert_eq!(root_attributes[3].prefix(), Some("xmlns"));
        assert_eq!(root_attributes[3].local_name(), "m");
        assert_eq!(root_attributes[3].value(), "urn:meta");

        let child = dom
            .child_ids(root)
            .find(|node_id| dom.node(*node_id).is_some_and(Node::is_element))
            .expect("nested item element");
        let child_attributes = dom
            .node(child)
            .and_then(Node::as_element)
            .expect("nested item")
            .attributes();
        assert_eq!(child_attributes.len(), 1);
        assert_eq!(child_attributes[0].name(), "xmlns");
        assert_eq!(child_attributes[0].value(), "urn:nested");
    }

    #[test]
    fn xml_parser_finishes_styles_in_owned_and_borrowed_documents() {
        let url = Url::parse("https://example.test/style.xml").unwrap();
        for namespace in ["http://www.w3.org/1999/xhtml", "http://www.w3.org/2000/svg"] {
            for ending in [
                "/>",
                "><![CDATA[body { color: red; }]]></style>",
                ">body { color: red; }",
            ] {
                let source = format!("<style xmlns='{namespace}'{ending}");
                let parsed = XmlParser.parse(url.clone(), source.clone());
                let style = document_element(&parsed);
                assert!(
                    !parsed
                        .node(style)
                        .and_then(Node::as_element)
                        .unwrap()
                        .style_children_parsing(),
                    "owned XML parse must finish style children: {source}"
                );

                let mut host = DomHost::from_dom(NativeDom::new_html(url.clone()));
                let document = host.create_detached_xml_document();
                XmlParser
                    .parse_inert_tree_into_document(&mut host, document, &source)
                    .unwrap();
                let style = host.child_handles(document).next().unwrap();
                assert!(
                    !host.is_style_element_parsing_children(style),
                    "borrowed XML parse must finish style children: {source}"
                );
            }
        }
    }

    #[test]
    fn xml_parser_populates_an_existing_xml_document_with_exact_node_owners() {
        let parser = XmlParser;
        let mut host = DomHost::from_dom(NativeDom::new_html(
            Url::parse("https://parent.example.test/").unwrap(),
        ));
        let parent_document = host.document_handle();
        let child_url = Url::parse("https://child.example.test/document.xml").unwrap();
        let child_document = host.create_detached_xml_document_with_url(child_url.clone());

        parser
            .parse_inert_tree_into_document(
                &mut host,
                child_document,
                concat!(
                    "<?before data?>",
                    "<!DOCTYPE root>",
                    "<root xmlns:h='http://www.w3.org/1999/xhtml'>",
                    "<child attr='value'>text<![CDATA[cdata]]><!--comment--></child>",
                    "<h:script />",
                    "</root>"
                ),
            )
            .expect("empty XML document accepts a direct inert parse");

        assert_eq!(host.child_handles(parent_document).count(), 0);
        let mut descendants = Vec::new();
        collect_descendants(&host, child_document, &mut descendants);
        let script_handle = descendants
            .iter()
            .copied()
            .find(|node_id| {
                host.node(*node_id)
                    .is_some_and(|node| node.is_html_element_named("script"))
            })
            .expect("XHTML script element");
        assert_eq!(
            host.node(script_handle).and_then(Node::owner_document),
            Some(child_document)
        );
        assert_eq!(
            host.node(child_document)
                .and_then(Node::as_document)
                .map(|document| document.url()),
            Some(&child_url)
        );

        assert!(
            descendants
                .iter()
                .all(|node_id| host.node(*node_id).and_then(Node::owner_document)
                    == Some(child_document))
        );
        for expected in [
            NodeType::ProcessingInstruction,
            NodeType::DocumentType,
            NodeType::Element,
            NodeType::Text,
            NodeType::CDataSection,
            NodeType::Comment,
        ] {
            assert!(descendants.iter().any(|node_id| {
                host.node(*node_id)
                    .is_some_and(|node| node.node_type() == expected)
            }));
        }
    }

    #[test]
    fn xml_parser_rejects_html_and_nonempty_document_targets() {
        let parser = XmlParser;
        let mut host = DomHost::from_dom(NativeDom::new_html(
            Url::parse("https://example.test/").unwrap(),
        ));
        let html_document = host.document_handle();

        assert!(
            parser
                .parse_inert_tree_into_document(&mut host, html_document, "<root />")
                .is_none()
        );
        assert_eq!(host.child_handles(html_document).count(), 0);

        let xml_document = host.create_detached_xml_document();
        assert!(
            parser
                .parse_inert_tree_into_document(&mut host, xml_document, "<root />")
                .is_some()
        );
        let children_before_retry = host.child_handles(xml_document).collect::<Vec<_>>();
        assert!(
            parser
                .parse_inert_tree_into_document(&mut host, xml_document, "<replacement />")
                .is_none()
        );
        assert_eq!(
            host.child_handles(xml_document).collect::<Vec<_>>(),
            children_before_retry
        );
    }

    #[test]
    fn xml_parser_existing_document_html_template_uses_an_independent_inert_owner() {
        let parser = XmlParser;
        let mut host = DomHost::from_dom(NativeDom::new_html(
            Url::parse("https://parent.example.test/").unwrap(),
        ));
        let child_url = Url::parse("https://child.example.test/document.xml").unwrap();
        let child_document = host.create_detached_xml_document_with_url(child_url.clone());

        parser
            .parse_inert_tree_into_document(
                &mut host,
                child_document,
                concat!(
                    "<root>",
                    "<template xmlns='http://www.w3.org/1999/xhtml'><span /></template>",
                    "</root>"
                ),
            )
            .expect("empty XML document accepts a direct parse");

        let root = host
            .child_handles(child_document)
            .find(|node_id| host.node(*node_id).is_some_and(Node::is_element))
            .expect("document element");
        let template = host
            .child_handles(root)
            .find(|node_id| {
                host.node(*node_id)
                    .is_some_and(|node| node.is_html_element_named("template"))
            })
            .expect("HTML template element");
        let contents = host
            .node(template)
            .and_then(Node::as_element)
            .and_then(|element| element.template_contents())
            .expect("template contents");
        let inert_document = host
            .node(contents)
            .and_then(Node::owner_document)
            .expect("template contents owner document");

        assert_ne!(inert_document, host.document_handle());
        assert_ne!(inert_document, child_document);
        let inert = host
            .node(inert_document)
            .and_then(Node::as_document)
            .unwrap();
        assert_eq!(inert.url().as_str(), "about:blank");
        assert_eq!(inert.base_url().as_str(), "about:blank");
        assert!(!inert.is_html_document());
        assert_eq!(
            host.node(child_document)
                .and_then(Node::as_document)
                .map(|document| document.url()),
            Some(&child_url)
        );
        let peer = host.create_element_without_attributes_for_document(
            child_document,
            "template".into(),
            "http://www.w3.org/1999/xhtml".into(),
            None,
        );
        let peer_contents = host
            .node(peer)
            .and_then(Node::as_element)
            .and_then(|element| element.template_contents())
            .unwrap();
        assert_eq!(
            host.owner_document_handle(peer_contents),
            Some(inert_document)
        );
    }

    fn collect_descendants(
        host: &DomHost,
        parent: NativeNodeId,
        descendants: &mut Vec<NativeNodeId>,
    ) {
        for child in host.child_handles(parent).collect::<Vec<_>>() {
            descendants.push(child);
            collect_descendants(host, child, descendants);
        }
    }

    #[test]
    fn xml_parser_preserves_cdata_section_nodes() {
        let parser = XmlParser;
        let dom = parser.parse(
            Url::parse("https://example.test/xml").unwrap(),
            "<foo>CDATA section: <![CDATA[ < > & ]]>.</foo>".to_owned(),
        );
        let document = dom.document_node_id();
        let root = dom
            .child_ids(document)
            .find(|node_id| dom.node(*node_id).is_some_and(|node| node.is_element()))
            .expect("document element");
        let children = dom.child_ids(root).collect::<Vec<_>>();

        assert_eq!(children.len(), 3);
        assert_eq!(
            dom.node(children[0]).map(|node| node.node_type()),
            Some(NodeType::Text)
        );
        assert_eq!(
            dom.node(children[1]).map(|node| node.node_type()),
            Some(NodeType::CDataSection)
        );
        assert_eq!(
            dom.node(children[1])
                .and_then(|node| node.as_cdata_section())
                .map(|cdata| cdata.data()),
            Some(" < > & ")
        );
        assert_eq!(
            dom.node(children[2]).map(|node| node.node_type()),
            Some(NodeType::Text)
        );
    }

    #[test]
    fn xml_parser_puts_only_html_template_children_in_template_contents() {
        let parser = XmlParser;
        let html_dom = parser.parse(
            Url::parse("https://example.test/html-template.xml").unwrap(),
            "<template xmlns='http://www.w3.org/1999/xhtml'><test/></template>".to_owned(),
        );
        let html_template = document_element(&html_dom);
        let html_contents = html_dom
            .node(html_template)
            .and_then(Node::as_element)
            .and_then(|element| element.template_contents())
            .expect("HTML template contents");

        assert_eq!(html_dom.child_ids(html_template).count(), 0);
        assert_eq!(
            html_dom
                .child_ids(html_contents)
                .next()
                .and_then(|child| html_dom.node(child))
                .and_then(Node::as_element)
                .map(|element| element.local_name()),
            Some("test")
        );

        for (url, xml) in [
            (
                "https://example.test/no-namespace-template.xml",
                "<template><test/></template>",
            ),
            (
                "https://example.test/svg-template.xml",
                "<template xmlns='http://www.w3.org/2000/svg'><test/></template>",
            ),
        ] {
            let dom = parser.parse(Url::parse(url).unwrap(), xml.to_owned());
            let template = document_element(&dom);
            assert!(
                dom.node(template)
                    .and_then(Node::as_element)
                    .and_then(|element| element.template_contents())
                    .is_none()
            );
            assert_eq!(
                dom.child_ids(template)
                    .next()
                    .and_then(|child| dom.node(child))
                    .and_then(Node::as_element)
                    .map(|element| element.local_name()),
                Some("test")
            );
        }
    }

    #[test]
    fn xml_parser_preserves_cdata_inside_html_template_contents() {
        let parser = XmlParser;
        let dom = parser.parse(
            Url::parse("https://example.test/html-template-cdata.xml").unwrap(),
            concat!(
                "<template xmlns='http://www.w3.org/1999/xhtml'>",
                "<![CDATA[top-level]]>",
                "<test><![CDATA[nested]]></test>",
                "</template>"
            )
            .to_owned(),
        );
        let template = document_element(&dom);
        let contents = dom
            .node(template)
            .and_then(Node::as_element)
            .and_then(|element| element.template_contents())
            .expect("HTML template contents");
        let content_children = dom.child_ids(contents).collect::<Vec<_>>();

        assert_eq!(content_children.len(), 2);
        assert_eq!(
            dom.node(content_children[0])
                .and_then(Node::as_cdata_section)
                .map(|cdata| cdata.data()),
            Some("top-level")
        );
        assert_eq!(
            dom.node(content_children[1])
                .and_then(Node::as_element)
                .map(|element| element.local_name()),
            Some("test")
        );
        assert_eq!(
            dom.child_ids(content_children[1])
                .next()
                .and_then(|child| dom.node(child))
                .and_then(Node::as_cdata_section)
                .map(|cdata| cdata.data()),
            Some("nested")
        );
    }

    fn document_element(dom: &moli_dom::native::NativeDom) -> moli_dom::native::NativeNodeId {
        dom.child_ids(dom.document_node_id())
            .find(|node_id| dom.node(*node_id).is_some_and(|node| node.is_element()))
            .expect("document element")
    }
}
