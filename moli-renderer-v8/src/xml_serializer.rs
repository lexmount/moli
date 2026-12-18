use std::{
    collections::{HashMap, HashSet},
    fmt::Write,
};
use widestring::U16String;

use crate::{
    dom::native::{DomHost, Element, NativeNodeId, NodeType},
    native_bridge::{PageScriptHost, node_runtime_and_handle_from_object_or_detached},
    util::v8_string_from_utf16_units,
    web_api_interfaces, webidl,
};

use super::util::{v8_string, v8str};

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
    let value = parsed.root.into();
    let serialized =
        serialize_native_value(scope, value).unwrap_or_else(|| serialize_value(scope, value));
    if let Some(serialized) = v8_string_from_utf16_units(scope, serialized.as_slice()) {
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

/// Native editor and DOM operations retain unpaired character-data units in
/// the host. A bare DOM tree is sufficient for scalar-only serialization tests.
struct NativeXmlSource<'a> {
    dom_host: &'a DomHost,
    runtime: Option<&'a PageScriptHost>,
}

fn serialize_native_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Option<U16String> {
    let object = v8::Local::<v8::Object>::try_from(value).ok()?;
    let (runtime_ptr, handle) =
        node_runtime_and_handle_from_object_or_detached(scope, object).ok()?;
    // SAFETY: the node bridge only returns the context host installed for this
    // live V8 callback, and serialization holds no reference past the callback.
    Some(serialize_native_handle_utf16(
        unsafe { &*runtime_ptr },
        handle,
    ))
}

pub(crate) fn serialize_native_handle_utf16(
    runtime: &PageScriptHost,
    handle: NativeNodeId,
) -> U16String {
    serialize_native_subtree(
        &NativeXmlSource {
            dom_host: runtime.dom_host(),
            runtime: Some(runtime),
        },
        handle,
    )
}

fn serialize_native_subtree(source: &NativeXmlSource<'_>, handle: NativeNodeId) -> U16String {
    let mut output = U16String::new();
    let mut next_generated_prefix = 1;
    serialize_native_node(
        source,
        handle,
        &NamespaceContext::default(),
        &mut next_generated_prefix,
        &mut output,
    );
    output
}

#[cfg(test)]
fn serialize_native_handle(dom_host: &DomHost, handle: NativeNodeId) -> String {
    serialize_native_subtree(
        &NativeXmlSource {
            dom_host,
            runtime: None,
        },
        handle,
    )
    .to_string_lossy()
}

pub(crate) fn serialize_native_inner_html(
    runtime: &PageScriptHost,
    handle: NativeNodeId,
) -> Option<U16String> {
    let dom_host = runtime.dom_host();
    let child_container = dom_host
        .node(handle)?
        .as_element()
        .and_then(Element::template_contents)
        .unwrap_or(handle);
    let mut output = U16String::new();
    let mut next_generated_prefix = 1;
    serialize_native_children(
        &NativeXmlSource {
            dom_host,
            runtime: Some(runtime),
        },
        child_container,
        &NamespaceContext::default(),
        &mut next_generated_prefix,
        &mut output,
    );
    Some(output)
}

