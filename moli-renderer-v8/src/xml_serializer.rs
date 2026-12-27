use std::collections::{HashMap, HashSet};

use crate::{
    dom::native::{DomHost, Element, NativeNodeId, NodeType},
    native_bridge::NativeNodeReference,
    web_api_interfaces, webidl,
};

use super::util::{throw_type_error, v8_string, v8_string_from_utf16_units};

const VOID_HTML: &[&str] = &[
    "area", "base", "basefont", "bgsound", "br", "col", "embed", "frame", "hr", "img", "input",
    "keygen", "link", "menuitem", "meta", "param", "source", "track", "wbr",
];
const HTML_NAMESPACE: &str = "http://www.w3.org/1999/xhtml";
const XML_NAMESPACE: &str = "http://www.w3.org/XML/1998/namespace";
const XMLNS_NAMESPACE: &str = "http://www.w3.org/2000/xmlns/";

pub(super) use moli_webapi::constructors::xml_serializer_constructor_callback;

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "XMLSerializer.serializeToString")]
struct SerializeToStringArgs<'s> {
    #[webidl(required, interface = web_api_interfaces::Node)]
    root: v8::Local<'s, v8::Object>,
}

pub(super) fn xml_serializer_serialize_to_string_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<SerializeToStringArgs>(scope, &args) else {
        return;
    };
    let Some(node) = NativeNodeReference::from_object(scope, parsed.root) else {
        throw_type_error(scope, "The Node has no native identity.");
        return;
    };
    let serialized = match node {
        NativeNodeReference::Tree { node, .. } => {
            // The reference resolves the owning host for this callback.
            let runtime = unsafe { &*node.runtime_ptr };
            let output = serialize_native_handle(runtime.dom_host(), node.handle);
            v8_string(scope, &output)
        }
        NativeNodeReference::Attr(attr) => {
            let value = attr.value(scope);
            let units = value.utf16_units();
            let mut output = Vec::with_capacity(units.len());
            for &unit in units.iter() {
                if let Some(escape) = char::from_u32(u32::from(unit)).and_then(attribute_escape) {
                    output.extend(escape.encode_utf16());
                } else {
                    output.push(unit);
                }
            }
            v8_string_from_utf16_units(scope, &output)
        }
    };
    if let Some(serialized) = serialized {
        rv.set(serialized.into());
    } else {
        rv.set(v8::String::empty(scope).into());
    }
}

#[derive(Clone, Debug)]
struct NamespaceContext {
    default_namespace: String,
    // Candidate order survives rebinding, but only the current binding can
    // authorize reuse. Each element clones both maps to keep sibling scopes apart.
    prefixes: HashMap<String, Vec<String>>,
    bindings: HashMap<String, String>,
}

impl Default for NamespaceContext {
    fn default() -> Self {
        Self {
            default_namespace: String::new(),
            prefixes: HashMap::from([(XML_NAMESPACE.to_owned(), vec!["xml".to_owned()])]),
            bindings: HashMap::from([("xml".to_owned(), XML_NAMESPACE.to_owned())]),
        }
    }
}

impl NamespaceContext {
    fn add_prefix(&mut self, namespace: &str, prefix: &str) {
        self.bindings
            .insert(prefix.to_owned(), namespace.to_owned());
        self.prefixes
            .entry(namespace.to_owned())
            .or_default()
            .push(prefix.to_owned());
    }

    fn preferred_prefix(&self, namespace: &str, preferred: Option<&str>) -> Option<String> {
        let candidates = self.prefixes.get(namespace)?;
        if let Some(preferred) = preferred
            && self.contains_prefix(namespace, preferred)
        {
            return Some(preferred.to_owned());
        }
        candidates
            .iter()
            .rev()
            .find(|prefix| self.contains_prefix(namespace, prefix))
            .cloned()
    }

    fn contains_prefix(&self, namespace: &str, prefix: &str) -> bool {
        self.bindings
            .get(prefix)
            .is_some_and(|binding| binding == namespace)
    }
}

#[derive(Debug)]
pub(crate) struct XmlSerializationError;

struct XmlMarkup {
    next_generated_prefix: usize,
    require_well_formed: bool,
}

impl XmlMarkup {
    fn new(require_well_formed: bool) -> Self {
        Self {
            next_generated_prefix: 1,
            require_well_formed,
        }
    }

