use super::node::{NativeNodeId, Node};
use super::{Attribute, DomStringValue, NativeDom};

/// Parse the integer prefix of an HTML `font` element's legacy size.
pub fn parse_html_legacy_font_size(value: &str) -> Option<u8> {
    let value = value.trim_ascii_start();
    let (base, sign, digits) = if let Some(rest) = value.strip_prefix('+') {
        (3, 1, rest)
    } else if let Some(rest) = value.strip_prefix('-') {
        (3, -1, rest)
    } else {
        (0, 1, value)
    };
    let mut digits = digits.bytes().take_while(u8::is_ascii_digit);
    let first = digits.next()? - b'0';
    let size = digits.fold(first, |size, digit| {
        size.saturating_mul(10).saturating_add(digit - b'0')
    });
    Some((base + sign * i32::from(size)).clamp(1, 7) as u8)
}

impl NativeDom {
    pub fn find_attribute(&self, node_id: NativeNodeId, local_name: &str) -> Option<&Attribute> {
        self.find_attribute_ns(node_id, None, local_name)
    }

    /// Lookup for getAttribute, hasAttribute and other qualified-name DOM
    /// operations. Only HTML elements in HTML documents fold ASCII case.
    pub fn find_attribute_by_qualified_name(
        &self,
        node_id: NativeNodeId,
        name: &str,
    ) -> Option<&Attribute> {
        let element = self.node(node_id).and_then(Node::as_element)?;
        if name.bytes().any(|byte| byte.is_ascii_uppercase())
            && self.should_lowercase_attribute_name(node_id)?
        {
            return element.find_attribute_by_qualified_name(&name.to_ascii_lowercase());
        }
        element.find_attribute_by_qualified_name(name)
    }

    pub fn find_attribute_ns(
        &self,
        node_id: NativeNodeId,
        namespace: Option<&str>,
        local_name: &str,
    ) -> Option<&Attribute> {
        self.node(node_id)
            .and_then(Node::as_element)?
            .find_attribute_ns(namespace.unwrap_or_default(), local_name)
    }

    pub fn get_attribute_dom_string_value(
        &self,
        node_id: NativeNodeId,
        name: &str,
    ) -> Option<DomStringValue> {
        let attribute = self.find_attribute_by_qualified_name(node_id, name)?;
        let element = self.node(node_id)?.as_element()?;
        Some(
            element
                .attribute_ns_utf16_units(attribute.namespace(), attribute.local_name())
                .map_or_else(
                    || DomStringValue::from(attribute.value()),
                    DomStringValue::from_utf16,
                ),
        )
    }

    pub fn get_attribute_ns_dom_string_value(
        &self,
        node_id: NativeNodeId,
        namespace: Option<&str>,
        local_name: &str,
    ) -> Option<DomStringValue> {
        let element = self.node(node_id)?.as_element()?;
        let namespace = namespace.unwrap_or_default();
        let value = element.attribute_ns(namespace, local_name)?;
        Some(
            element
                .attribute_ns_utf16_units(namespace, local_name)
                .map_or_else(|| DomStringValue::from(value), DomStringValue::from_utf16),
        )
    }

    pub fn get_attribute_utf16_units(&self, node_id: NativeNodeId, name: &str) -> Option<Vec<u16>> {
        let attribute = self.find_attribute_by_qualified_name(node_id, name)?;
        let element = self.node(node_id)?.as_element()?;
        Some(
            element
                .attribute_utf16_units(&attribute.name())
                .map_or_else(
                    || attribute.value().encode_utf16().collect(),
                    <[u16]>::to_vec,
                ),
        )
    }

    pub fn get_attribute_ns_utf16_units(
        &self,
        node_id: NativeNodeId,
        namespace: Option<&str>,
        local_name: &str,
    ) -> Option<Vec<u16>> {
        let attribute = self.find_attribute_ns(node_id, namespace, local_name)?;
        let element = self.node(node_id)?.as_element()?;
        Some(
            element
                .attribute_ns_utf16_units(attribute.namespace(), attribute.local_name())
                .map_or_else(
                    || attribute.value().encode_utf16().collect(),
                    <[u16]>::to_vec,
                ),
        )
    }

