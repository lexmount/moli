use std::sync::Arc;

use super::super::NativeDom;
use super::super::inline_style::{CssInlineStyleDeclarationState, CssomStyleAttribute};
use super::super::node::{NativeNodeId, NodeData};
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
#[derive(Debug)]
pub enum InlineStyleAttribute {
    Text(Box<str>),
    Cssom(Box<CssomStyleAttribute>),
}

impl InlineStyleAttribute {
    pub fn new(text: String) -> Self {
        Self::Text(text.into_boxed_str())
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::Text(text) => text,
            Self::Cssom(source) => source.serialized(),
        }
    }

    fn cssom(&self) -> Option<&CssomStyleAttribute> {
        match self {
            Self::Cssom(source) => Some(source),
            Self::Text(_) => None,
        }
    }
}

impl AttributeValue {
    fn new(value: String, is_style: bool) -> Self {
        if is_style {
            Self::Style(Arc::new(InlineStyleAttribute::new(value)))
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
            AttributeValue::Style(value) => value.as_str(),
        }
    }

    /// Shares the same backing used by the DOM value for a `style` attribute.
    pub fn shared_style_value(&self) -> Option<Arc<InlineStyleAttribute>> {
        match &self.value {
            AttributeValue::Style(value) => Some(Arc::clone(value)),
            AttributeValue::Text(_) => None,
        }
    }

    pub fn cssom_style(&self) -> Option<&CssomStyleAttribute> {
        match &self.value {
            AttributeValue::Style(value) => value.cssom(),
            AttributeValue::Text(_) => None,
        }
    }

    pub(in crate::native) fn edit_cssom_style(
        &mut self,
        mutate: impl FnOnce(&mut CssInlineStyleDeclarationState) -> bool,
    ) -> bool {
        let AttributeValue::Style(source) = &mut self.value else {
            return false;
        };
        if let Some(InlineStyleAttribute::Cssom(unique)) = Arc::get_mut(source) {
            return unique.edit(mutate);
        }
        let Some(shared) = source.cssom() else {
            return false;
        };
        // A retained DOM snapshot still uses the original attribute.
        let mut next = CssomStyleAttribute::new(shared.read().clone());
        if !next.edit(mutate) {
            return false;
        }
        *source = Arc::new(InlineStyleAttribute::Cssom(Box::new(next)));
        true
    }

    pub(super) fn set_cssom_style(&mut self, source: Box<CssomStyleAttribute>) {
        self.value = AttributeValue::Style(Arc::new(InlineStyleAttribute::Cssom(source)));
    }

    pub(super) fn new_cssom_style(source: Box<CssomStyleAttribute>) -> Self {
        Self {
            local_name: html5ever::local_name!("style"),
            namespace: Namespace::default(),
            prefix: None,
            value: AttributeValue::Style(Arc::new(InlineStyleAttribute::Cssom(source))),
        }
    }

    pub(super) fn set_value(&mut self, value: String) {
        self.value = AttributeValue::new(
            value,
            self.namespace().is_empty() && self.name_matches("style"),
        );
    }
}

pub(super) fn normalized_option_text_content(dom: &NativeDom, handle: NativeNodeId) -> String {
    let mut out = String::new();
    let mut pending_space = false;
    visit_option_text_content(dom, handle, |_, text| {
        append_normalized_option_text(text, &mut out, &mut pending_space);
    });
    out
}

pub(super) fn visit_option_text_content(
    dom: &NativeDom,
    handle: NativeNodeId,
    mut visit: impl FnMut(NativeNodeId, &str),
) {
    let mut stack = vec![handle];
    while let Some(handle) = stack.pop() {
        let Some(node) = dom.node(handle) else {
            continue;
        };
        match node.data() {
            NodeData::Text(text) => visit(handle, text.data()),
            NodeData::CDataSection(cdata) => visit(handle, cdata.data()),
            NodeData::Element(element)
                if element.local_name() == "script"
                    && matches!(
                        element.namespace(),
                        "http://www.w3.org/1999/xhtml" | "http://www.w3.org/2000/svg"
                    ) => {}
            NodeData::Element(element) if element.is_html_element("img") => {}
            NodeData::Document(_) | NodeData::Element(_) | NodeData::DocumentFragment(_) => {
                stack.extend(dom.child_ids_reversed(handle));
            }
            NodeData::Comment(_)
            | NodeData::ProcessingInstruction(_)
            | NodeData::DocumentType(_) => {}
        }
    }
}

fn append_normalized_option_text(text: &str, out: &mut String, pending_space: &mut bool) {
    for (index, word) in text
        .split(|character: char| character.is_ascii_whitespace())
        .enumerate()
    {
        if index != 0 && !out.is_empty() {
            *pending_space = true;
        }
        if word.is_empty() {
            continue;
        }
        if std::mem::take(pending_space) {
            out.push(' ');
        }
        out.push_str(word);
    }
}

pub(super) fn split_class_names(value: &str) -> Vec<&str> {
    value.split_ascii_whitespace().collect()
}