    fn namespace_declaration(
        &self,
        output: &mut String,
        name: &str,
        namespace: &str,
    ) -> Result<(), XmlSerializationError> {
        if self.require_well_formed && !namespace.chars().all(is_xml_char) {
            return Err(XmlSerializationError);
        }
        write_attribute(output, name, namespace);
        Ok(())
    }
}

fn is_xml_char(character: char) -> bool {
    matches!(character as u32, 0x9 | 0xa | 0xd | 0x20..=0xd7ff | 0xe000..=0xfffd | 0x10000..=0x10ffff)
}

pub(crate) fn serialize_native_handle(dom_host: &DomHost, handle: NativeNodeId) -> String {
    serialize_handle(dom_host, handle, false).expect("XMLSerializer permits non-well-formed markup")
}

pub(crate) fn serialize_native_outer_html(
    dom_host: &DomHost,
    handle: NativeNodeId,
) -> Result<String, XmlSerializationError> {
    serialize_handle(dom_host, handle, true)
}

fn serialize_handle(
    dom_host: &DomHost,
    handle: NativeNodeId,
    require_well_formed: bool,
) -> Result<String, XmlSerializationError> {
    let mut output = String::new();
    serialize_native_node(
        dom_host,
        handle,
        &NamespaceContext::default(),
        &mut XmlMarkup::new(require_well_formed),
        &mut output,
    )?;
    Ok(output)
}

pub(crate) fn serialize_native_inner_html(
    dom_host: &DomHost,
    handle: NativeNodeId,
) -> Result<String, XmlSerializationError> {
    let child_container = dom_host
        .node(handle)
        .and_then(|node| node.as_element())
        .and_then(Element::template_contents)
        .unwrap_or(handle);
    let mut output = String::new();
    serialize_native_children(
        dom_host,
        child_container,
        &NamespaceContext::default(),
        &mut XmlMarkup::new(true),
        &mut output,
    )?;
    Ok(output)
}

fn serialize_native_node(
    dom_host: &DomHost,
    handle: NativeNodeId,
    namespace_context: &NamespaceContext,
    markup: &mut XmlMarkup,
    output: &mut String,
) -> Result<(), XmlSerializationError> {
    let Some(node) = dom_host.node(handle) else {
        return Ok(());
    };
    match node.node_type() {
        NodeType::Element => {
            serialize_native_element(dom_host, handle, namespace_context, markup, output)?
        }
        NodeType::Text => write_escaped_text(output, node.data_value().unwrap_or_default()),
        NodeType::CDataSection => {
            output.push_str("<![CDATA[");
            output.push_str(node.data_value().unwrap_or_default());
            output.push_str("]]>");
        }
        NodeType::ProcessingInstruction => write_processing_instruction(
            output,
            node.target().unwrap_or_default(),
            node.data_value().unwrap_or_default(),
        ),
        NodeType::Comment => {
            output.push_str("<!--");
            output.push_str(node.data_value().unwrap_or_default());
            output.push_str("-->");
        }
        NodeType::Document | NodeType::DocumentFragment => {
            serialize_native_children(dom_host, handle, namespace_context, markup, output)?
        }
        NodeType::DocumentType => {
            if let Some(doctype) = node.as_document_type() {
                write_document_type(
                    output,
                    doctype.name(),
                    doctype.public_id(),
                    doctype.system_id(),
                );
            }
        }
    }
    Ok(())
}

fn serialize_native_children(
    dom_host: &DomHost,
    handle: NativeNodeId,
    namespace_context: &NamespaceContext,
    markup: &mut XmlMarkup,
    output: &mut String,
) -> Result<(), XmlSerializationError> {
    for child in dom_host.child_handles(handle) {
        serialize_native_node(dom_host, child, namespace_context, markup, output)?;
    }
    Ok(())
}