    /// Read a null-namespace content attribute by local name.
    pub fn get_attribute(&self, node_id: NativeNodeId, local_name: &str) -> Option<String> {
        self.find_attribute(node_id, local_name)
            .map(|attribute| attribute.value().to_owned())
    }

    pub fn get_attribute_ns(
        &self,
        node_id: NativeNodeId,
        namespace: Option<&str>,
        local_name: &str,
    ) -> Option<String> {
        self.find_attribute_ns(node_id, namespace, local_name)
            .map(|attribute| attribute.value().to_owned())
    }

    pub fn get_attribute_names(&self, node_id: NativeNodeId) -> Option<Vec<String>> {
        let element = self.node(node_id).and_then(Node::as_element)?;
        Some(element.attribute_names())
    }

    pub fn has_attribute(&self, node_id: NativeNodeId, local_name: &str) -> bool {
        self.find_attribute(node_id, local_name).is_some()
    }

    pub fn has_attribute_ns(
        &self,
        node_id: NativeNodeId,
        namespace: Option<&str>,
        local_name: &str,
    ) -> bool {
        self.find_attribute_ns(node_id, namespace, local_name)
            .is_some()
    }

    pub fn has_attributes(&self, node_id: NativeNodeId) -> bool {
        self.node(node_id)
            .and_then(Node::as_element)
            .is_some_and(super::Element::has_attributes)
    }

    pub fn set_attribute(&mut self, node_id: NativeNodeId, name: &str, value: &str) -> bool {
        #[cfg(any(test, feature = "test-support"))]
        super::serialization_probe::record(super::serialization_probe::Access::Mutation);
        let Some(normalized_name) = self.normalized_attribute_name(node_id, name) else {
            return false;
        };
        let base_document =
            self.base_element_attribute_owner_document(node_id, None, &normalized_name);
        let referrer_attribute = self.is_meta_referrer_attribute(node_id, None, &normalized_name);
        let changed = self
            .node_mut(node_id)
            .and_then(|node| node.data_mut().as_element_mut())
            .is_some_and(|element| {
                element.set_attribute(normalized_name, String::new(), None, value.to_owned())
            });
        if changed && let Some(document) = base_document {
            self.process_base_element(document, false);
        }
        if referrer_attribute {
            self.process_meta_referrer(node_id);
        }
        changed
    }

    pub fn set_attribute_utf16_units(
        &mut self,
        node_id: NativeNodeId,
        name: &str,
        value: &str,
        units: Vec<u16>,
    ) -> bool {
        let Some(normalized_name) = self.normalized_attribute_name(node_id, name) else {
            return false;
        };
        let base_document =
            self.base_element_attribute_owner_document(node_id, None, &normalized_name);
        let referrer_attribute = self.is_meta_referrer_attribute(node_id, None, &normalized_name);
        let changed = self
            .node_mut(node_id)
            .and_then(|node| node.data_mut().as_element_mut())
            .is_some_and(|element| {
                element.set_attribute_utf16_units(
                    normalized_name,
                    String::new(),
                    None,
                    value.to_owned(),
                    units,
                )
            });
        if changed && let Some(document) = base_document {
            self.process_base_element(document, false);
        }
        if referrer_attribute {
            self.process_meta_referrer(node_id);
        }
        changed
    }

    pub fn set_attribute_ns(
        &mut self,
        node_id: NativeNodeId,
        namespace: Option<&str>,
        prefix: Option<&str>,
        local_name: &str,
        value: &str,
    ) -> bool {
        self.set_attribute_ns_with_utf16_units(
            node_id, namespace, prefix, local_name, value, None, false,
        )
    }

