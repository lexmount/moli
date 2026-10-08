use std::sync::Arc;

use super::super::inline_style::{CssInlineStyleDeclarationState, CssomStyleAttribute};
use super::super::node::{NativeNodeId, NodeData};
use super::super::{DomStringValue, NativeDom};
use html5ever::{LocalName, Namespace, Prefix};

#[derive(Debug, Clone)]
pub struct Attribute {
    pub(super) local_name: LocalName,
    pub(super) namespace: Namespace,
    pub(super) prefix: Option<Prefix>,
    value: AttributeValue,
}

#[derive(Debug, Clone)]
enum AttributeValue {
    Text(Box<str>),
    Style(Arc<InlineStyleAttribute>),
}

/// Shares the source identity with immutable DOM and cascade snapshots.
pub type InlineStyleAttribute = CssomStyleAttribute;

impl AttributeValue {
    fn new(value: String, is_style: bool) -> Self {
        if is_style {
            Self::Style(Arc::new(CssomStyleAttribute::from_attribute_text(value)))
        } else {
            Self::Text(value.into_boxed_str())
        }
    }
}

impl Attribute {
    const XLINK_NAMESPACE: &'static str = "http://www.w3.org/1999/xlink";
    pub(super) const XML_NAMESPACE: &'static str = "http://www.w3.org/XML/1998/namespace";
    const XMLNS_NAMESPACE: &'static str = "http://www.w3.org/2000/xmlns/";

    pub fn new(
        local_name: String,
        namespace: String,
        prefix: Option<String>,
        value: String,
    ) -> Self {
        let is_style = namespace.is_empty()
            && local_name == "style"
            && prefix.as_deref().is_none_or(str::is_empty);
        Self {
            local_name: LocalName::from(local_name),
            namespace: Namespace::from(namespace),
            prefix: prefix.map(Prefix::from),
            value: AttributeValue::new(value, is_style),
        }
    }

    pub fn local_name(&self) -> &str {
        self.local_name.as_ref()
    }

    pub fn name(&self) -> String {
        match self.prefix.as_deref() {
            Some(prefix) if !prefix.is_empty() => format!("{prefix}:{}", self.local_name),
            _ => self.local_name.to_string(),
        }
    }

    pub(crate) fn push_html_serialized_name(&self, mut push_str: impl FnMut(&str)) {
        let namespace: &str = self.namespace.as_ref();
        let local_name: &str = self.local_name.as_ref();
        let prefix = match namespace {
            Self::XML_NAMESPACE => Some("xml"),
            Self::XLINK_NAMESPACE => Some("xlink"),
            Self::XMLNS_NAMESPACE if self.prefix.is_none() && local_name != "xmlns" => {
                Some("xmlns")
            }
            _ => self.prefix.as_deref().filter(|prefix| !prefix.is_empty()),
        };
        if let Some(prefix) = prefix {
            push_str(prefix);
            push_str(":");
        }
        push_str(local_name);
    }

    pub fn name_matches(&self, name: &str) -> bool {
        match self.prefix.as_deref() {
            Some(prefix) if !prefix.is_empty() => {
                name.len() == prefix.len() + 1 + self.local_name.len()
                    && name.starts_with(prefix)
                    && name.as_bytes().get(prefix.len()) == Some(&b':')
                    && name[(prefix.len() + 1)..] == self.local_name
            }
            _ => self.local_name() == name,
        }
    }

    pub fn namespace(&self) -> &str {
        self.namespace.as_ref()
    }

    pub fn prefix(&self) -> Option<&str> {
        self.prefix.as_ref().map(AsRef::as_ref)
    }

    pub fn value(&self) -> &str {
        match &self.value {
            AttributeValue::Text(value) => value,
            AttributeValue::Style(value) => value.serialized(),
        }
    }

    /// Shares the same backing used by the DOM value for a `style` attribute.
    pub fn shared_style_value(&self) -> Option<Arc<InlineStyleAttribute>> {
        match &self.value {
            AttributeValue::Style(value) => Some(Arc::clone(value)),
            AttributeValue::Text(_) => None,
        }
    }

    /// CSSOM and the cascade use the admitted source. Attribute serialization
    /// and MutationObserver still see the latest written text.
    pub fn cssom_style(&self) -> Option<&CssomStyleAttribute> {
        match &self.value {
            AttributeValue::Style(value) => value.effective(),
            AttributeValue::Text(_) => None,
        }
    }