fn serialize_native_element(
    dom_host: &DomHost,
    handle: NativeNodeId,
    parent_namespace_context: &NamespaceContext,
    markup: &mut XmlMarkup,
    output: &mut String,
) -> Result<(), XmlSerializationError> {
    let Some(element) = dom_host.node(handle).and_then(|node| node.as_element()) else {
        return Ok(());
    };
    let namespace = element.namespace();
    let original_prefix = element.prefix().filter(|prefix| !prefix.is_empty());
    let local_name = element.local_name();
    let mut namespace_context = parent_namespace_context.clone();
    let (local_default_namespace, local_prefixes) =
        record_namespace_information(element, &mut namespace_context);
    // Declaration emission and prefix use are different: the element name and
    // earlier attributes must not have their bindings overwritten by a later
    // attribute, even when the prefix was originally inherited.
    let mut occupied_prefixes: HashSet<_> = local_prefixes.keys().cloned().collect();
    let mut inherited_namespace = parent_namespace_context.default_namespace.clone();
    let mut ignore_namespace_definition_attribute = false;
    let mut serialized_attributes = String::new();

    let tag = if inherited_namespace == namespace {
        if local_default_namespace.is_some() {
            ignore_namespace_definition_attribute = true;
        }
        if namespace == XML_NAMESPACE {
            occupied_prefixes.insert("xml".to_owned());
            format!("xml:{local_name}")
        } else {
            local_name.to_owned()
        }
    } else {
        let candidate_prefix = namespace_context.preferred_prefix(namespace, original_prefix);
        if let Some(candidate_prefix) = candidate_prefix {
            occupied_prefixes.insert(candidate_prefix.clone());
            if let Some(local_default_namespace) = local_default_namespace
                .as_deref()
                .filter(|namespace| *namespace != XML_NAMESPACE)
            {
                inherited_namespace = local_default_namespace.to_owned();
            }
            format!("{candidate_prefix}:{local_name}")
        } else if let Some(original_prefix) = original_prefix {
            let prefix = if local_prefixes.contains_key(original_prefix) {
                generate_namespace_prefix(
                    &mut namespace_context,
                    namespace,
                    &mut markup.next_generated_prefix,
                )
            } else {
                namespace_context.add_prefix(namespace, original_prefix);
                original_prefix.to_owned()
            };
            markup.namespace_declaration(
                &mut serialized_attributes,
                &format!("xmlns:{prefix}"),
                namespace,
            )?;
            occupied_prefixes.insert(prefix.clone());
            if let Some(local_default_namespace) = local_default_namespace.as_deref() {
                inherited_namespace = local_default_namespace.to_owned();
            }
            format!("{prefix}:{local_name}")
        } else if local_default_namespace.as_deref() != Some(namespace) {
            ignore_namespace_definition_attribute = true;
            inherited_namespace = namespace.to_owned();
            markup.namespace_declaration(&mut serialized_attributes, "xmlns", namespace)?;
            local_name.to_owned()
        } else {
            inherited_namespace = namespace.to_owned();
            local_name.to_owned()
        }
    };

    serialize_native_attributes(
        element,
        &mut namespace_context,
        markup,
        &local_prefixes,
        &mut occupied_prefixes,
        ignore_namespace_definition_attribute,
        &mut serialized_attributes,
    )?;
    namespace_context.default_namespace = inherited_namespace;
    let child_handle = element.template_contents().unwrap_or(handle);
    let has_children = dom_host.child_handles(child_handle).next().is_some();
    output.push('<');
    output.push_str(&tag);
    output.push_str(&serialized_attributes);
    if !has_children && namespace == HTML_NAMESPACE && VOID_HTML.contains(&local_name) {
        output.push_str(" />");
        return Ok(());
    }
    if !has_children && namespace != HTML_NAMESPACE {
        output.push_str("/>");
        return Ok(());
    }
    output.push('>');
    serialize_native_children(dom_host, child_handle, &namespace_context, markup, output)?;
    output.push_str("</");
    output.push_str(&tag);
    output.push('>');
    Ok(())
}

fn record_namespace_information(
    element: &Element,
    namespace_context: &mut NamespaceContext,
) -> (Option<String>, HashMap<String, String>) {
    let mut local_default_namespace = None;
    let mut local_prefixes = HashMap::new();
    for attribute in element.attributes() {
        if attribute.namespace() != XMLNS_NAMESPACE {
            // An ordinary attribute keeps its native identity, but its literal
            // XML spelling reserves the prefix in the serialized output.
            if attribute.namespace().is_empty()
                && let Some(prefix) = attribute.local_name().strip_prefix("xmlns:")
                && !prefix.is_empty()
            {
                let namespace = attribute.value();
                namespace_context.add_prefix(namespace, prefix);
                local_prefixes.insert(prefix.to_owned(), namespace.to_owned());
            }
            continue;
        }
        // Only native XMLNS attributes declare namespaces; an ordinary
        // attribute spelled xmlns must not change descendant bindings.
        let Some(attribute_prefix) = attribute.prefix() else {
            local_default_namespace = Some(attribute.value().to_owned());
            continue;
        };
        if attribute_prefix.is_empty() {
            local_default_namespace = Some(attribute.value().to_owned());
            continue;
        }

        let prefix = attribute.local_name();
        let namespace = attribute.value();
        if namespace == XML_NAMESPACE || namespace_context.contains_prefix(namespace, prefix) {
            continue;
        }
        namespace_context.add_prefix(namespace, prefix);
        local_prefixes.insert(prefix.to_owned(), namespace.to_owned());
    }
    (local_default_namespace, local_prefixes)
}