fn serialize_native_node(
    source: &NativeXmlSource<'_>,
    handle: NativeNodeId,
    namespace_context: &NamespaceContext,
    next_generated_prefix: &mut usize,
    output: &mut U16String,
) {
    let Some(node) = source.dom_host.node(handle) else {
        return;
    };
    let data = || {
        source
            .runtime
            .and_then(|runtime| runtime.character_data_utf16_override(handle))
    };
    let append_data = |output: &mut U16String| {
        if let Some(units) = data() {
            output.push_slice(units);
        } else {
            output.push_str(node.data_value().unwrap_or_default());
        }
    };
    match node.node_type() {
        NodeType::Element => serialize_native_element(
            source,
            handle,
            namespace_context,
            next_generated_prefix,
            output,
        ),
        NodeType::Text => {
            if let Some(units) = data() {
                write_escaped_units(output, units.iter().copied(), false);
            } else {
                write_escaped_text(output, node.data_value().unwrap_or_default());
            }
        }
        NodeType::CDataSection => {
            output.push_str("<![CDATA[");
            append_data(output);
            output.push_str("]]>");
        }
        NodeType::ProcessingInstruction => {
            let data = U16String::from_str(node.data_value().unwrap_or_default());
            write_processing_instruction(
                output,
                node.target().unwrap_or_default(),
                source
                    .runtime
                    .and_then(|runtime| runtime.character_data_utf16_override(handle))
                    .unwrap_or(data.as_slice()),
            );
        }
        NodeType::Comment => {
            output.push_str("<!--");
            append_data(output);
            output.push_str("-->");
        }
        NodeType::Document | NodeType::DocumentFragment => serialize_native_children(
            source,
            handle,
            namespace_context,
            next_generated_prefix,
            output,
        ),
        NodeType::DocumentType => {
            if let Some(doctype) = node.as_document_type() {
                write_document_type(
                    output,
                    doctype.name(),
                    &doctype.public_id_value().utf16_units(),
                    &doctype.system_id_value().utf16_units(),
                );
            }
        }
    }
}

fn serialize_native_children(
    source: &NativeXmlSource<'_>,
    handle: NativeNodeId,
    namespace_context: &NamespaceContext,
    next_generated_prefix: &mut usize,
    output: &mut U16String,
) {
    for child in source.dom_host.child_handles(handle) {
        serialize_native_node(
            source,
            child,
            namespace_context,
            next_generated_prefix,
            output,
        );
    }
}

fn serialize_native_element(
    source: &NativeXmlSource<'_>,
    handle: NativeNodeId,
    parent_namespace_context: &NamespaceContext,
    next_generated_prefix: &mut usize,
    output: &mut U16String,
) {
    let Some(element) = source
        .dom_host
        .node(handle)
        .and_then(|node| node.as_element())
    else {
        return;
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
    let mut serialized_attributes = U16String::new();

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
                generate_namespace_prefix(&mut namespace_context, namespace, next_generated_prefix)
            } else {
                namespace_context.add_prefix(namespace, original_prefix);
                original_prefix.to_owned()
            };
            write_attribute(
                &mut serialized_attributes,
                &format!("xmlns:{prefix}"),
                namespace,
            );
            occupied_prefixes.insert(prefix.clone());
            if let Some(local_default_namespace) = local_default_namespace.as_deref() {
                inherited_namespace = local_default_namespace.to_owned();
            }
            format!("{prefix}:{local_name}")
        } else if local_default_namespace.as_deref() != Some(namespace) {
            ignore_namespace_definition_attribute = true;
            inherited_namespace = namespace.to_owned();
            write_attribute(&mut serialized_attributes, "xmlns", namespace);
            local_name.to_owned()
        } else {
            inherited_namespace = namespace.to_owned();
            local_name.to_owned()
        }
    };

    serialize_native_attributes(
        element,
        &mut namespace_context,
        next_generated_prefix,
        &local_prefixes,
        &mut occupied_prefixes,
        ignore_namespace_definition_attribute,
        &mut serialized_attributes,
    );
    namespace_context.default_namespace = inherited_namespace;
    let child_handle = element.template_contents().unwrap_or(handle);
    let has_children = source.dom_host.child_handles(child_handle).next().is_some();
    output.push_char('<');
    output.push_str(&tag);
    output.push(&serialized_attributes);
    if !has_children && namespace == HTML_NAMESPACE && VOID_HTML.contains(&local_name) {
        output.push_str(" />");
        return;
    }
    if !has_children && namespace != HTML_NAMESPACE {
        output.push_str("/>");
        return;
    }
    output.push_char('>');
    serialize_native_children(
        source,
        child_handle,
        &namespace_context,
        next_generated_prefix,
        output,
    );
    output.push_str("</");
    output.push_str(&tag);
    output.push_char('>');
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
    next_generated_prefix: &mut usize,
    local_prefixes: &HashMap<String, String>,
    occupied_prefixes: &mut HashSet<String>,
    ignore_namespace_definition_attribute: bool,
    output: &mut U16String,
) {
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
                    next_generated_prefix,
                )
            };
            write_attribute(output, &format!("xmlns:{prefix}"), attribute_namespace);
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

