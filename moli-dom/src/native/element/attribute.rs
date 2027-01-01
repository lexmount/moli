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

    /// Literal HTML attributes arrive lowercased and unqualified. Intern
    /// the borrowed name directly and take ownership of the value once.
    pub(in crate::native) fn html_token(local_name: &str, value: &str) -> Self {
        Self {
            local_name: local_name.into(),
            namespace: Namespace::default(),
            prefix: None,
            value: AttributeValue::new(value.to_owned(), local_name == "style"),
        }
    }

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

    /// Parser input carries text, never a CSSOM mutation or a parse context
    /// from another document. A fresh token already has exactly that state.
    pub(super) fn into_parser_attribute(mut self) -> Self {
        if let AttributeValue::Style(source) = &mut self.value
            && Arc::get_mut(source).is_none_or(|style| !style.is_fresh_parser_value())
        {
            // A normal replacement retains the previous admitted style. Tokens
            // entering a new parser must start with a fresh admission decision.
            self.value = AttributeValue::new(self.value().to_owned(), true);
        }
        self
    }
}

pub(super) fn html_aware_text_content(
    dom: &NativeDom,
    handle: NativeNodeId,
    include_alt: bool,
) -> String {
    let mut out = String::new();
    let mut pending_space = false;
    let mut stack = vec![handle];
    while let Some(handle) = stack.pop() {
        let Some(node) = dom.node(handle) else {
            continue;
        };
        match node.data() {
            NodeData::Text(text) => {
                append_normalized_text(text.data(), &mut out, &mut pending_space)
            }
            NodeData::CDataSection(cdata) => {
                append_normalized_text(cdata.data(), &mut out, &mut pending_space)
            }
            NodeData::Element(element)
                if element.local_name() == "script"
                    && matches!(
                        element.namespace(),
                        "http://www.w3.org/1999/xhtml" | "http://www.w3.org/2000/svg"
                    ) => {}
            NodeData::Element(element) if element.is_html_element("img") => {
                if include_alt && let Some(alt) = element.attribute("alt") {
                    append_normalized_text(alt, &mut out, &mut pending_space);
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
    out
}

fn append_normalized_text(text: &str, out: &mut String, pending_space: &mut bool) {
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