fn serialize_native_attributes(
    element: &Element,
    namespace_context: &mut NamespaceContext,
    markup: &mut XmlMarkup,
    local_prefixes: &HashMap<String, String>,
    occupied_prefixes: &mut HashSet<String>,
    ignore_namespace_definition_attribute: bool,
    output: &mut String,
) -> Result<(), XmlSerializationError> {
    for attribute in element.attributes() {
        let attribute_namespace = attribute.namespace();
        let mut candidate_prefix = (!attribute_namespace.is_empty())
            .then(|| namespace_context.preferred_prefix(attribute_namespace, attribute.prefix()))
            .flatten();

        if attribute_namespace == XMLNS_NAMESPACE {
            if attribute.value() == XML_NAMESPACE
                || (attribute.prefix().is_none() && ignore_namespace_definition_attribute)
            {
                continue;
            }
            if attribute.prefix().is_some() {
                let local_namespace = local_prefixes.get(attribute.local_name());
                if local_namespace.is_none()
                    || (local_namespace.is_some_and(|namespace| namespace != attribute.value())
                        && namespace_context
                            .contains_prefix(attribute.value(), attribute.local_name()))
                {
                    continue;
                }
            }
            // Only declarations actually emitted by the serializer are checked.
            if markup.require_well_formed
                && (attribute.value() == XMLNS_NAMESPACE
                    || (attribute.prefix().is_some() && attribute.value().is_empty())
                    || !attribute.value().chars().all(is_xml_char))
            {
                return Err(XmlSerializationError);
            }
            if attribute.prefix() == Some("xmlns") {
                candidate_prefix = Some("xmlns".to_owned());
            }
        } else if !attribute_namespace.is_empty() && candidate_prefix.is_none() {
            let prefix = if let Some(prefix) = attribute
                .prefix()
                .filter(|prefix| !prefix.is_empty() && !occupied_prefixes.contains(*prefix))
            {
                namespace_context.add_prefix(attribute_namespace, prefix);
                prefix.to_owned()
            } else {
                generate_namespace_prefix(
                    namespace_context,
                    attribute_namespace,
                    &mut markup.next_generated_prefix,
                )
            };
            markup.namespace_declaration(
                output,
                &format!("xmlns:{prefix}"),
                attribute_namespace,
            )?;
            candidate_prefix = Some(prefix);
        }

        if attribute_namespace != XMLNS_NAMESPACE
            && let Some(prefix) = &candidate_prefix
        {
            occupied_prefixes.insert(prefix.clone());
        }

        let attribute_name = candidate_prefix
            .map(|prefix| format!("{prefix}:{}", attribute.local_name()))
            .unwrap_or_else(|| attribute.local_name().to_owned());
        write_attribute(output, &attribute_name, attribute.value());
    }
    Ok(())
}

fn generate_namespace_prefix(
    namespace_context: &mut NamespaceContext,
    namespace: &str,
    next_generated_prefix: &mut usize,
) -> String {
    let prefix = format!("ns{next_generated_prefix}");
    *next_generated_prefix += 1;
    namespace_context.add_prefix(namespace, &prefix);
    prefix
}

fn write_processing_instruction(output: &mut String, target: &str, data: &str) {
    output.push_str("<?");
    output.push_str(target);
    if !data.is_empty() {
        output.push(' ');
        output.push_str(data);
    }
    output.push_str("?>");
}

fn write_document_type(output: &mut String, name: &str, public_id: &str, system_id: &str) {
    output.push_str("<!DOCTYPE ");
    output.push_str(name);
    if !public_id.is_empty() {
        output.push_str(" PUBLIC \"");
        output.push_str(public_id);
        output.push_str("\" \"");
        output.push_str(system_id);
        output.push('"');
    } else if !system_id.is_empty() {
        output.push_str(" SYSTEM \"");
        output.push_str(system_id);
        output.push('"');
    }
    output.push('>');
}

fn write_attribute(output: &mut String, name: &str, value: &str) {
    output.push(' ');
    output.push_str(name);
    output.push_str("=\"");
    write_escaped_attr(output, value);
    output.push('"');
}