    pub(super) fn clone_for_element(&self) -> Self {
        let mut copy = self.clone();
        if let AttributeValue::Style(source) = &self.value {
            copy.value = AttributeValue::Style(source.clone_for_element());
        }
        copy
    }

    pub fn style_needs_admission(&self) -> bool {
        matches!(&self.value, AttributeValue::Style(style) if style.needs_admission())
    }

    pub fn style_is_cssom_authored(&self) -> bool {
        matches!(&self.value, AttributeValue::Style(style) if style.is_cssom_authored())
    }

    pub fn style_is_blocked(&self) -> bool {
        matches!(&self.value, AttributeValue::Style(style) if style.is_blocked())
    }

    pub(in crate::native) fn finish_style_admission(&mut self, allowed: bool) -> bool {
        let AttributeValue::Style(source) = &mut self.value else {
            return false;
        };
        source.finish_admission(allowed)
    }

    pub(in crate::native) fn edit_cssom_style(
        &mut self,
        mutate: impl FnOnce(&mut CssInlineStyleDeclarationState) -> bool,
    ) -> bool {
        let AttributeValue::Style(source) = &mut self.value else {
            return false;
        };
        if let Some(unique) = Arc::get_mut(source) {
            return unique.edit(mutate);
        }
        // A retained DOM snapshot still uses the original attribute.
        let mut next =
            CssomStyleAttribute::new(source.read().as_deref().cloned().unwrap_or_default());
        if !next.edit(mutate) {
            return false;
        }
        *source = Arc::new(next);
        true
    }

    pub(super) fn set_cssom_style(&mut self, source: Box<CssomStyleAttribute>) {
        self.value = AttributeValue::Style(Arc::from(source));
    }

    pub(super) fn new_cssom_style(source: Box<CssomStyleAttribute>) -> Self {
        Self {
            local_name: html5ever::local_name!("style"),
            namespace: Namespace::default(),
            prefix: None,
            value: AttributeValue::Style(Arc::from(source)),
        }
    }

    pub(super) fn set_value(&mut self, value: String) {
        self.value = match &self.value {
            AttributeValue::Style(style) => {
                AttributeValue::Style(Arc::new(style.replacement(value)))
            }
            AttributeValue::Text(_) => AttributeValue::Text(value.into_boxed_str()),
        };
    }
}

// HTML's "get HTML-aware text content" shares the same whitespace
// folding for options and optgroup legends, but only the latter includes alt.
pub(super) fn html_aware_text_content(
    dom: &NativeDom,
    handle: NativeNodeId,
    include_alt_text: bool,
) -> DomStringValue {
    let mut out = Vec::new();
    let mut pending_space = false;
    let mut stack = vec![handle];
    while let Some(handle) = stack.pop() {
        let Some(node) = dom.node(handle) else {
            continue;
        };
        match node.data() {
            NodeData::Text(text) => {
                append_normalized_text(text.value(), &mut out, &mut pending_space)
            }
            NodeData::CDataSection(cdata) => {
                append_normalized_text(cdata.value(), &mut out, &mut pending_space)
            }
            NodeData::Element(element)
                if element.local_name() == "script"
                    && matches!(
                        element.namespace(),
                        "http://www.w3.org/1999/xhtml" | "http://www.w3.org/2000/svg"
                    ) => {}
            NodeData::Element(element) if element.is_html_element("img") => {
                if include_alt_text && let Some(alt) = element.attribute_ns_dom_string("", "alt") {
                    append_normalized_text(&alt, &mut out, &mut pending_space);
                }
            }
            NodeData::Document(_) | NodeData::Element(_) | NodeData::DocumentFragment(_) => {
                stack.extend(dom.child_ids_reversed(handle));
            }
            NodeData::Comment(_)
            | NodeData::ProcessingInstruction(_)
            | NodeData::DocumentType(_) => {}
        }
    }
    DomStringValue::from_utf16(&out)
}

fn append_normalized_text(text: &DomStringValue, out: &mut Vec<u16>, pending_space: &mut bool) {
    for &unit in text.utf16_units().iter() {
        if matches!(unit, 0x09 | 0x0a | 0x0c | 0x0d | 0x20) {
            *pending_space = !out.is_empty();
        } else {
            if *pending_space {
                out.push(0x20);
                *pending_space = false;
            }
            out.push(unit);
        }
    }
}

pub(super) fn split_class_names(value: &str) -> Vec<&str> {
    value.split_ascii_whitespace().collect()
}