    pub fn set_attribute_ns_utf16_units(
        &mut self,
        node_id: NativeNodeId,
        namespace: Option<&str>,
        prefix: Option<&str>,
        local_name: &str,
        value: &str,
        units: Vec<u16>,
    ) -> bool {
        self.set_attribute_ns_with_utf16_units(
            node_id,
            namespace,
            prefix,
            local_name,
            value,
            Some(units),
            false,
        )
    }

    pub(super) fn set_attribute_ns_with_utf16_units(
        &mut self,
        node_id: NativeNodeId,
        namespace: Option<&str>,
        prefix: Option<&str>,
        local_name: &str,
        value: &str,
        units: Option<Vec<u16>>,
        replace_existing_prefix: bool,
    ) -> bool {
        #[cfg(any(test, feature = "test-support"))]
        super::serialization_probe::record(super::serialization_probe::Access::Mutation);
        let namespace = namespace.unwrap_or_default();
        let base_document =
            self.base_element_attribute_owner_document(node_id, Some(namespace), local_name);
        let changed = self
            .node_mut(node_id)
            .and_then(|node| node.data_mut().as_element_mut())
            .is_some_and(|element| {
                element.set_attribute_ns_with_utf16_units(
                    local_name.to_owned(),
                    namespace.to_owned(),
                    prefix.map(str::to_owned),
                    value.to_owned(),
                    units,
                    replace_existing_prefix,
                )
            });
        if changed && let Some(document) = base_document {
            self.process_base_element(document, false);
        }
        if self.is_meta_referrer_attribute(node_id, Some(namespace), local_name) {
            self.process_meta_referrer(node_id);
        }
        changed
    }

    pub fn remove_attribute(&mut self, node_id: NativeNodeId, name: &str) -> bool {
        #[cfg(any(test, feature = "test-support"))]
        super::serialization_probe::record(super::serialization_probe::Access::Mutation);
        let Some(normalized_name) = self.normalized_attribute_name(node_id, name) else {
            return false;
        };
        let base_document =
            self.base_element_attribute_owner_document(node_id, None, &normalized_name);
        let changed = self
            .node_mut(node_id)
            .and_then(|node| node.data_mut().as_element_mut())
            .is_some_and(|element| element.remove_attribute(&normalized_name));
        if changed && let Some(document) = base_document {
            self.process_base_element(document, false);
        }
        changed
    }

    pub fn remove_attribute_ns(
        &mut self,
        node_id: NativeNodeId,
        namespace: Option<&str>,
        local_name: &str,
    ) -> bool {
        #[cfg(any(test, feature = "test-support"))]
        super::serialization_probe::record(super::serialization_probe::Access::Mutation);
        let namespace = namespace.unwrap_or_default();
        let base_document =
            self.base_element_attribute_owner_document(node_id, Some(namespace), local_name);
        let changed = self
            .node_mut(node_id)
            .and_then(|node| node.data_mut().as_element_mut())
            .is_some_and(|element| element.remove_attribute_ns(namespace, local_name));
        if changed && let Some(document) = base_document {
            self.process_base_element(document, false);
        }
        changed
    }

    pub fn normalized_attribute_name(&self, node_id: NativeNodeId, name: &str) -> Option<String> {
        if self.should_lowercase_attribute_name(node_id)? {
            Some(name.to_ascii_lowercase())
        } else {
            Some(name.to_owned())
        }
    }

    fn should_lowercase_attribute_name(&self, node_id: NativeNodeId) -> Option<bool> {
        let node = self.node(node_id)?;
        let element = node.as_element()?;
        let is_html_element = element.namespace() == "http://www.w3.org/1999/xhtml";
        let is_html_document = node
            .owner_document()
            .and_then(|document| self.node(document))
            .and_then(Node::as_document)
            .is_some_and(|document| document.is_html_document());
        Some(is_html_element && is_html_document)
    }
}