fn serialize_value(scope: &mut v8::PinScope<'_, '_>, value: v8::Local<'_, v8::Value>) -> U16String {
    let mut output = U16String::new();
    serialize_value_into(scope, value, &mut output);
    output
}

fn serialize_value_into(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
    output: &mut U16String,
) {
    let Ok(object) = v8::Local::<v8::Object>::try_from(value) else {
        return;
    };
    match node_type(scope, object) {
        1 => serialize_element(scope, object, output),
        2 => write_escaped_attr(
            output,
            &string_property(scope, object, "value").unwrap_or_default(),
        ),
        3 => write_escaped_text(
            output,
            &string_property(scope, object, "data").unwrap_or_default(),
        ),
        7 => write_processing_instruction(
            output,
            &string_property(scope, object, "target").unwrap_or_default(),
            U16String::from_str(&string_property(scope, object, "data").unwrap_or_default())
                .as_slice(),
        ),
        8 => {
            output.push_str("<!--");
            output.push_str(string_property(scope, object, "data").unwrap_or_default());
            output.push_str("-->");
        }
        9 | 11 => serialize_children(scope, object, output),
        10 => {
            let name = string_property(scope, object, "name")
                .or_else(|| string_property(scope, object, "nodeName"))
                .unwrap_or_default()
                .to_ascii_lowercase();
            let public_id = string_property(scope, object, "publicId").unwrap_or_default();
            let system_id = string_property(scope, object, "systemId").unwrap_or_default();
            write_document_type(
                output,
                &name,
                U16String::from_str(&public_id).as_slice(),
                U16String::from_str(&system_id).as_slice(),
            );
        }
        _ => {}
    }
}

fn serialize_element(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
    output: &mut U16String,
) {
    let tag = string_property(scope, object, "tagName")
        .or_else(|| string_property(scope, object, "nodeName"))
        .unwrap_or_default()
        .to_ascii_lowercase();
    output.push_char('<');
    output.push_str(&tag);
    for name in attribute_names(scope, object) {
        let value = attribute_value(scope, object, &name).unwrap_or_default();
        write_attribute(output, &name, &value);
    }
    output.push_char('>');
    if VOID_HTML.contains(&tag.as_str()) {
        return;
    }
    serialize_children(scope, object, output);
    output.push_str("</");
    output.push_str(&tag);
    output.push_char('>');
}

fn serialize_children(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
    output: &mut U16String,
) {
    for value in child_values(scope, object) {
        serialize_value_into(scope, value, output);
    }
}

fn write_processing_instruction(output: &mut U16String, target: &str, data: &[u16]) {
    output.push_str("<?");
    output.push_str(target);
    if !data.is_empty() {
        output.push_char(' ');
        output.push_slice(data);
    }
    output.push_str("?>");
}

fn write_document_type(output: &mut U16String, name: &str, public_id: &[u16], system_id: &[u16]) {
    output.push_str("<!DOCTYPE ");
    output.push_str(name);
    if !public_id.is_empty() {
        output.push_str(" PUBLIC \"");
        output.push_slice(public_id);
        output.push_str("\" \"");
        output.push_slice(system_id);
        output.push_char('"');
    } else if !system_id.is_empty() {
        output.push_str(" SYSTEM \"");
        output.push_slice(system_id);
        output.push_char('"');
    }
    output.push_char('>');
}

fn write_attribute(output: &mut U16String, name: &str, value: &str) {
    output.push_char(' ');
    output.push_str(name);
    output.push_str("=\"");
    write_escaped_attr(output, value);
    output.push_char('"');
}

