use std::borrow::Cow;

mod attribute;
mod control_state;
mod interface_names;
mod rare_data;
mod svg;
mod svg_user_transform;
#[cfg(test)]
mod tests;

pub use attribute::{Attribute, InlineStyleAttribute};
pub use control_state::{ElementControlState, SelectedFile};
pub use interface_names::{
    html_element_interface_name, is_mathml_namespace, mathml_element_interface_name,
    svg_element_interface_name,
};
pub use svg::{SvgBaseValueWrite, SvgElementRef, SvgGeometryRef};
pub use svg_user_transform::SvgUserTransform;

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use super::inline_style::{CssInlineStyleDeclarationState, CssomStyleAttribute};
use attribute::{html_aware_text_content, split_class_names};
use html5ever::{LocalName, Namespace, Prefix, QualName};
use indexmap::IndexSet;
use moli_css_parse::ColorWellSpace;
use moli_html_input_type::InputValueMode;
use rare_data::ElementRareData;
use selectors::attr::CaseSensitivity;
use thin_vec::ThinVec;

use super::node::{NativeNodeId, Node};
use super::{DomStringValue, NativeDom};
use crate::custom_elements::is_valid_custom_element_name;
use crate::forms::{
    ButtonTypeState, FormControlValidity, InputStepState, InputType, InputValueSanitizationContext,
    is_valid_number_input_value, sanitize_input_dom_string_for_type_with_context,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CustomElementState {
    Uncustomized,
    Undefined,
    Custom,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ElementCreationSource {
    Default,
    Parser,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AttributeMutationSource {
    Script,
    Parser,
}

fn initial_custom_element_state_for_identity(
    namespace: &str,
    local_name: &str,
    attributes: &[Attribute],
) -> CustomElementState {
    if namespace != "http://www.w3.org/1999/xhtml" {
        return CustomElementState::Uncustomized;
    }
    if is_valid_custom_element_name(local_name)
        || attributes
            .iter()
            .any(|attribute| attribute.namespace().is_empty() && attribute.local_name() == "is")
    {
        CustomElementState::Undefined
    } else {
        CustomElementState::Uncustomized
    }
}

fn is_element_reference_attribute(name: &str) -> bool {
    matches!(
        name,
        "commandfor"
            | "interestfor"
            | "popovertarget"
            | "aria-activedescendant"
            | "aria-controls"
            | "aria-describedby"
            | "aria-details"
            | "aria-errormessage"
            | "aria-flowto"
            | "aria-labelledby"
            | "aria-owns"
    )
}

#[derive(Debug, Clone)]
pub struct Element {
    local_name: LocalName,
    namespace: Namespace,
    attributes: ThinVec<Attribute>,
    rare_data: ElementRareData,
}

impl Element {
    pub(crate) fn native_node_references(&self) -> Vec<NativeNodeId> {
        self.rare_data.native_node_references()
    }

    pub(crate) fn remap_native_node_references(
        &mut self,
        handles: &std::collections::HashMap<NativeNodeId, NativeNodeId>,
    ) {
        self.rare_data.remap_native_node_references(handles);
    }

    pub fn svg_user_transform(&self) -> SvgUserTransform {
        self.rare_data.svg_user_transform()
    }

    pub(super) fn set_svg_user_transform(&mut self, value: SvgUserTransform) {
        self.rare_data.set_svg_user_transform(value);
    }

    pub(super) fn clear_svg_translation(&mut self) {
        let mut value = self.svg_user_transform();
        value.clear_translation();
        self.set_svg_user_transform(value);
    }

    pub fn new_html(local_name: &str) -> Self {
        Self::from_name(
            LocalName::from(local_name).to_ascii_lowercase(),
            html5ever::ns!(html),
            None,
        )
    }

    pub(in crate::native) fn from_name(
        local_name: LocalName,
        namespace: Namespace,
        prefix: Option<Prefix>,
    ) -> Self {
        Self::new_with_creation_source(
            QualName::new(prefix, namespace, local_name),
            Vec::new(),
            ElementCreationSource::Default,
        )
    }

    /// Cloning and importing start with a fresh element of the same name.
    /// Only the interned name is shared. The receiving document initializes
    /// template contents and the clone algorithm applies the permitted state.
    pub(in crate::native) fn clone_name_only(&self) -> Self {
        Self::from_name(
            self.local_name.clone(),
            self.namespace.clone(),
            self.rare_data.prefix().cloned(),
        )
    }

    pub fn new(
        local_name: String,
        namespace: String,
        prefix: Option<String>,
        attributes: Vec<Attribute>,
    ) -> Self {
        Self::new_with_creation_source(
            QualName::new(
                prefix.map(Prefix::from),
                namespace.into(),
                local_name.into(),
            ),
            attributes,
            ElementCreationSource::Default,
        )
    }

    /// Record parser provenance (including script preparation semantics).
    /// Child construction is started separately by `ParserConstruction`.
    pub fn new_parser_created(
        local_name: String,
        namespace: String,
        prefix: Option<String>,
        attributes: Vec<Attribute>,
    ) -> Self {
        Self::new_with_creation_source(
            QualName::new(
                prefix.map(Prefix::from),
                namespace.into(),
                local_name.into(),
            ),
            attributes,
            ElementCreationSource::Parser,
        )
    }

    pub(in crate::native) fn parser_token(name: QualName) -> Self {
        Self::new_with_creation_source(name, Vec::new(), ElementCreationSource::Parser)
    }

    fn new_with_creation_source(
        name: QualName,
        attributes: Vec<Attribute>,
        creation_source: ElementCreationSource,
    ) -> Self {
        let QualName {
            local: local_name,
            ns: namespace,
            prefix,
        } = name;
        let custom_element_state =
            initial_custom_element_state_for_identity(&namespace, &local_name, &attributes);
        let mut rare_data = ElementRareData::from_element_parts(
            &namespace,
            &local_name,
            prefix,
            &attributes,
            custom_element_state,
        );
        if creation_source == ElementCreationSource::Parser
            && local_name == html5ever::local_name!("script")
            && matches!(
                &*namespace,
                "http://www.w3.org/1999/xhtml" | "http://www.w3.org/2000/svg"
            )
        {
            rare_data.control_state_mut().note_parser_created_script();
        }
        Self {
            local_name,
            namespace,
            attributes: attributes.into(),
            rare_data,
        }
    }

    fn control_state(&self) -> &ElementControlState {
        self.rare_data.control_state()
    }

    fn control_state_mut(&mut self) -> &mut ElementControlState {
        self.rare_data.control_state_mut()
    }

    pub(super) fn expanded_name(&self) -> html5ever::ExpandedName<'_> {
        html5ever::ExpandedName {
            ns: &self.namespace,
            local: &self.local_name,
        }
    }

    pub fn local_name(&self) -> &str {
        self.local_name.as_ref()
    }

    pub fn namespace(&self) -> &str {
        self.namespace.as_ref()
    }

    pub fn prefix(&self) -> Option<&str> {
        self.rare_data.prefix().map(AsRef::as_ref)
    }

    pub fn explicit_element_references(&self, attribute: &str) -> Option<&[NativeNodeId]> {
        self.control_state().explicit_element_references(attribute)
    }

    pub(super) fn reference(&self) -> Option<super::ElementReference> {
        self.rare_data.reference()
    }

    pub(super) fn ensure_reference(&mut self) -> super::ElementReference {
        self.rare_data.ensure_reference()
    }

    pub(super) fn internals_element_references(
        &self,
        name: &str,
    ) -> Option<&[super::ElementReference]> {
        self.rare_data.internals_element_references(name)
    }

    pub(super) fn set_internals_element_references(
        &mut self,
        name: &str,
        references: Option<Vec<super::ElementReference>>,
    ) {
        self.rare_data
            .set_internals_element_references(name, references);
    }

    pub fn internals_content_attribute(&self, name: &str) -> Option<&DomStringValue> {
        self.rare_data.internals_content_attribute(name)
    }

    pub fn set_internals_content_attribute(&mut self, name: &str, value: Option<DomStringValue>) {
        self.rare_data.set_internals_content_attribute(name, value);
    }

    pub(crate) fn effective_aria_attribute(&self, name: &str) -> Option<&str> {
        self.attribute_ns("", name)
            .or_else(|| {
                self.internals_content_attribute(name)
                    .map(DomStringValue::as_str_lossy)
            })
            .or_else(|| self.internals_element_references(name).map(|_| ""))
    }

    pub fn set_explicit_element_references(
        &mut self,
        attribute: &str,
        references: Vec<NativeNodeId>,
    ) {
        self.control_state_mut()
            .set_explicit_element_references(attribute, references);
    }

    fn synchronize_element_reference_attribute(&mut self, namespace: &str, local_name: &str) {
        if namespace.is_empty() && is_element_reference_attribute(local_name) {
            self.rare_data.clear_explicit_element_references(local_name);
        }
    }

    pub fn set_prefix(&mut self, prefix: Option<String>) -> bool {
        if self.prefix() == prefix.as_deref() {
            return false;
        }
        self.rare_data.set_prefix(prefix.map(Prefix::from));
        true
    }

    pub fn attributes(&self) -> &[Attribute] {
        &self.attributes
    }

    pub fn find_attribute(&self, local_name: &str) -> Option<&Attribute> {
        self.find_attribute_ns("", local_name)
    }

    /// DOM name-based operations match the first qualified name in attribute
    /// order, including unprefixed attributes in foreign namespaces.
    pub fn find_attribute_by_qualified_name(&self, name: &str) -> Option<&Attribute> {
        self.attributes
            .iter()
            .find(|attribute| attribute.name_matches(name))
    }

    pub fn find_attribute_ns(&self, namespace: &str, local_name: &str) -> Option<&Attribute> {
        self.attributes.iter().find(|attribute| {
            attribute.namespace() == namespace && attribute.local_name() == local_name
        })
    }

    pub(super) fn style_attribute_mut(&mut self) -> Option<&mut Attribute> {
        let index = self.style_attribute_index()?;
        Some(&mut self.attributes[index])
    }

    pub(super) fn copy_attributes_from(&mut self, source: &Self) {
        debug_assert!(self.attributes.is_empty());
        for attribute in source.attributes() {
            if attribute.namespace().is_empty() && attribute.local_name() == "style" {
                // Cloning copies the raw value and the admitted declarations.
                // Replaying setAttribute would check a later policy and lose
                // the last accepted declarations after a rejected write.
                self.attributes.push(attribute.clone_for_element());
            } else {
                let _ = self.set_attribute_ns(
                    attribute.local_name().to_owned(),
                    attribute.namespace().to_owned(),
                    attribute.prefix().map(str::to_owned),
                    attribute.value().to_owned(),
                );
            }
            if let Some(units) = source.rare_data.attribute_utf16_units(attribute) {
                self.rare_data
                    .set_attribute_utf16_units(attribute, Some(units.into()));
            }
        }
    }

    pub(super) fn set_cssom_style_attribute(&mut self, source: Box<CssomStyleAttribute>) {
        if let Some(index) = self.style_attribute_index() {
            let attribute = &mut self.attributes[index];
            attribute.set_cssom_style(source);
            self.rare_data.set_attribute_utf16_units(attribute, None);
        } else {
            self.attributes.push(Attribute::new_cssom_style(source));
        }
    }

    pub(super) fn replace_style_attribute_source(&mut self, source: Box<CssomStyleAttribute>) {
        if let Some(index) = self.style_attribute_index() {
            self.attributes[index].set_cssom_style(source);
        }
    }

    pub(super) fn edit_cssom_style_attribute(
        &mut self,
        edit: impl FnOnce(&mut CssInlineStyleDeclarationState) -> bool,
    ) -> bool {
        let Some(index) = self.style_attribute_index() else {
            return false;
        };
        let attribute = &mut self.attributes[index];
        if !attribute.edit_cssom_style(edit) {
            return false;
        }
        self.rare_data.set_attribute_utf16_units(attribute, None);
        true
    }

    fn style_attribute_index(&self) -> Option<usize> {
        self.attributes.iter().position(|attribute| {
            attribute.namespace().is_empty() && attribute.local_name() == "style"
        })
    }

    /// Content attributes are identified by their exact local name in the
    /// null namespace, even when a foreign attribute has the same spelling.
    pub fn attribute(&self, local_name: &str) -> Option<&str> {
        self.find_attribute(local_name).map(Attribute::value)
    }

    pub fn attribute_by_qualified_name(&self, name: &str) -> Option<&str> {
        self.find_attribute_by_qualified_name(name)
            .map(Attribute::value)
    }

    pub fn attribute_utf16_units(&self, name: &str) -> Option<&[u16]> {
        let attribute = self
            .attributes
            .iter()
            .find(|attribute| attribute.name_matches(name))?;
        self.rare_data.attribute_utf16_units(attribute)
    }

    pub fn attribute_ns_utf16_units(&self, namespace: &str, local_name: &str) -> Option<&[u16]> {
        let attribute = self.attributes.iter().find(|attribute| {
            attribute.namespace() == namespace && attribute.local_name() == local_name
        })?;
        self.rare_data.attribute_utf16_units(attribute)
    }

    pub fn attribute_ns(&self, namespace: &str, local_name: &str) -> Option<&str> {
        self.find_attribute_ns(namespace, local_name)
            .map(Attribute::value)
    }

    /// The element's own language, with XML language taking precedence.
    pub fn language_attribute(&self) -> Option<&str> {
        self.attribute_ns(Attribute::XML_NAMESPACE, "lang")
            .or_else(|| {
                if self.supports_language_attribute(None) {
                    self.attribute("lang")
                } else {
                    None
                }
            })
    }

    /// Whether a `lang` attribute in this namespace participates in language matching.
    pub fn supports_language_attribute(&self, namespace: Option<&str>) -> bool {
        match namespace {
            Some(Attribute::XML_NAMESPACE) => true,
            None => matches!(
                self.namespace(),
                "http://www.w3.org/1999/xhtml" | "http://www.w3.org/2000/svg"
            ),
            Some(_) => false,
        }
    }

    pub fn has_attribute(&self, local_name: &str) -> bool {
        self.find_attribute(local_name).is_some()
    }

    pub fn has_attribute_ns(&self, namespace: &str, local_name: &str) -> bool {
        self.find_attribute_ns(namespace, local_name).is_some()
    }

    /// Returns the reflected `headingOffset` value.
    ///
    /// HTML defines this unsigned-long reflection with `ReflectRange=(0, 8)`:
    /// malformed and negative values fall back to zero, while larger parsed
    /// values are clamped to eight.
    pub fn heading_offset(&self) -> u32 {
        self.attribute("headingoffset")
            .and_then(parse_html_non_negative_integer)
            .map(|value| value.min(8))
            .unwrap_or(0)
    }

    /// Returns whether the element has an explicit heading offset boundary.
    pub fn heading_reset(&self) -> bool {
        self.has_attribute("headingreset")
    }

    pub fn custom_element_state(&self) -> CustomElementState {
        self.rare_data.custom_element_state()
    }

    pub fn is_form_associated_custom_element(&self) -> bool {
        self.custom_element_state() == CustomElementState::Custom
            && self.rare_data.internals_form_validity().is_some()
    }

    pub fn internals_form_validity(&self) -> FormControlValidity {
        self.rare_data.internals_form_validity().unwrap_or_default()
    }

    pub(super) fn set_internals_form_validity(&mut self, validity: FormControlValidity) -> bool {
        self.rare_data.set_internals_form_validity(validity)
    }

    pub fn keeps_custom_element_registry_null(&self) -> bool {
        self.rare_data.keeps_custom_element_registry_null()
    }

    pub fn mark_keep_custom_element_registry_null(&mut self) {
        self.rare_data.mark_keep_custom_element_registry_null();
    }

    pub fn clear_keep_custom_element_registry_null(&mut self) {
        self.rare_data.clear_keep_custom_element_registry_null();
    }

    pub fn custom_element_is_name(&self) -> Option<&DomStringValue> {
        self.rare_data.custom_element_is_name()
    }

    pub fn set_custom_element_is_name(&mut self, is_name: Option<DomStringValue>) -> bool {
        self.rare_data.set_custom_element_is_name(is_name)
    }

    pub fn set_custom_element_state(&mut self, state: CustomElementState) -> bool {
        self.rare_data.set_custom_element_state(state)
    }

    pub fn mark_undefined_custom_element_candidate_from_identity(&mut self) -> bool {
        if self.custom_element_state() != CustomElementState::Uncustomized {
            return false;
        }
        if self.custom_element_is_name().is_some() {
            return self.set_custom_element_state(CustomElementState::Undefined);
        }
        if initial_custom_element_state_for_identity(
            &self.namespace,
            &self.local_name,
            &self.attributes,
        ) != CustomElementState::Undefined
        {
            return false;
        }
        self.set_custom_element_state(CustomElementState::Undefined)
    }

    pub fn is_html_element(&self, local_name: &str) -> bool {
        self.namespace() == "http://www.w3.org/1999/xhtml" && self.local_name() == local_name
    }

    pub fn is_meta_csp_candidate(&self) -> bool {
        self.namespace() == "http://www.w3.org/1999/xhtml"
            && self.local_name().eq_ignore_ascii_case("meta")
            && self
                .attribute("http-equiv")
                .is_some_and(|value| value.eq_ignore_ascii_case("content-security-policy"))
    }

    pub fn is_html_void_element(&self) -> bool {
        self.namespace() == "http://www.w3.org/1999/xhtml"
            && matches!(
                self.local_name(),
                "area"
                    | "base"
                    | "basefont"
                    | "bgsound"
                    | "br"
                    | "col"
                    | "embed"
                    | "frame"
                    | "hr"
                    | "img"
                    | "input"
                    | "keygen"
                    | "link"
                    | "meta"
                    | "param"
                    | "source"
                    | "track"
                    | "wbr"
            )
    }

    /// The HTML draggable state, shared by the IDL getter and native input.
    pub fn is_draggable(&self) -> bool {
        if self.namespace() != "http://www.w3.org/1999/xhtml" {
            return false;
        }
        if let Some(value) = self.attribute("draggable") {
            if value.eq_ignore_ascii_case("true") {
                return true;
            }
            if value.eq_ignore_ascii_case("false") {
                return false;
            }
        }
        self.is_html_element("img") || (self.is_html_element("a") && self.has_attribute("href"))
    }

    pub fn is_mathml_element(&self, local_name: &str) -> bool {
        is_mathml_namespace(self.namespace()) && self.local_name() == local_name
    }

    pub fn is_svg_element(&self, local_name: &str) -> bool {
        self.namespace() == moli_svg::SVG_NAMESPACE && self.local_name() == local_name
    }

    pub fn is_image_resource_element(&self) -> bool {
        self.is_html_element("img") || self.is_svg_element("image")
    }

    /// Whether this element implements the SVG text-content-element role.
    ///
    /// This inheritance fact is needed even for SVG element interfaces that
    /// currently share the generic wrapper prototype.
    pub fn is_svg_text_content_element(&self) -> bool {
        self.namespace() == "http://www.w3.org/2000/svg"
            && matches!(self.local_name(), "text" | "tspan" | "textPath")
    }

    pub fn is_inline_style_element(&self) -> bool {
        self.local_name() == "style"
            && matches!(
                self.namespace(),
                "http://www.w3.org/1999/xhtml" | "http://www.w3.org/2000/svg"
            )
    }

    pub fn is_html_input(&self) -> bool {
        self.is_html_element("input")
    }

    pub fn is_checkable_menu_item(&self) -> bool {
        self.is_html_element("menuitemradio") || self.is_html_element("menuitemcheckbox")
    }

    pub fn is_html_button(&self) -> bool {
        self.is_html_element("button")
    }

    pub fn is_html_option(&self) -> bool {
        self.is_html_element("option")
    }

    pub fn is_html_select(&self) -> bool {
        self.is_html_element("select")
    }

    pub fn is_html_fieldset(&self) -> bool {
        self.is_html_element("fieldset")
    }

    pub fn is_html_form_control_group(&self) -> bool {
        self.is_html_fieldset() || self.is_html_element("rangegroup")
    }

    pub fn is_html_label(&self) -> bool {
        self.is_html_element("label")
    }

    pub fn is_builtin_labelable(&self) -> bool {
        if self.namespace() != "http://www.w3.org/1999/xhtml" {
            return false;
        }
        match self.local_name() {
            "button" | "meter" | "output" | "progress" | "select" | "textarea" => true,
            "input" => self.input_type() != InputType::Hidden,
            _ => false,
        }
    }

    pub fn is_html_textarea(&self) -> bool {
        self.is_html_element("textarea")
    }

    pub fn is_html_form(&self) -> bool {
        self.is_html_element("form")
    }

    pub(in crate::native) fn is_declarative_tool_form(&self) -> bool {
        self.is_html_form()
            && self.has_attribute("toolname")
            && self.has_attribute("tooldescription")
    }

    pub fn is_html_audio(&self) -> bool {
        self.is_html_element("audio")
    }

    pub fn is_html_video(&self) -> bool {
        self.is_html_element("video")
    }

    pub fn is_html_media(&self) -> bool {
        self.is_html_audio() || self.is_html_video()
    }

    pub fn is_html_script(&self) -> bool {
        self.is_html_element("script")
    }

    pub fn is_script_element(&self) -> bool {
        self.local_name() == "script"
            && matches!(
                self.namespace.as_ref(),
                "http://www.w3.org/1999/xhtml" | "http://www.w3.org/2000/svg"
            )
    }

    pub fn script_source_attribute(&self) -> Option<&str> {
        match self.namespace.as_ref() {
            "http://www.w3.org/1999/xhtml" => self.attribute("src"),
            moli_svg::SVG_NAMESPACE => self.svg_href(),
            _ => None,
        }
    }

    pub fn id(&self) -> Option<&str> {
        self.attribute_ns("", "id")
            .filter(|value| !value.is_empty())
    }

    pub fn name_attribute(&self) -> Option<&str> {
        self.attribute("name").filter(|value| !value.is_empty())
    }

    pub fn matches_named_item_key(&self, key: &str) -> bool {
        self.id() == Some(key)
            || (self.namespace() == "http://www.w3.org/1999/xhtml"
                && self.name_attribute() == Some(key))
    }

    pub fn has_attributes(&self) -> bool {
        !self.attributes.is_empty()
    }

    pub fn wrapper_prototype_name(&self) -> &'static str {
        match (self.namespace.as_ref(), self.local_name.as_ref()) {
            ("http://www.w3.org/2000/svg", local_name) => svg_element_interface_name(local_name),
            ("http://www.w3.org/1999/xhtml", local_name) => html_element_interface_name(local_name),
            (namespace, local_name) if is_mathml_namespace(namespace) => {
                mathml_element_interface_name(local_name)
            }
            _ => "Element",
        }
    }

    pub fn attribute_namespace(&self) -> &str {
        if self.namespace() == "http://www.w3.org/1999/xhtml" {
            ""
        } else {
            &self.namespace
        }
    }

    pub fn normalized_attribute_name(&self, name: &str) -> String {
        if self.namespace() == "http://www.w3.org/1999/xhtml" {
            name.to_ascii_lowercase()
        } else {
            name.to_owned()
        }
    }

    pub fn node_name(&self) -> String {
        let local_name = if self.namespace() == "http://www.w3.org/1999/xhtml" {
            self.local_name().to_ascii_uppercase()
        } else {
            self.local_name.to_string()
        };
        match self.prefix() {
            Some(prefix) if !prefix.is_empty() => {
                let prefix = if self.namespace() == "http://www.w3.org/1999/xhtml" {
                    prefix.to_ascii_uppercase()
                } else {
                    prefix.to_owned()
                };
                format!("{prefix}:{local_name}")
            }
            _ => local_name,
        }
    }

    pub fn attribute_names(&self) -> Vec<String> {
        self.attributes.iter().map(Attribute::name).collect()
    }

    pub fn matches_tag_name(&self, tag_name: &str) -> bool {
        self.matches_tag_name_in_html_document(tag_name, true)
    }

    pub fn matches_tag_name_in_html_document(
        &self,
        tag_name: &str,
        is_html_document: bool,
    ) -> bool {
        if tag_name == "*" {
            return true;
        }

        let qualified_name = self.qualified_name();
        if is_html_document && self.namespace() == "http://www.w3.org/1999/xhtml" {
            qualified_name == tag_name.to_ascii_lowercase()
        } else {
            qualified_name == tag_name
        }
    }

    pub fn matches_tag_name_ns(&self, namespace: Option<&str>, local_name: &str) -> bool {
        let namespace_matches = match namespace {
            Some("*") => true,
            Some(expected) => self.namespace() == expected,
            None => self.namespace().is_empty(),
        };
        let local_name_matches = local_name == "*" || self.local_name() == local_name;
        namespace_matches && local_name_matches
    }

    pub fn matches_class_names(&self, class_name: &str) -> bool {
        self.matches_class_names_with_case_sensitivity(class_name, CaseSensitivity::CaseSensitive)
    }

    pub fn matches_class_names_with_case_sensitivity(
        &self,
        class_name: &str,
        case_sensitivity: CaseSensitivity,
    ) -> bool {
        let expected_classes = split_class_names(class_name);
        if expected_classes.is_empty() {
            return false;
        }

        let Some(actual) = self.attribute("class") else {
            return false;
        };
        let actual_classes = split_class_names(actual);
        expected_classes.iter().all(|expected| {
            actual_classes.iter().any(|actual| match case_sensitivity {
                CaseSensitivity::CaseSensitive => actual == expected,
                CaseSensitivity::AsciiCaseInsensitive => actual.eq_ignore_ascii_case(expected),
            })
        })
    }

    pub fn matches_name(&self, name: &str) -> bool {
        self.namespace() == "http://www.w3.org/1999/xhtml" && self.name_attribute() == Some(name)
    }

    pub fn input_type(&self) -> InputType {
        InputType::from_attribute_value(self.attribute("type"))
    }

    pub fn button_type_state(&self) -> ButtonTypeState {
        ButtonTypeState::from_attribute_value(self.attribute_ns("", "type"))
    }

    pub fn input_value_str(&self) -> &str {
        if self.is_html_input() {
            match self.input_type().value_mode() {
                InputValueMode::Default => {
                    return self.attribute_ns("", "value").unwrap_or_default();
                }
                InputValueMode::DefaultOn => return self.attribute_ns("", "value").unwrap_or("on"),
                InputValueMode::Value | InputValueMode::Filename => {}
            }
        }
        self.control_state()
            .input_value()
            .map(DomStringValue::as_str_lossy)
            .unwrap_or_default()
    }

    pub fn input_value(&self) -> String {
        self.input_value_str().to_owned()
    }

    pub fn input_step_state(&self) -> InputStepState<'_> {
        InputStepState {
            input_type: self.input_type(),
            value: self
                .control_state()
                .input_value()
                .map_or("", DomStringValue::as_str_lossy),
            min: self.attribute("min"),
            max: self.attribute("max"),
            step: self.attribute("step"),
            value_attribute: self.attribute("value"),
        }
    }

    pub fn input_editor_value_dom_string(&self) -> DomStringValue {
        self.control_state()
            .editor_value()
            .cloned()
            .unwrap_or_else(|| self.input_value_dom_string())
    }

    pub fn input_value_dom_string(&self) -> DomStringValue {
        if self.is_html_input() {
            match self.input_type().value_mode() {
                InputValueMode::Default => {
                    return self
                        .attribute_ns_dom_string("", "value")
                        .unwrap_or_default();
                }
                InputValueMode::DefaultOn => {
                    return self
                        .attribute_ns_dom_string("", "value")
                        .unwrap_or_else(|| "on".into());
                }
                InputValueMode::Value | InputValueMode::Filename => {}
            }
        }
        self.control_state()
            .input_value()
            .cloned()
            .unwrap_or_default()
    }

    pub fn attribute_dom_string(&self, name: &str) -> Option<DomStringValue> {
        let value = self.attribute(name)?;
        Some(
            self.attribute_utf16_units(name)
                .map_or_else(|| value.into(), DomStringValue::from_utf16),
        )
    }

    /// Original code units for a non-scalar attribute value already found in
    /// this element's attribute list. Scalar values use `Attribute::value()`.
    pub fn attribute_value_utf16_units(&self, attribute: &Attribute) -> Option<&[u16]> {
        self.rare_data.attribute_utf16_units(attribute)
    }

    pub fn attribute_ns_dom_string(
        &self,
        namespace: &str,
        local_name: &str,
    ) -> Option<DomStringValue> {
        let value = self.attribute_ns(namespace, local_name)?;
        Some(
            self.attribute_ns_utf16_units(namespace, local_name)
                .map_or_else(|| value.into(), DomStringValue::from_utf16),
        )
    }

    pub fn input_value_dirty(&self) -> bool {
        self.control_state().input_value_dirty()
    }

    pub fn input_value_user_edited(&self) -> bool {
        self.control_state().input_value_user_edited()
    }

    pub fn user_validity(&self) -> bool {
        self.control_state().user_validity()
    }

    pub fn user_validity_pending(&self) -> bool {
        self.control_state().user_validity_pending()
    }

    pub fn supports_user_validity(&self) -> bool {
        self.is_html_input()
            || self.is_html_select()
            || self.is_html_textarea()
            || self.is_html_button()
            || self.is_form_associated_custom_element()
    }

    pub fn is_readonly_barred_from_constraint_validation(&self) -> bool {
        self.has_attribute("readonly") && (self.is_html_input() || self.is_html_textarea())
    }

    pub fn input_bad_input(&self) -> bool {
        let state = self.control_state();
        state.editor_value().is_some()
            && self.input_type() == InputType::Number
            && state.input_value().is_some_and(DomStringValue::is_empty)
    }

    pub fn datalist_text_decoration_initial_value_dirty(&self) -> Option<bool> {
        self.control_state()
            .datalist_text_decoration_initial_value_dirty()
    }

    pub fn autofilled(&self) -> bool {
        self.control_state().autofilled()
    }

    pub fn selected_files(&self) -> &[SelectedFile] {
        self.control_state().selected_files()
    }

    pub fn checked(&self) -> bool {
        self.control_state().checked().unwrap_or(false)
    }

    pub fn checked_dirty(&self) -> bool {
        self.control_state().checked_dirty()
    }

    pub fn selected(&self) -> bool {
        self.control_state().selected().unwrap_or(false)
    }

    pub fn source_option(&self) -> Option<NativeNodeId> {
        self.control_state().source_option
    }

    pub(super) fn set_source_option(&mut self, option: NativeNodeId) {
        self.control_state_mut().source_option = Some(option);
    }

    pub fn select_children_parsing(&self) -> bool {
        self.control_state()
            .select_parser_aborted
            .as_ref()
            .is_some_and(|aborted| !aborted.load(Ordering::Relaxed))
    }

    pub fn output_default_value(&self) -> Option<&DomStringValue> {
        self.control_state().output_default_value()
    }

    pub fn select_explicit_none(&self) -> bool {
        self.control_state().select_explicit_none()
    }

    pub fn indeterminate(&self) -> bool {
        self.is_html_input()
            && self
                .indeterminate_override()
                .unwrap_or_else(|| self.has_attribute("defaultindeterminate"))
    }

    pub fn indeterminate_override(&self) -> Option<bool> {
        self.control_state().indeterminate_override()
    }

    /// Switches still store the IDL flag, but never expose a mixed checkbox state.
    pub fn is_indeterminate_checkbox(&self) -> bool {
        self.indeterminate()
            && self.input_type() == InputType::Checkbox
            && !self.has_attribute("switch")
    }

    pub fn blocks_form_submission(&self) -> bool {
        matches!(self.local_name(), "select" | "textarea")
            && self.namespace() == "http://www.w3.org/1999/xhtml"
            && self.control_state().blocks_form_submission()
    }

    pub fn script_async(&self) -> bool {
        self.has_attribute("async") || self.control_state().script_force_async()
    }

    pub fn script_already_started(&self) -> bool {
        self.control_state().script_already_started()
    }

    pub fn script_parser_inserted_for_prepare(&self) -> bool {
        self.control_state().script_parser_inserted_for_prepare()
    }

    pub fn script_text_internal_slot(&self) -> &str {
        self.control_state().script_text_internal_slot()
    }

    pub fn script_children_changed_by_api(&self) -> bool {
        self.control_state().script_children_changed_by_api()
    }

    pub fn link_explicitly_enabled(&self) -> bool {
        self.control_state().link_explicitly_enabled()
    }

    pub fn link_created_by_parser(&self) -> bool {
        self.is_html_element("link") && self.control_state().link_created_by_parser()
    }

    fn sanitized_input_value(&self, value: &DomStringValue) -> DomStringValue {
        let default_value = self.attribute_ns_dom_string("", "value");
        sanitize_input_dom_string_for_type_with_context(
            self.input_type(),
            value,
            InputValueSanitizationContext {
                multiple: self.has_attribute("multiple"),
                color_alpha: self.has_attribute("alpha"),
                color_space: ColorWellSpace::from_attribute(self.attribute("colorspace")),
                min: self.attribute("min"),
                max: self.attribute("max"),
                step: self.attribute("step"),
                value_attribute: default_value.as_ref(),
            },
        )
    }

    pub(crate) fn resanitize_input_value_after_parser_attributes(&mut self) -> bool {
        if !self.is_html_input() || self.input_value_dirty() {
            return false;
        }
        let source = self
            .attribute_ns_dom_string("", "value")
            .unwrap_or_default();
        let value = self.sanitized_input_value(&source);
        self.control_state_mut()
            .set_input_value_with_dirty(value, false)
    }

    pub(crate) fn input_value_reflects_content_attribute(&self) -> bool {
        self.is_html_input() && self.input_type().value_mode().reflects_content_attribute()
    }

    pub fn set_input_value(&mut self, value: impl Into<DomStringValue>) -> bool {
        let value = value.into();
        if self.input_value_reflects_content_attribute() {
            return self.set_attribute_ns_utf16_units(
                "value".to_owned(),
                String::new(),
                None,
                value.as_str_lossy().to_owned(),
                value.utf16_units().into_owned(),
            );
        }
        self.set_input_value_with_dirty(value, true)
    }

    /// Both native and detached clones inherit the current values and whether
    /// each value still follows its default.
    pub fn copy_input_or_textarea_state_from(&mut self, source: &Self) {
        if !self.is_html_input() && !self.is_html_textarea() {
            return;
        }
        self.copy_text_control_value_from(source);
        if self.is_html_input() {
            self.set_checked_with_dirty(source.checked(), source.checked_dirty());
            self.set_indeterminate_override(source.indeterminate_override());
        }
    }

    pub fn copy_text_control_value_from(&mut self, source: &Self) -> bool {
        let value = source.input_value_dom_string();
        if source.input_value_user_edited() {
            self.set_input_value_from_user_edit(value)
        } else {
            self.set_input_value_with_dirty(value, source.input_value_dirty())
        }
    }

    pub fn set_input_value_with_dirty(
        &mut self,
        value: impl Into<DomStringValue>,
        dirty: bool,
    ) -> bool {
        if !self.is_html_input() && !self.is_html_textarea() {
            return false;
        }
        let value = value.into();
        if self.is_html_input() && self.input_type() == InputType::File {
            if !value.is_empty() {
                return false;
            }
            return self.set_selected_files(Vec::new());
        }
        let value = if self.is_html_input() {
            self.sanitized_input_value(&value)
        } else {
            value
        };
        self.control_state_mut()
            .set_input_value_with_dirty(value, dirty)
    }

    pub fn set_autofilled(&mut self, autofilled: bool) -> bool {
        if !self.is_html_input() && !self.is_html_select() && !self.is_html_textarea() {
            return false;
        }
        self.control_state_mut().set_autofilled(autofilled)
    }

    pub(super) fn set_user_validity(&mut self, user_validity: bool) -> bool {
        if (self.user_validity() == user_validity && !self.user_validity_pending())
            || !self.supports_user_validity()
        {
            return false;
        }
        self.control_state_mut().set_user_validity(user_validity);
        true
    }

    pub(super) fn mark_user_validity_pending(&mut self) {
        self.control_state_mut().mark_user_validity_pending();
    }

    pub fn set_input_value_from_user_edit(&mut self, value: impl Into<DomStringValue>) -> bool {
        if !self.is_html_input() && !self.is_html_textarea() {
            return false;
        }
        if self.is_html_input() && self.input_type() == InputType::File {
            return false;
        }
        let value = value.into();
        let (value, editor_value) =
            if self.is_html_input() && self.input_type() == InputType::Number {
                // A leading plus and an unfinished fractional part are editable
                // even though neither is accepted by the value setter.
                let text = value.as_str_lossy();
                let number = text
                    .strip_prefix('+')
                    .filter(|rest| !rest.starts_with('-'))
                    .unwrap_or(text);
                let number = number.strip_suffix('.').unwrap_or(number);
                let number = if is_valid_number_input_value(number) {
                    number
                } else {
                    ""
                };
                if number == text {
                    (value, None)
                } else {
                    (DomStringValue::from(number), Some(value))
                }
            } else if self.is_html_input() {
                // Trimming each keystroke would turn "a@b c" into "a@bc" and
                // discard the spaces around addresses in a multiple email input.
                let sanitized = self.sanitized_input_value(&value);
                let retain_text = self.input_type() == InputType::Email && sanitized != value;
                (sanitized, retain_text.then_some(value))
            } else {
                (value, None)
            };
        let control_state = self.control_state_mut();
        let value_changed = control_state.set_input_value_from_user_edit(value, editor_value);
        let autofill_changed = control_state.set_autofilled(false);
        value_changed || autofill_changed
    }

    pub fn prepare_datalist_text_decoration_for_value_mutation(
        &mut self,
        has_connected_datalist: bool,
    ) -> bool {
        if !self.is_html_input()
            || !matches!(
                self.input_type(),
                InputType::Text | InputType::Tel | InputType::Url | InputType::Email
            )
        {
            return false;
        }
        self.control_state_mut()
            .prepare_datalist_text_decoration_for_value_mutation(has_connected_datalist)
    }

    pub fn set_selected_files(&mut self, files: Vec<SelectedFile>) -> bool {
        if !self.is_html_input() || self.input_type() != InputType::File {
            return false;
        }

        let fake_path = files
            .first()
            .map(|file| format!("C:\\fakepath\\{}", file.name))
            .unwrap_or_default();
        let control_state = self.control_state_mut();
        let files_changed = control_state.set_selected_files(files);
        let value_changed = control_state.set_input_value_with_dirty(&fake_path, true);
        files_changed || value_changed
    }

    pub fn set_checked(&mut self, checked: bool) -> bool {
        if !self.is_html_input() && !self.is_checkable_menu_item() {
            return false;
        }
        self.control_state_mut().set_checked(checked)
    }

    pub fn set_checked_with_dirty(&mut self, checked: bool, dirty: bool) -> bool {
        if !self.is_html_input() && !self.is_checkable_menu_item() {
            return false;
        }
        self.control_state_mut()
            .set_checked_with_dirty(checked, dirty)
    }

    pub fn set_selected(&mut self, selected: bool) -> bool {
        if !self.is_html_option() {
            return false;
        }
        self.control_state_mut().set_selected(selected)
    }

    pub fn selected_dirty(&self) -> bool {
        self.is_html_option() && self.control_state().selected_dirty()
    }

    pub fn set_selected_with_dirty(&mut self, selected: bool, dirty: bool) -> bool {
        if !self.is_html_option() {
            return false;
        }
        self.control_state_mut()
            .set_selected_with_dirty(selected, dirty)
    }

    pub fn set_output_default_value(&mut self, value: Option<DomStringValue>) -> bool {
        if !self.is_html_element("output") {
            return false;
        }
        self.control_state_mut().set_output_default_value(value)
    }

    pub fn set_select_explicit_none(&mut self, explicit_none: bool) -> bool {
        if !self.is_html_select() {
            return false;
        }
        self.control_state_mut()
            .set_select_explicit_none(explicit_none)
    }

    pub fn set_indeterminate(&mut self, indeterminate: bool) -> bool {
        self.set_indeterminate_override(Some(indeterminate))
    }

    pub(crate) fn set_indeterminate_override(&mut self, value: Option<bool>) -> bool {
        if !self.is_html_input() {
            return false;
        }
        self.control_state_mut().set_indeterminate_override(value)
    }

    pub fn set_blocks_form_submission(&mut self, blocks: bool) -> bool {
        if self.namespace() != "http://www.w3.org/1999/xhtml"
            || !matches!(self.local_name(), "select" | "textarea")
        {
            return false;
        }
        self.control_state_mut().set_blocks_form_submission(blocks)
    }

    pub fn set_script_force_async(&mut self, force_async: bool) -> bool {
        if !self.is_script_element() {
            return false;
        }
        self.control_state_mut().set_script_force_async(force_async)
    }

    pub fn set_script_already_started(&mut self, already_started: bool) -> bool {
        if !self.is_script_element() {
            return false;
        }
        self.control_state_mut()
            .set_script_already_started(already_started)
    }

    pub fn set_script_parser_inserted_for_prepare(&mut self, parser_inserted: bool) -> bool {
        if !self.is_script_element() {
            return false;
        }
        self.control_state_mut()
            .set_script_parser_inserted_for_prepare(parser_inserted)
    }

    pub fn set_script_text_internal_slot(&mut self, source: &str) -> bool {
        if !self.is_script_element() {
            return false;
        }
        self.control_state_mut()
            .set_script_text_internal_slot(source)
    }

    pub fn note_script_children_changed_by_api(&mut self) -> bool {
        if !self.is_script_element() {
            return false;
        }
        self.control_state_mut()
            .note_script_children_changed_by_api()
    }

    pub fn finish_parsing_script_children(&mut self, source: &str) -> bool {
        if !self.is_script_element() {
            return false;
        }
        self.control_state_mut()
            .finish_parsing_script_children(source)
    }

    pub(in crate::native) fn begin_parsing_children(
        &mut self,
        parser_aborted: &Arc<AtomicBool>,
    ) -> bool {
        if self.is_inline_style_element() {
            self.control_state_mut().begin_parsing_style_children();
            true
        } else if self.is_html_element("link") {
            self.control_state_mut().begin_parsing_link_children();
            true
        } else if self.is_html_select() {
            self.control_state_mut().select_parser_aborted = Some(Arc::clone(parser_aborted));
            true
        } else {
            self.is_script_element()
        }
    }

    pub(super) fn finish_parsing_select_children(&mut self) {
        self.control_state_mut().select_parser_aborted = None;
    }

    pub fn finish_parsing_link_children(&mut self) -> bool {
        if !self.is_html_element("link") {
            return false;
        }
        self.control_state_mut().finish_parsing_link_children()
    }

    pub fn style_children_parsing(&self) -> bool {
        self.control_state().style_children_parsing()
    }

    pub fn is_declarative_css_module(&self) -> bool {
        self.is_html_element("style")
            && self.control_state().style_is_module.unwrap_or_else(|| {
                self.attribute("type")
                    .is_some_and(|value| value.eq_ignore_ascii_case("module"))
            })
    }

    /// The first processing of a connected HTML style fixes its kind, even
    /// when the module has no specifier or its registration is rejected.
    pub fn begin_style_module_registration(&mut self) -> bool {
        if !self.is_html_element("style")
            || self.style_children_parsing()
            || self.control_state().style_is_module.is_some()
        {
            return false;
        }
        let is_module = self.is_declarative_css_module();
        self.control_state_mut().style_is_module = Some(is_module);
        is_module
    }

    pub fn finish_parsing_style_children(&mut self) -> bool {
        if !self.style_children_parsing() {
            return false;
        }
        self.control_state_mut().finish_parsing_style_children()
    }

    pub fn parser_associated_form_owner(&self) -> Option<NativeNodeId> {
        self.rare_data.parser_associated_form_owner()
    }

    pub fn set_parser_associated_form_owner(&mut self, owner: Option<NativeNodeId>) -> bool {
        self.rare_data.set_parser_associated_form_owner(owner)
    }

    pub fn set_link_explicitly_enabled(&mut self, explicitly_enabled: bool) -> bool {
        if !self.is_html_element("link") {
            return false;
        }
        self.control_state_mut()
            .set_link_explicitly_enabled(explicitly_enabled)
    }

    /// Advances only when a text control's endpoints or direction change.
    pub fn selection_revision(&self) -> u64 {
        self.control_state().selection_revision()
    }

    pub fn selection_start(&self) -> u32 {
        self.control_state().selection_start().unwrap_or(0)
    }

    pub fn selection_end(&self) -> u32 {
        self.control_state().selection_end().unwrap_or(0)
    }

    pub fn selection_direction(&self) -> &str {
        self.control_state().selection_direction().unwrap_or("none")
    }

    pub fn set_selection_range(&mut self, start: u32, end: u32) -> bool {
        if !self.is_html_input() && !self.is_html_textarea() {
            return false;
        }
        self.control_state_mut().set_selection_range(start, end)
    }

    pub fn set_selection_range_with_direction(
        &mut self,
        start: u32,
        end: u32,
        direction: &str,
    ) -> bool {
        if !self.is_html_input() && !self.is_html_textarea() {
            return false;
        }
        self.control_state_mut()
            .set_selection_range_with_direction(start, end, direction)
    }

    pub fn set_selection_start(&mut self, start: u32) -> bool {
        if !self.is_html_input() && !self.is_html_textarea() {
            return false;
        }
        self.control_state_mut().set_selection_start(start)
    }

    pub fn set_selection_end(&mut self, end: u32) -> bool {
        if !self.is_html_input() && !self.is_html_textarea() {
            return false;
        }
        self.control_state_mut().set_selection_end(end)
    }

    pub fn set_selection_direction(&mut self, direction: &str) -> bool {
        if !self.is_html_input() && !self.is_html_textarea() {
            return false;
        }
        self.control_state_mut().set_selection_direction(direction)
    }

    pub fn media_paused(&self) -> bool {
        self.control_state().media_paused().unwrap_or(true)
    }

    pub fn media_preserves_pitch(&self) -> bool {
        self.control_state().media_preserves_pitch()
    }

    pub fn media_audio_source_created(&self) -> bool {
        self.control_state().media_audio_source_created()
    }

    pub fn mark_media_audio_source_created(&mut self) {
        self.control_state_mut().mark_media_audio_source_created();
    }

    pub fn set_media_paused(&mut self, paused: bool) -> bool {
        if !self.is_html_media() {
            return false;
        }
        self.control_state_mut().set_media_paused(paused)
    }

    pub fn set_media_preserves_pitch(&mut self, preserves_pitch: bool) -> bool {
        if !self.is_html_media() {
            return false;
        }
        self.control_state_mut()
            .set_media_preserves_pitch(preserves_pitch)
    }

    pub fn media_volume(&self) -> f64 {
        self.control_state().media_volume().unwrap_or(1.0)
    }

    pub fn set_media_volume(&mut self, volume: f64) -> bool {
        if !self.is_html_media() {
            return false;
        }
        self.control_state_mut().set_media_volume(volume)
    }

    pub fn media_muted(&self) -> bool {
        self.is_html_media()
            && self
                .control_state()
                .media_muted()
                .unwrap_or_else(|| self.has_attribute("muted"))
    }

    pub fn set_media_muted(&mut self, muted: bool) -> bool {
        if !self.is_html_media() {
            return false;
        }
        self.control_state_mut().set_media_muted(muted)
    }

    pub fn media_seeking(&self) -> bool {
        self.control_state().media_seeking().unwrap_or(false)
    }

    pub fn media_seek_token(&self) -> u64 {
        self.control_state().media_seek_token()
    }

    pub fn set_media_seeking(&mut self, seeking: bool) -> bool {
        if !self.is_html_media() {
            return false;
        }
        self.control_state_mut().set_media_seeking(seeking)
    }

    pub fn advance_media_seek_token(&mut self) -> Option<u64> {
        self.is_html_media()
            .then(|| self.control_state_mut().advance_media_seek_token())
    }

    pub fn media_playback_rate(&self) -> f64 {
        self.control_state().media_playback_rate().unwrap_or(1.0)
    }

    pub fn media_default_playback_rate(&self) -> f64 {
        self.control_state()
            .media_default_playback_rate()
            .unwrap_or(1.0)
    }

    pub fn set_media_playback_rate(&mut self, rate: f64) -> bool {
        if !self.is_html_media() {
            return false;
        }
        self.control_state_mut().set_media_playback_rate(rate)
    }

    pub fn set_media_default_playback_rate(&mut self, rate: f64) -> bool {
        if !self.is_html_media() {
            return false;
        }
        self.control_state_mut()
            .set_media_default_playback_rate(rate)
    }

    pub fn media_current_time(&self) -> f64 {
        self.control_state().media_current_time().unwrap_or(0.0)
    }

    pub fn media_current_src(&self) -> &str {
        self.control_state().media_current_src()
    }

    pub fn set_media_current_src(&mut self, selected_url: &str) {
        if self.is_html_media() {
            self.control_state_mut().set_media_current_src(selected_url);
        }
    }

    pub fn media_default_start_position(&self) -> Option<f64> {
        self.control_state().media_default_start_position()
    }

    pub fn set_media_default_start_position(&mut self, position: f64) -> bool {
        if !self.is_html_media() {
            return false;
        }
        self.control_state_mut()
            .set_media_default_start_position(position)
    }

    pub fn take_media_default_start_position(&mut self) -> Option<f64> {
        self.media_default_start_position()?;
        self.control_state_mut().take_media_default_start_position()
    }

    pub fn set_media_current_time(&mut self, current_time: f64) -> bool {
        if !self.is_html_media() {
            return false;
        }
        self.control_state_mut()
            .set_media_current_time(current_time)
    }

    pub fn media_ready_state(&self) -> u32 {
        self.control_state().media_ready_state().unwrap_or(0)
    }

    pub fn set_media_ready_state(&mut self, ready_state: u32) -> bool {
        if !self.is_html_media() {
            return false;
        }
        self.control_state_mut().set_media_ready_state(ready_state)
    }

    pub fn media_network_state(&self) -> u32 {
        self.control_state().media_network_state().unwrap_or(0)
    }

    pub fn media_error_code(&self) -> Option<u32> {
        self.control_state().media_error_code()
    }

    pub fn scroll_top(&self) -> f64 {
        self.control_state().scroll_top().unwrap_or(0.0)
    }

    pub fn image_load_dispatched(&self) -> bool {
        self.control_state().image_load_dispatched()
    }

    pub fn image_source_selection_started(&self) -> bool {
        self.control_state().image_source_selection_started
    }

    pub fn note_image_source_selection(&mut self, has_candidate: bool) {
        if self.is_html_element("img") {
            let state = self.control_state_mut();
            state.image_source_selection_started = true;
            state.image_fallback = !has_candidate;
        }
    }

    /// An unsourced placeholder can enter fallback on any insertion. Editing
    /// alt/title while connected changes only the content of that fallback.
    pub(in crate::native) fn connect_image_presentation(&mut self) {
        if self.is_html_element("img")
            && self
                .attribute_ns("", "alt")
                .or_else(|| self.attribute_ns("", "title"))
                .is_some_and(|text| !text.is_empty())
        {
            self.control_state_mut().image_fallback = true;
        }
    }

    pub fn image_fallback(&self) -> bool {
        self.control_state().image_fallback
    }

    pub fn cryptographic_nonce(&self) -> Option<&str> {
        self.control_state().cryptographic_nonce()
    }

    pub fn set_image_load_dispatched(&mut self, dispatched: bool) -> bool {
        if !self.is_html_element("img")
            && !self.is_html_element("object")
            && !self.is_html_element("embed")
        {
            return false;
        }
        self.control_state_mut()
            .set_image_load_dispatched(dispatched)
    }

    pub fn set_cryptographic_nonce(&mut self, nonce: Option<String>) -> bool {
        if self.cryptographic_nonce() == nonce.as_deref() {
            return false;
        }
        self.control_state_mut().set_cryptographic_nonce(nonce)
    }

    pub fn set_scroll_top(&mut self, scroll_top: f64) -> bool {
        if self.scroll_top() == scroll_top {
            return false;
        }
        self.control_state_mut().set_scroll_top(scroll_top)
    }

    pub fn scroll_left(&self) -> f64 {
        self.control_state().scroll_left().unwrap_or(0.0)
    }

    pub fn set_scroll_left(&mut self, scroll_left: f64) -> bool {
        if self.scroll_left() == scroll_left {
            return false;
        }
        self.control_state_mut().set_scroll_left(scroll_left)
    }

    pub fn custom_validation_message(&self) -> &str {
        self.control_state().custom_validation_message()
    }

    pub fn set_custom_validation_message(&mut self, message: &str) -> bool {
        if self.namespace() != "http://www.w3.org/1999/xhtml"
            || !matches!(
                self.local_name.as_ref(),
                "button"
                    | "fieldset"
                    | "input"
                    | "object"
                    | "output"
                    | "rangegroup"
                    | "select"
                    | "textarea"
            )
        {
            return false;
        }
        self.control_state_mut()
            .set_custom_validation_message(message)
    }

    pub fn popover_open(&self) -> bool {
        self.control_state().popover_open()
    }

    pub fn web_mcp_form_active(&self) -> bool {
        self.control_state().web_mcp_form_active()
    }

    pub fn web_mcp_submit_active(&self) -> bool {
        self.control_state().web_mcp_submit_active()
    }

    pub fn set_web_mcp_activity(&mut self, form: bool, submit: bool) -> bool {
        self.control_state_mut().set_web_mcp_activity(form, submit)
    }

    pub fn dialog_modal(&self) -> bool {
        self.control_state().dialog_modal()
    }

    pub fn dialog_modal_generation(&self) -> u64 {
        self.control_state().dialog_modal_generation()
    }

    pub fn dialog_previously_focused_element(&self) -> Option<NativeNodeId> {
        self.control_state().dialog_previously_focused_element()
    }

    pub fn dialog_return_value(&self) -> &str {
        self.control_state().dialog_return_value()
    }

    pub fn custom_states(&self) -> &IndexSet<String> {
        self.control_state().custom_states()
    }

    pub fn has_custom_state(&self, state: &str) -> bool {
        self.control_state().has_custom_state(state)
    }

    pub fn canonical_popover_state(raw: &str) -> &'static str {
        if raw.is_empty() || raw.eq_ignore_ascii_case("auto") {
            "auto"
        } else if raw.eq_ignore_ascii_case("hint") {
            "hint"
        } else {
            "manual"
        }
    }

    pub fn popover_state_for_attribute(&self, value: Option<&str>) -> Option<&'static str> {
        value
            .map(Self::canonical_popover_state)
            .or_else(|| self.is_html_element("menulist").then_some("auto"))
    }

    pub fn set_popover_open(&mut self, open: bool) -> bool {
        if self.namespace() != "http://www.w3.org/1999/xhtml" {
            return false;
        }
        self.control_state_mut().set_popover_open(open)
    }

    pub fn set_dialog_modal(&mut self, modal: bool) -> bool {
        if !self.is_html_element("dialog") {
            return false;
        }
        self.control_state_mut().set_dialog_modal(modal)
    }

    pub fn set_dialog_previously_focused_element(&mut self, element: Option<NativeNodeId>) -> bool {
        if !self.is_html_element("dialog") {
            return false;
        }
        self.control_state_mut()
            .set_dialog_previously_focused_element(element)
    }

    pub fn set_dialog_return_value(&mut self, value: &str) -> bool {
        if !self.is_html_element("dialog") {
            return false;
        }
        self.control_state_mut().set_dialog_return_value(value)
    }

    pub fn insert_custom_state(&mut self, state: &str) -> bool {
        self.control_state_mut().insert_custom_state(state)
    }

    pub fn remove_custom_state(&mut self, state: &str) -> bool {
        self.control_state_mut().remove_custom_state(state)
    }

    pub fn clear_custom_states(&mut self) -> bool {
        self.control_state_mut().clear_custom_states()
    }

    pub fn set_media_network_state(&mut self, network_state: u32) -> bool {
        if !self.is_html_media() {
            return false;
        }
        self.control_state_mut()
            .set_media_network_state(network_state)
    }

    pub fn set_media_error_code(&mut self, error_code: Option<u32>) -> bool {
        if !self.is_html_media() {
            return false;
        }
        self.control_state_mut().set_media_error_code(error_code)
    }

    pub fn option_value(&self, dom: &NativeDom, handle: NativeNodeId) -> String {
        self.option_value_dom_string(dom, handle)
            .as_str_lossy()
            .to_owned()
    }

    pub fn option_value_dom_string(&self, dom: &NativeDom, handle: NativeNodeId) -> DomStringValue {
        self.attribute_ns_dom_string("", "value")
            .unwrap_or_else(|| self.option_text_dom_string(dom, handle))
    }

    pub fn option_text(&self, dom: &NativeDom, handle: NativeNodeId) -> String {
        self.option_text_dom_string(dom, handle)
            .as_str_lossy()
            .to_owned()
    }

    pub fn option_text_dom_string(&self, dom: &NativeDom, handle: NativeNodeId) -> DomStringValue {
        html_aware_text_content(dom, handle, false)
    }

    pub(crate) fn optgroup_label(&self, dom: &NativeDom, handle: NativeNodeId) -> Option<String> {
        if let Some(first) = dom.node(handle)?.first_element_child(dom)
            && dom.is_html_element_named(first, "legend")
        {
            return Some(
                html_aware_text_content(dom, first, true)
                    .as_str_lossy()
                    .to_owned(),
            );
        }
        self.attribute("label").map(str::to_owned)
    }

    pub fn option_label(&self, dom: &NativeDom, handle: NativeNodeId) -> String {
        self.option_label_dom_string(dom, handle)
            .as_str_lossy()
            .to_owned()
    }

    pub fn option_label_dom_string(&self, dom: &NativeDom, handle: NativeNodeId) -> DomStringValue {
        self.attribute_ns_dom_string("", "label")
            .unwrap_or_else(|| self.option_text_dom_string(dom, handle))
    }

    pub fn select_value(
        &self,
        dom: &NativeDom,
        handle: NativeNodeId,
        is_selected: impl Fn(NativeNodeId) -> bool,
    ) -> String {
        if !self.is_html_select() {
            return String::new();
        }

        for descendant in dom.elements_by_tag_name(handle, "option", false) {
            let Some(option) = dom.node(descendant).and_then(Node::as_element) else {
                continue;
            };
            if !option.is_html_option() {
                continue;
            }
            if is_selected(descendant) {
                return option.option_value(dom, descendant);
            }
        }

        String::new()
    }

    pub fn template_contents(&self) -> Option<NativeNodeId> {
        self.rare_data.template_contents()
    }

    pub fn set_template_contents(&mut self, template_contents: Option<NativeNodeId>) {
        self.rare_data.set_template_contents(template_contents);
    }

    fn sync_control_state_from_attribute(
        &mut self,
        attribute_namespace: &str,
        attribute_name: &str,
        attribute_value: Option<&str>,
        presence_changed: bool,
        previous_input_type: InputType,
        source: AttributeMutationSource,
    ) {
        if !attribute_namespace.is_empty()
            || (!presence_changed
                && ((attribute_name == "selected" && self.is_html_option())
                    || (attribute_name == "defaultchecked" && self.is_checkable_menu_item())))
        {
            return;
        }
        let is_html_input =
            self.namespace() == "http://www.w3.org/1999/xhtml" && self.local_name() == "input";
        // Parser tokens define the initial attributes together. Only a script
        // type change reflects an existing live value back into the attribute.
        if is_html_input
            && attribute_name == "type"
            && source == AttributeMutationSource::Script
            && let Some(value) =
                self.input_type_change_value_attribute(previous_input_type, self.input_type())
        {
            self.set_attribute_ns_utf16_units(
                "value".to_owned(),
                String::new(),
                None,
                value.as_str_lossy().to_owned(),
                value.utf16_units().into_owned(),
            );
        }
        let input_value_attribute = is_html_input
            .then(|| self.attribute_ns_dom_string("", "value"))
            .flatten();
        let input_min = is_html_input
            .then(|| self.attribute_ns("", "min").map(str::to_owned))
            .flatten();
        let input_max = is_html_input
            .then(|| self.attribute_ns("", "max").map(str::to_owned))
            .flatten();
        let input_step = is_html_input
            .then(|| self.attribute_ns("", "step").map(str::to_owned))
            .flatten();
        let input_type = self.input_type();
        let is_color_input = is_html_input && input_type == InputType::Color;
        let input_context = InputValueSanitizationContext {
            multiple: is_html_input && self.has_attribute_ns("", "multiple"),
            color_alpha: is_color_input && self.has_attribute_ns("", "alpha"),
            color_space: ColorWellSpace::from_attribute(
                is_color_input
                    .then(|| self.attribute_ns("", "colorspace"))
                    .flatten(),
            ),
            min: input_min.as_deref(),
            max: input_max.as_deref(),
            step: input_step.as_deref(),
            value_attribute: input_value_attribute.as_ref(),
        };
        if is_html_input && attribute_name == "type" {
            self.control_state_mut().change_input_type(
                previous_input_type,
                input_type,
                input_context,
            );
            return;
        }
        self.rare_data.sync_control_state_from_attribute(
            self.namespace.as_ref(),
            self.local_name.as_ref(),
            input_type,
            input_context,
            attribute_name,
            attribute_value,
        );
    }

    fn invalidate_svg_attribute_at(&mut self, index: usize) {
        let attribute = &self.attributes[index];
        self.rare_data
            .invalidate_svg_attribute(attribute.namespace(), attribute.local_name());
    }

    pub(crate) fn input_type_change_value_attribute(
        &self,
        previous: InputType,
        current: InputType,
    ) -> Option<DomStringValue> {
        if !self.is_html_input()
            || previous == current
            || previous.value_mode() != InputValueMode::Value
            || !current.value_mode().reflects_content_attribute()
        {
            return None;
        }
        self.control_state()
            .input_value()
            .filter(|value| !value.is_empty())
            .cloned()
    }

    pub fn set_attribute(
        &mut self,
        local_name: String,
        namespace: String,
        prefix: Option<String>,
        value: String,
    ) -> bool {
        self.set_attribute_with_source(
            local_name,
            namespace,
            prefix,
            value,
            AttributeMutationSource::Script,
        )
    }

    pub(crate) fn set_attribute_from_parser(
        &mut self,
        attribute: &Attribute,
        source_location: Option<std::sync::Arc<super::SourceLocation>>,
    ) -> bool {
        let changed = self.set_attribute_with_source(
            attribute.local_name().to_owned(),
            attribute.namespace().to_owned(),
            attribute.prefix().map(str::to_owned),
            attribute.value().to_owned(),
            AttributeMutationSource::Parser,
        );
        if attribute.namespace().is_empty() && attribute.local_name().starts_with("on") {
            self.set_attribute_source_location("", attribute.local_name(), source_location);
        }
        changed
    }

    pub fn attribute_source_location(
        &self,
        namespace: &str,
        local_name: &str,
    ) -> Option<&std::sync::Arc<super::SourceLocation>> {
        self.rare_data
            .attribute_source_location(namespace, local_name)
    }

    /// Source metadata does not change the attribute's DOM value or run mutation steps.
    pub fn set_attribute_source_location(
        &mut self,
        namespace: &str,
        local_name: &str,
        location: Option<std::sync::Arc<super::SourceLocation>>,
    ) {
        if let Some(attribute) = self.attributes.iter().find(|attribute| {
            attribute.namespace() == namespace && attribute.local_name() == local_name
        }) {
            let location =
                location.filter(|_| namespace.is_empty() && local_name.starts_with("on"));
            self.rare_data
                .set_attribute_source_location(attribute, location);
        }
    }

    fn set_attribute_with_source(
        &mut self,
        local_name: String,
        namespace: String,
        prefix: Option<String>,
        value: String,
        source: AttributeMutationSource,
    ) -> bool {
        let previous_input_type = self.input_type();
        self.synchronize_element_reference_attribute(&namespace, &local_name);
        let next_value = value.clone();
        let index = self.attributes.iter().position(|attribute| match source {
            AttributeMutationSource::Script => attribute.name_matches(&local_name),
            AttributeMutationSource::Parser => {
                attribute.namespace() == namespace && attribute.local_name() == local_name
            }
        });
        if let Some(index) = index {
            // Attribute change steps run even when the value is unchanged.
            // A script write must discard the previous parser provenance.
            self.rare_data
                .set_attribute_source_location(&self.attributes[index], None);
            // An existing attribute retains its namespace and qualified name.
            if self.attributes[index].value() == value
                && self
                    .rare_data
                    .attribute_utf16_units(&self.attributes[index])
                    .is_none()
            {
                self.invalidate_svg_attribute_at(index);
                return false;
            }
            self.attributes[index].set_value(value);
            self.invalidate_svg_attribute_at(index);
            self.rare_data
                .set_attribute_utf16_units(&self.attributes[index], None);
            let attribute_local_name = self.attributes[index].local_name.clone();
            let attribute_namespace = self.attributes[index].namespace.clone();
            self.sync_control_state_from_attribute(
                attribute_namespace.as_ref(),
                attribute_local_name.as_ref(),
                Some(&next_value),
                false,
                previous_input_type,
                source,
            );
            return true;
        }

        let attribute = Attribute::new(local_name, namespace, prefix, value);
        let attribute_local_name = attribute.local_name.clone();
        let attribute_namespace = attribute.namespace.clone();
        self.rare_data
            .invalidate_svg_attribute(attribute.namespace(), attribute.local_name());
        self.attributes.push(attribute);
        self.sync_control_state_from_attribute(
            attribute_namespace.as_ref(),
            attribute_local_name.as_ref(),
            Some(&next_value),
            true,
            previous_input_type,
            source,
        );
        true
    }

    pub fn set_attribute_utf16_units(
        &mut self,
        local_name: String,
        namespace: String,
        prefix: Option<String>,
        value: String,
        units: Vec<u16>,
    ) -> bool {
        let previous_input_type = self.input_type();
        self.synchronize_element_reference_attribute(&namespace, &local_name);
        let next_value = value.clone();
        let value_utf16_units =
            utf16_units_contain_unpaired_surrogate(&units).then(|| units.into_boxed_slice());
        if let Some(index) = self
            .attributes
            .iter()
            .position(|attribute| attribute.name_matches(&local_name))
        {
            self.rare_data
                .set_attribute_source_location(&self.attributes[index], None);
            if self.attributes[index].value() == value
                && self
                    .rare_data
                    .attribute_utf16_units(&self.attributes[index])
                    == value_utf16_units.as_deref()
            {
                self.invalidate_svg_attribute_at(index);
                return false;
            }
            self.attributes[index].set_value(value);
            self.invalidate_svg_attribute_at(index);
            self.rare_data
                .set_attribute_utf16_units(&self.attributes[index], value_utf16_units);
            let attribute_local_name = self.attributes[index].local_name.clone();
            let attribute_namespace = self.attributes[index].namespace.clone();
            self.sync_control_state_from_attribute(
                attribute_namespace.as_ref(),
                attribute_local_name.as_ref(),
                Some(&next_value),
                false,
                previous_input_type,
                AttributeMutationSource::Script,
            );
            return true;
        }

        let attribute = Attribute::new(local_name, namespace, prefix, value);
        let attribute_local_name = attribute.local_name.clone();
        let attribute_namespace = attribute.namespace.clone();
        self.rare_data
            .invalidate_svg_attribute(attribute.namespace(), attribute.local_name());
        self.attributes.push(attribute);
        let attribute = self
            .attributes
            .last()
            .expect("new attribute must be present");
        self.rare_data
            .set_attribute_utf16_units(attribute, value_utf16_units);
        self.sync_control_state_from_attribute(
            attribute_namespace.as_ref(),
            attribute_local_name.as_ref(),
            Some(&next_value),
            true,
            previous_input_type,
            AttributeMutationSource::Script,
        );
        true
    }

    pub fn set_attribute_ns(
        &mut self,
        local_name: String,
        namespace: String,
        prefix: Option<String>,
        value: String,
    ) -> bool {
        self.set_attribute_ns_with_utf16_units(local_name, namespace, prefix, value, None, false)
    }

    pub fn set_attribute_ns_utf16_units(
        &mut self,
        local_name: String,
        namespace: String,
        prefix: Option<String>,
        value: String,
        units: Vec<u16>,
    ) -> bool {
        self.set_attribute_ns_with_utf16_units(
            local_name,
            namespace,
            prefix,
            value,
            Some(units),
            false,
        )
    }

    pub(super) fn set_attribute_ns_with_utf16_units(
        &mut self,
        local_name: String,
        namespace: String,
        prefix: Option<String>,
        value: String,
        units: Option<Vec<u16>>,
        replace_existing_prefix: bool,
    ) -> bool {
        let units = units
            .filter(|units| utf16_units_contain_unpaired_surrogate(units))
            .map(Vec::into_boxed_slice);
        let previous_input_type = self.input_type();
        self.synchronize_element_reference_attribute(&namespace, &local_name);
        let next_value = value.clone();
        if let Some(index) = self.attributes.iter().position(|attribute| {
            attribute.local_name() == local_name && attribute.namespace() == namespace
        }) {
            self.rare_data
                .set_attribute_source_location(&self.attributes[index], None);
            let prefix_changed =
                replace_existing_prefix && self.attributes[index].prefix() != prefix.as_deref();
            if !prefix_changed
                && self.attributes[index].value() == value
                && self
                    .rare_data
                    .attribute_utf16_units(&self.attributes[index])
                    == units.as_deref()
            {
                self.invalidate_svg_attribute_at(index);
                return false;
            }
            if prefix_changed {
                self.attributes[index].prefix = prefix.map(Into::into);
            }
            self.attributes[index].set_value(value);
            self.invalidate_svg_attribute_at(index);
            self.rare_data
                .set_attribute_utf16_units(&self.attributes[index], units);
            self.sync_control_state_from_attribute(
                &namespace,
                &local_name,
                Some(&next_value),
                false,
                previous_input_type,
                AttributeMutationSource::Script,
            );
            return true;
        }

        let attribute = Attribute::new(local_name, namespace, prefix, value);
        let attribute_local_name = attribute.local_name.clone();
        let attribute_namespace = attribute.namespace.clone();
        self.rare_data
            .invalidate_svg_attribute(attribute.namespace(), attribute.local_name());
        self.attributes.push(attribute);
        let attribute = self
            .attributes
            .last()
            .expect("new attribute must be present");
        self.rare_data.set_attribute_utf16_units(attribute, units);
        self.sync_control_state_from_attribute(
            attribute_namespace.as_ref(),
            attribute_local_name.as_ref(),
            Some(&next_value),
            true,
            previous_input_type,
            AttributeMutationSource::Script,
        );
        true
    }

    fn did_remove_attribute(&mut self, attribute: &Attribute, previous_input_type: InputType) {
        self.rare_data
            .invalidate_svg_attribute(attribute.namespace(), attribute.local_name());
        self.rare_data.set_attribute_utf16_units(attribute, None);
        self.rare_data
            .set_attribute_source_location(attribute, None);
        if self.is_html_element("dialog")
            && self.dialog_modal()
            && attribute.namespace().is_empty()
            && attribute.local_name() == "open"
        {
            // Removing open ends the close request without running the node's
            // removing steps or changing its modal/top-layer registration.
            self.control_state_mut().invalidate_dialog_modal_opening();
        }
        self.sync_control_state_from_attribute(
            attribute.namespace.as_ref(),
            attribute.local_name.as_ref(),
            None,
            true,
            previous_input_type,
            AttributeMutationSource::Script,
        );
    }

    pub fn remove_attribute(&mut self, name: &str) -> bool {
        let previous_input_type = self.input_type();
        self.synchronize_element_reference_attribute("", name);
        let Some(index) = self
            .attributes
            .iter()
            .position(|attribute| attribute.name_matches(name))
        else {
            return false;
        };
        let attribute = self.attributes.remove(index);
        self.did_remove_attribute(&attribute, previous_input_type);
        true
    }

    pub fn remove_attribute_ns(&mut self, namespace: &str, local_name: &str) -> bool {
        let previous_input_type = self.input_type();
        self.synchronize_element_reference_attribute(namespace, local_name);
        let Some(index) = self.attributes.iter().position(|attribute| {
            attribute.namespace() == namespace && attribute.local_name() == local_name
        }) else {
            return false;
        };
        let attribute = self.attributes.remove(index);
        self.did_remove_attribute(&attribute, previous_input_type);
        true
    }

    pub fn qualified_name(&self) -> String {
        self.qualified_name_cow().into_owned()
    }

    pub(in crate::native) fn qualified_name_cow(&self) -> Cow<'_, str> {
        match self.prefix() {
            Some(prefix) if !prefix.is_empty() => {
                Cow::Owned(format!("{prefix}:{}", self.local_name))
            }
            _ => Cow::Borrowed(self.local_name()),
        }
    }
}

pub(super) fn parse_html_non_negative_integer(value: &str) -> Option<u32> {
    let mut chars = value
        .chars()
        .skip_while(|ch| matches!(ch, '\t' | '\n' | '\u{000c}' | '\r' | ' '));
    let negative = match chars.clone().next() {
        Some('+') => {
            chars.next();
            false
        }
        Some('-') => {
            chars.next();
            true
        }
        _ => false,
    };

    let mut value = 0_u32;
    let mut had_digit = false;
    for ch in chars {
        let Some(digit) = ch.to_digit(10) else {
            break;
        };
        had_digit = true;
        value = value.saturating_mul(10).saturating_add(digit);
    }

    (had_digit && (!negative || value == 0)).then_some(value)
}

fn utf16_units_contain_unpaired_surrogate(units: &[u16]) -> bool {
    let mut index = 0;
    while index < units.len() {
        let unit = units[index];
        if (0xD800..=0xDBFF).contains(&unit) {
            if units
                .get(index + 1)
                .is_some_and(|next| (0xDC00..=0xDFFF).contains(next))
            {
                index += 2;
                continue;
            }
            return true;
        }
        if (0xDC00..=0xDFFF).contains(&unit) {
            return true;
        }
        index += 1;
    }
    false
}