fn write_escaped_text(output: &mut String, value: &str) {
    v_xmlescape::escape_string(value, output);
}

fn attribute_escape(character: char) -> Option<&'static str> {
    Some(match character {
        '&' => "&amp;",
        '"' => "&quot;",
        '<' => "&lt;",
        '>' => "&gt;",
        '\t' => "&#9;",
        '\n' => "&#10;",
        '\r' => "&#13;",
        _ => return None,
    })
}

fn write_escaped_attr(output: &mut String, value: &str) {
    for character in value.chars() {
        if let Some(escape) = attribute_escape(character) {
            output.push_str(escape);
        } else {
            output.push(character);
        }
    }
}

#[cfg(test)]
fn escape_text(value: &str) -> String {
    let mut output = String::new();
    write_escaped_text(&mut output, value);
    output
}

#[cfg(test)]
fn escape_attr(value: &str) -> String {
    let mut output = String::new();
    write_escaped_attr(&mut output, value);
    output
}

#[cfg(test)]
mod tests {
    use super::{XMLNS_NAMESPACE, escape_attr, escape_text, serialize_native_handle};
    use crate::dom::native::{DomHost, NativeDom};

    fn xml_host() -> DomHost {
        DomHost::from_dom(NativeDom::new_xml(
            url::Url::parse("https://xml-serializer.test/").unwrap(),
        ))
    }

    #[test]
    fn xml_serializer_preserves_unbound_attribute_prefixes_and_reserves_them() {
        let mut host = xml_host();
        let root = host.create_element_with_parts(None, None, "root");
        assert!(host.set_attribute_ns(root, Some("urn:a"), Some("p"), "a", "one"));
        assert!(host.set_attribute_ns(root, Some("urn:b"), Some("p"), "b", "two"));
        assert!(host.set_attribute_ns(root, Some("urn:c"), Some("ns1"), "c", "three"));
        assert_eq!(
            serialize_native_handle(&host, root),
            concat!(
                "<root xmlns:p=\"urn:a\" p:a=\"one\" xmlns:ns1=\"urn:b\" ns1:b=\"two\" ",
                "xmlns:ns2=\"urn:c\" ns2:c=\"three\"/>"
            ),
        );
    }

    #[test]
    fn xml_serializer_uses_effective_bindings_without_leaking_sibling_scope() {
        let mut host = xml_host();
        let root = host.create_element_with_parts(None, None, "root");
        let child = host.create_element_with_parts(Some("urn:a"), None, "child");
        let sibling = host.create_element_with_parts(Some("urn:a"), None, "sibling");
        for prefix in ["p", "q"] {
            assert!(host.set_attribute_ns(
                root,
                Some(XMLNS_NAMESPACE),
                Some("xmlns"),
                prefix,
                "urn:a"
            ));
        }
        assert!(host.set_attribute_ns(child, Some(XMLNS_NAMESPACE), Some("xmlns"), "q", "urn:b"));
        assert!(host.set_attribute_ns(child, Some("urn:a"), None, "v", "value"));
        assert!(host.append_child(root, child));
        assert!(host.append_child(root, sibling));
        assert_eq!(
            serialize_native_handle(&host, root),
            concat!(
                "<root xmlns:p=\"urn:a\" xmlns:q=\"urn:a\">",
                "<p:child xmlns:q=\"urn:b\" p:v=\"value\"/><q:sibling/></root>"
            ),
        );
    }

    #[test]
    fn xml_serializer_escapes_text_markup_and_preserves_other_characters() {
        assert_eq!(
            escape_text("a > b && a < c"),
            "a &gt; b &amp;&amp; a &lt; c"
        );
        assert_eq!(
            escape_text("\"café\" / '尾' &amp; < >\t\n\r"),
            "\"café\" / '尾' &amp;amp; &lt; &gt;\t\n\r"
        );
    }