fn node_type(scope: &mut v8::PinScope<'_, '_>, object: v8::Local<'_, v8::Object>) -> i32 {
    object
        .get(scope, v8str(scope, "nodeType").into())
        .and_then(|value| value.int32_value(scope))
        .unwrap_or(0)
}

use crate::util::object_defined_string_property as string_property;

fn child_values<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'_, v8::Object>,
) -> Vec<v8::Local<'s, v8::Value>> {
    let Some(children) = object.get(scope, v8str(scope, "childNodes").into()) else {
        return Vec::new();
    };
    if let Ok(array) = v8::Local::<v8::Array>::try_from(children) {
        let mut values = Vec::with_capacity(array.length() as usize);
        for index in 0..array.length() {
            if let Some(value) = array.get_index(scope, index) {
                values.push(value);
            }
        }
        return values;
    }
    let Some(children_obj) = children.to_object(scope) else {
        return Vec::new();
    };
    let length = children_obj
        .get(scope, v8str(scope, "length").into())
        .and_then(|value| value.uint32_value(scope))
        .unwrap_or(0);
    let mut values = Vec::with_capacity(length as usize);
    for index in 0..length {
        if let Some(value) = children_obj.get_index(scope, index) {
            values.push(value);
        }
    }
    values
}

fn attribute_names(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
) -> Vec<String> {
    let Some(get_attribute_names) = object.get(scope, v8str(scope, "getAttributeNames").into())
    else {
        return Vec::new();
    };
    let Ok(get_attribute_names) = v8::Local::<v8::Function>::try_from(get_attribute_names) else {
        return Vec::new();
    };
    let Some(result) = get_attribute_names.call(scope, object.into(), &[]) else {
        return Vec::new();
    };
    let Ok(array) = v8::Local::<v8::Array>::try_from(result) else {
        return Vec::new();
    };
    let mut names = Vec::with_capacity(array.length() as usize);
    for index in 0..array.length() {
        if let Some(value) = array
            .get_index(scope, index)
            .and_then(|value| value.to_string(scope))
        {
            names.push(value.to_rust_string_lossy(scope));
        }
    }
    names
}

fn attribute_value(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
    name: &str,
) -> Option<String> {
    let get_attribute = object.get(scope, v8str(scope, "getAttribute").into())?;
    let get_attribute = v8::Local::<v8::Function>::try_from(get_attribute).ok()?;
    let name = v8_string(scope, name)?;
    let value = get_attribute.call(scope, object.into(), &[name.into()])?;
    if value.is_null_or_undefined() {
        return None;
    }
    value
        .to_string(scope)
        .map(|value| value.to_rust_string_lossy(scope))
}

fn write_escaped_text(output: &mut U16String, value: &str) {
    write!(output, "{}", v_xmlescape::escape_fmt(value))
        .expect("writing to the UTF-16 markup buffer is infallible");
}

fn write_escaped_attr(output: &mut U16String, value: &str) {
    write_escaped_units(output, value.encode_utf16(), true);
}

fn write_escaped_units(output: &mut U16String, units: impl Iterator<Item = u16>, attribute: bool) {
    for unit in units {
        let replacement = match unit {
            0x26 => "&amp;",
            0x3c => "&lt;",
            0x3e => "&gt;",
            0x22 if attribute => "&quot;",
            0x09 if attribute => "&#9;",
            0x0a if attribute => "&#10;",
            0x0d if attribute => "&#13;",
            _ => {
                output.push_slice([unit]);
                continue;
            }
        };
        output.push_str(replacement);
    }
}

#[cfg(test)]
fn escape_text(value: &str) -> String {
    let mut output = U16String::new();
    write_escaped_text(&mut output, value);
    output.to_string_lossy()
}

#[cfg(test)]
fn escape_attr(value: &str) -> String {
    let mut output = U16String::new();
    write_escaped_attr(&mut output, value);
    output.to_string_lossy()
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