    #[test]
    fn xml_serializer_escapes_double_quoted_attributes() {
        assert_eq!(
            escape_attr("a \"quoted\" > b && a < c"),
            "a &quot;quoted&quot; &gt; b &amp;&amp; a &lt; c"
        );
        assert_eq!(
            escape_attr("\t\n\rcafé<&\"'尾\n\u{a0}&#10;"),
            "&#9;&#10;&#13;café&lt;&amp;&quot;'尾&#10;\u{a0}&amp;#10;"
        );
    }
    #[test]
    fn xml_serializer_reuses_the_nearest_namespace_prefix() {
        let mut host = xml_host();
        let root = host.create_element_with_parts(None, None, "root");
        let child = host.create_element_with_parts(None, None, "child");
        let child2 = host.create_element_with_parts(Some("u1"), None, "child2");
        let grandchild = host.create_element_with_parts(Some("u1"), None, "grandchild");
        assert!(host.set_attribute_ns(root, Some(XMLNS_NAMESPACE), Some("xmlns"), "p1", "u1"));
        assert!(host.set_attribute_ns(child, Some(XMLNS_NAMESPACE), Some("xmlns"), "p2", "u1"));
        assert!(host.set_attribute_ns(child2, Some("u1"), None, "name", "v"));
        assert!(host.append_child(root, child));
        assert!(host.append_child(child, child2));
        assert!(host.append_child(child2, grandchild));

        assert_eq!(
            serialize_native_handle(&host, root),
            concat!(
                "<root xmlns:p1=\"u1\"><child xmlns:p2=\"u1\">",
                "<p2:child2 p2:name=\"v\"><p2:grandchild/>",
                "</p2:child2></child></root>"
            )
        );
    }

    #[test]
    fn xml_serializer_generates_prefixes_for_local_conflicts() {
        let mut host = xml_host();
        let root = host.create_element_with_parts(Some("uri1"), Some("p"), "root");
        assert!(host.set_attribute_ns(root, Some(XMLNS_NAMESPACE), Some("xmlns"), "p", "uri2"));
        assert!(host.set_attribute_ns(root, Some("uri3"), Some("p"), "name", "v"));

        assert_eq!(
            serialize_native_handle(&host, root),
            concat!(
                "<ns1:root xmlns:ns1=\"uri1\" xmlns:p=\"uri2\" ",
                "xmlns:ns2=\"uri3\" ns2:name=\"v\"/>"
            )
        );
    }

    #[test]
    fn xml_serializer_reconciles_default_namespace_declarations() {
        let mut host = xml_host();
        let root = host.create_element_with_parts(Some("u1"), None, "root");
        let child = host.create_element_with_parts(None, None, "child");
        let sibling = host.create_element_with_parts(Some("u1"), None, "sibling");
        assert!(host.set_attribute_ns(root, Some(XMLNS_NAMESPACE), None, "xmlns", "u1"));
        assert!(host.set_attribute(child, "xmlns", "FAIL"));
        assert!(host.set_attribute_ns(sibling, Some(XMLNS_NAMESPACE), None, "xmlns", "FAIL"));
        assert!(host.append_child(root, child));
        assert!(host.append_child(root, sibling));

        assert_eq!(
            serialize_native_handle(&host, root),
            "<root xmlns=\"u1\"><child xmlns=\"\" xmlns=\"FAIL\"/><sibling/></root>"
        );

        let empty = host.create_element_with_parts(None, None, "empty");
        assert!(host.set_attribute_ns(empty, Some(XMLNS_NAMESPACE), None, "xmlns", ""));
        assert!(host.set_attribute_ns(empty, Some(XMLNS_NAMESPACE), Some("xmlns"), "p", ""));
        assert_eq!(
            serialize_native_handle(&host, empty),
            "<empty xmlns:p=\"\"/>"
        );
    }

    #[test]
    fn ordinary_xmlns_does_not_set_the_inherited_native_namespace() {
        let mut host = xml_host();
        let root = host.create_element_with_parts(Some("urn:element"), Some("p"), "root");
        let child = host.create_element_with_parts(None, None, "child");
        assert!(host.set_attribute(root, "xmlns", "urn:ordinary"));
        assert!(host.append_child(root, child));
        assert_eq!(
            serialize_native_handle(&host, root),
            "<p:root xmlns:p=\"urn:element\" xmlns=\"urn:ordinary\"><child/></p:root>",
        );

        // A real default declaration sets the context for a null-namespace
        // child, which therefore needs a generated namespace reset.
        let declared = host.create_element_with_parts(Some("urn:element"), Some("p"), "root");
        let declared_child = host.create_element_with_parts(None, None, "child");
        assert!(host.set_attribute_ns(
            declared,
            Some(XMLNS_NAMESPACE),
            None,
            "xmlns",
            "urn:declared",
        ));
        assert!(host.append_child(declared, declared_child));
        assert_eq!(
            serialize_native_handle(&host, declared),
            "<p:root xmlns:p=\"urn:element\" xmlns=\"urn:declared\"><child xmlns=\"\"/></p:root>",
        );
    }
}
