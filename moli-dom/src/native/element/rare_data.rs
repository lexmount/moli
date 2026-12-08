use std::sync::{Arc, LazyLock};

use html5ever::{LocalName, Namespace};
use thin_vec::ThinVec;

use super::svg::SvgDomState;
use super::{Attribute, CustomElementState, ElementControlState, Prefix, SvgUserTransform};
use crate::forms::{FormControlValidity, InputType, InputValueSanitizationContext};
use crate::native::{DomStringValue, ElementReference, NativeNodeId, SourceLocation};

static EMPTY_CONTROL_STATE: LazyLock<ElementControlState> =
    LazyLock::new(ElementControlState::default);

/// State that is absent from the common `Element` record until an element
/// actually needs one of the stateful Web API surfaces.
///
/// The boxed header keeps uncommon identity fields and optional state components
/// behind one pointer. Node snapshots share each component until it is changed.
#[derive(Debug, Clone, Default)]
pub(super) struct ElementRareData {
    payload: Option<Box<ElementRareDataPayload>>,
}

#[derive(Debug, Clone, Default)]
struct ElementRareDataPayload {
    control_state: Option<Arc<ElementControlState>>,
    svg_state: Option<Arc<SvgDomState>>,
    custom_element_state: Option<CustomElementState>,
    // Qualified name lookups only need this atom on prefixed elements.
    prefix: Option<Prefix>,
    associations: Option<Box<ElementAssociations>>,
    custom_element_is_name: Option<Arc<DomStringValue>>,
    keep_custom_element_registry_null: bool,
    parser_associated_form_owner: Option<NativeNodeId>,
    template_contents: Option<NativeNodeId>,
}

#[derive(Debug, Clone, Default)]
struct ElementAssociations {
    // Different namespaces can use the same qualified name on one element.
    attribute_utf16_units: ThinVec<(Namespace, LocalName, Box<[u16]>)>,
    attribute_source_locations: ThinVec<(Namespace, LocalName, Arc<SourceLocation>)>,
    reference: Option<ElementReference>,
    internals_reference_attributes: ThinVec<(LocalName, Box<[ElementReference]>)>,
    internals_content_attributes: ThinVec<(LocalName, DomStringValue)>,
    internals_form_validity: Option<FormControlValidity>,
}

impl ElementAssociations {
    fn is_empty(&self) -> bool {
        self.reference.is_none()
            && self.attribute_utf16_units.is_empty()
            && self.attribute_source_locations.is_empty()
            && self.internals_reference_attributes.is_empty()
            && self.internals_content_attributes.is_empty()
            && self.internals_form_validity.is_none()
    }
}

impl ElementRareDataPayload {
    fn is_empty(&self) -> bool {
        self.control_state.is_none()
            && self.svg_state.is_none()
            && self.custom_element_state.is_none()
            && self.prefix.is_none()
            && self.associations.is_none()
            && self.custom_element_is_name.is_none()
            && !self.keep_custom_element_registry_null
            && self.parser_associated_form_owner.is_none()
            && self.template_contents.is_none()
    }
}

impl ElementRareData {
    pub(super) fn reference(&self) -> Option<ElementReference> {
        self.payload.as_deref()?.associations.as_deref()?.reference
    }

    pub(super) fn ensure_reference(&mut self) -> ElementReference {
        *self
            .associations_mut()
            .reference
            .get_or_insert_with(ElementReference::new)
    }

    pub(super) fn internals_element_references(&self, name: &str) -> Option<&[ElementReference]> {
        self.payload
            .as_deref()?
            .associations
            .as_deref()?
            .internals_reference_attributes
            .iter()
            .find_map(|(attribute, references)| {
                (AsRef::<str>::as_ref(attribute) == name).then_some(references.as_ref())
            })
    }

    pub(super) fn set_internals_element_references(
        &mut self,
        name: &str,
        references: Option<Vec<ElementReference>>,
    ) {
        if let Some(references) = references {
            let attributes = &mut self.associations_mut().internals_reference_attributes;
            let references = references.into_boxed_slice();
            if let Some((_, current)) = attributes
                .iter_mut()
                .find(|(attribute, _)| AsRef::<str>::as_ref(attribute) == name)
            {
                *current = references;
            } else {
                attributes.push((LocalName::from(name), references));
            }
        } else if let Some(payload) = self.payload.as_deref_mut()
            && let Some(associations) = payload.associations.as_deref_mut()
        {
            associations
                .internals_reference_attributes
                .retain(|(attribute, _)| AsRef::<str>::as_ref(attribute) != name);
            self.release_empty_associations();
        }
    }

    pub(super) fn internals_content_attribute(&self, name: &str) -> Option<&DomStringValue> {
        self.payload
            .as_deref()?
            .associations
            .as_deref()?
            .internals_content_attributes
            .iter()
            .find_map(|(attribute, value)| {
                (AsRef::<str>::as_ref(attribute) == name).then_some(value)
            })
    }

    pub(super) fn set_internals_content_attribute(
        &mut self,
        name: &str,
        value: Option<DomStringValue>,
    ) {
        if let Some(value) = value {
            let attributes = &mut self.associations_mut().internals_content_attributes;
            if let Some((_, current)) = attributes
                .iter_mut()
                .find(|(attribute, _)| AsRef::<str>::as_ref(attribute) == name)
            {
                *current = value;
            } else {
                attributes.push((LocalName::from(name), value));
            }
        } else if let Some(payload) = self.payload.as_deref_mut()
            && let Some(associations) = payload.associations.as_deref_mut()
        {
            associations
                .internals_content_attributes
                .retain(|(attribute, _)| AsRef::<str>::as_ref(attribute) != name);
            self.release_empty_associations();
        }
    }

    pub(super) fn native_node_references(&self) -> Vec<NativeNodeId> {
        let Some(payload) = self.payload.as_deref() else {
            return Vec::new();
        };
        let mut references = Vec::new();
        references.extend(payload.parser_associated_form_owner);
        references.extend(payload.template_contents);
        if let Some(control) = &payload.control_state {
            references.extend(control.native_node_references());
        }
        references
    }

    pub(super) fn remap_native_node_references(
        &mut self,
        handles: &std::collections::HashMap<NativeNodeId, NativeNodeId>,
    ) {
        let Some(payload) = self.payload.as_deref_mut() else {
            return;
        };
        if let Some(owner) = payload.parser_associated_form_owner.as_mut() {
            *owner = handles[owner];
        }
        if let Some(contents) = payload.template_contents.as_mut() {
            *contents = handles[contents];
        }
        if let Some(control) = payload.control_state.as_mut() {
            Arc::make_mut(control).remap_native_node_references(handles);
        }
    }

    pub(super) fn svg_user_transform(&self) -> SvgUserTransform {
        self.svg_state()
            .and_then(|state| state.user_transform.as_deref())
            .copied()
            .unwrap_or_default()
    }

    pub(super) fn set_svg_user_transform(&mut self, value: SvgUserTransform) {
        if !value.is_default() {
            let transform = self
                .svg_state_mut()
                .user_transform
                .get_or_insert_with(Box::default);
            **transform = value;
            return;
        }
        let Some(payload) = self.payload.as_deref_mut() else {
            return;
        };
        let Some(state) = payload
            .svg_state
            .as_mut()
            .filter(|state| state.user_transform.is_some())
        else {
            return;
        };
        let state = Arc::make_mut(state);
        state.user_transform = None;
        if state.is_empty() {
            payload.svg_state = None;
        }
        self.release_empty_payload();
    }

    pub(super) fn from_element_parts(
        namespace: &str,
        local_name: &str,
        prefix: Option<Prefix>,
        attributes: &[Attribute],
        custom_element_state: CustomElementState,
    ) -> Self {
        let control_state =
            ElementControlState::from_element_parts(namespace, local_name, attributes)
                .map(Arc::new);
        let custom_element_state = (custom_element_state != CustomElementState::Uncustomized)
            .then_some(custom_element_state);
        if control_state.is_none() && custom_element_state.is_none() && prefix.is_none() {
            return Self::default();
        }
        Self {
            payload: Some(Box::new(ElementRareDataPayload {
                control_state,
                svg_state: None,
                custom_element_state,
                prefix,
                ..ElementRareDataPayload::default()
            })),
        }
    }

    pub(super) fn prefix(&self) -> Option<&Prefix> {
        self.payload.as_deref()?.prefix.as_ref()
    }

    pub(super) fn set_prefix(&mut self, prefix: Option<Prefix>) {
        if let Some(prefix) = prefix {
            self.payload_mut().prefix = Some(prefix);
        } else if let Some(payload) = self.payload.as_deref_mut() {
            payload.prefix = None;
            self.release_empty_payload();
        }
    }

    pub(super) fn attribute_utf16_units(&self, attribute: &Attribute) -> Option<&[u16]> {
        self.payload
            .as_deref()?
            .associations
            .as_deref()?
            .attribute_utf16_units
            .iter()
            .find(|(namespace, local_name, _)| {
                AsRef::<str>::as_ref(namespace) == attribute.namespace()
                    && AsRef::<str>::as_ref(local_name) == attribute.local_name()
            })
            .map(|(_, _, units)| units.as_ref())
    }

    pub(super) fn set_attribute_utf16_units(
        &mut self,
        attribute: &Attribute,
        units: Option<Box<[u16]>>,
    ) -> bool {
        if self.attribute_utf16_units(attribute) == units.as_deref() {
            return false;
        }

        if let Some(units) = units {
            let values = &mut self.associations_mut().attribute_utf16_units;
            if let Some((_, _, current)) = values.iter_mut().find(|(namespace, local_name, _)| {
                AsRef::<str>::as_ref(namespace) == attribute.namespace()
                    && AsRef::<str>::as_ref(local_name) == attribute.local_name()
            }) {
                *current = units;
            } else {
                values.push((
                    Namespace::from(attribute.namespace()),
                    LocalName::from(attribute.local_name()),
                    units,
                ));
            }
        } else if let Some(payload) = self.payload.as_deref_mut()
            && let Some(associations) = payload.associations.as_deref_mut()
        {
            associations
                .attribute_utf16_units
                .retain(|(namespace, local_name, _)| {
                    AsRef::<str>::as_ref(namespace) != attribute.namespace()
                        || AsRef::<str>::as_ref(local_name) != attribute.local_name()
                });
            self.release_empty_associations();
        }
        true
    }

    pub(super) fn attribute_source_location(
        &self,
        namespace: &str,
        local_name: &str,
    ) -> Option<&Arc<SourceLocation>> {
        self.payload
            .as_deref()?
            .associations
            .as_deref()?
            .attribute_source_locations
            .iter()
            .find(|(ns, name, _)| {
                AsRef::<str>::as_ref(ns) == namespace && AsRef::<str>::as_ref(name) == local_name
            })
            .map(|(_, _, location)| location)
    }

    pub(super) fn set_attribute_source_location(
        &mut self,
        attribute: &Attribute,
        location: Option<Arc<SourceLocation>>,
    ) {
        if let Some(location) = location {
            let values = &mut self.associations_mut().attribute_source_locations;
            if let Some((_, _, current)) = values.iter_mut().find(|(namespace, name, _)| {
                AsRef::<str>::as_ref(namespace) == attribute.namespace()
                    && AsRef::<str>::as_ref(name) == attribute.local_name()
            }) {
                *current = location;
            } else {
                values.push((
                    Namespace::from(attribute.namespace()),
                    LocalName::from(attribute.local_name()),
                    location,
                ));
            }
        } else if let Some(payload) = self.payload.as_deref_mut()
            && let Some(associations) = payload.associations.as_deref_mut()
        {
            associations
                .attribute_source_locations
                .retain(|(namespace, name, _)| {
                    AsRef::<str>::as_ref(namespace) != attribute.namespace()
                        || AsRef::<str>::as_ref(name) != attribute.local_name()
                });
            self.release_empty_associations();
        }
    }

    pub(super) fn control_state(&self) -> &ElementControlState {
        self.payload
            .as_deref()
            .and_then(|payload| payload.control_state.as_deref())
            .unwrap_or(&EMPTY_CONTROL_STATE)
    }

    pub(super) fn control_state_mut(&mut self) -> &mut ElementControlState {
        Arc::make_mut(
            self.payload_mut()
                .control_state
                .get_or_insert_with(Arc::default),
        )
    }

    pub(super) fn svg_state(&self) -> Option<&SvgDomState> {
        self.payload.as_deref()?.svg_state.as_deref()
    }

    pub(super) fn svg_state_mut(&mut self) -> &mut SvgDomState {
        Arc::make_mut(
            self.payload_mut()
                .svg_state
                .get_or_insert_with(Arc::default),
        )
    }

    pub(super) fn invalidate_svg_attribute(&mut self, namespace: &str, local_name: &str) {
        let Some(payload) = self.payload.as_deref_mut() else {
            return;
        };
        let Some(svg_state) = payload.svg_state.as_mut() else {
            return;
        };
        if let Some(index) = svg_state.attribute_index(namespace, local_name)
            && Arc::make_mut(svg_state).remove(index)
        {
            payload.svg_state = None;
            self.release_empty_payload();
        }
    }

    pub(super) fn clear_explicit_element_references(&mut self, attribute: &str) {
        if let Some(control_state) = self
            .payload
            .as_deref_mut()
            .and_then(|payload| payload.control_state.as_mut())
        {
            Arc::make_mut(control_state).clear_explicit_element_references(attribute);
        }
    }

    pub(super) fn custom_element_state(&self) -> CustomElementState {
        self.payload
            .as_deref()
            .and_then(|payload| payload.custom_element_state)
            .unwrap_or(CustomElementState::Uncustomized)
    }

    pub(super) fn internals_form_validity(&self) -> Option<FormControlValidity> {
        self.payload
            .as_deref()?
            .associations
            .as_deref()?
            .internals_form_validity
    }

    pub(super) fn set_internals_form_validity(&mut self, validity: FormControlValidity) -> bool {
        if self.internals_form_validity() == Some(validity) {
            return false;
        }
        self.associations_mut().internals_form_validity = Some(validity);
        true
    }

    pub(super) fn keeps_custom_element_registry_null(&self) -> bool {
        self.payload
            .as_deref()
            .is_some_and(|payload| payload.keep_custom_element_registry_null)
    }

    pub(super) fn mark_keep_custom_element_registry_null(&mut self) {
        self.payload_mut().keep_custom_element_registry_null = true;
    }

    pub(super) fn clear_keep_custom_element_registry_null(&mut self) {
        if let Some(payload) = self.payload.as_deref_mut()
            && payload.keep_custom_element_registry_null
        {
            payload.keep_custom_element_registry_null = false;
            self.release_empty_payload();
        }
    }

    pub(super) fn set_custom_element_state(&mut self, state: CustomElementState) -> bool {
        if self.custom_element_state() == state {
            return false;
        }

        if state == CustomElementState::Uncustomized {
            if let Some(payload) = self.payload.as_deref_mut() {
                payload.custom_element_state = None;
            }
        } else {
            self.payload_mut().custom_element_state = Some(state);
        }
        self.release_empty_payload();
        true
    }

    pub(super) fn custom_element_is_name(&self) -> Option<&DomStringValue> {
        self.payload
            .as_deref()
            .and_then(|payload| payload.custom_element_is_name.as_deref())
    }

    pub(super) fn set_custom_element_is_name(&mut self, is_name: Option<DomStringValue>) -> bool {
        if self.custom_element_is_name() == is_name.as_ref() {
            return false;
        }

        if let Some(is_name) = is_name {
            self.payload_mut().custom_element_is_name = Some(Arc::new(is_name));
        } else if let Some(payload) = self.payload.as_deref_mut() {
            payload.custom_element_is_name = None;
        }
        self.release_empty_payload();
        true
    }

    pub(super) fn parser_associated_form_owner(&self) -> Option<NativeNodeId> {
        self.payload
            .as_deref()
            .and_then(|payload| payload.parser_associated_form_owner)
    }

    pub(super) fn set_parser_associated_form_owner(&mut self, owner: Option<NativeNodeId>) -> bool {
        if self.parser_associated_form_owner() == owner {
            return false;
        }

        if let Some(owner) = owner {
            self.payload_mut().parser_associated_form_owner = Some(owner);
        } else if let Some(payload) = self.payload.as_deref_mut() {
            payload.parser_associated_form_owner = None;
        }
        self.release_empty_payload();
        true
    }

    pub(super) fn template_contents(&self) -> Option<NativeNodeId> {
        self.payload
            .as_deref()
            .and_then(|payload| payload.template_contents)
    }

    pub(super) fn set_template_contents(&mut self, template_contents: Option<NativeNodeId>) {
        if self.template_contents() == template_contents {
            return;
        }

        if let Some(template_contents) = template_contents {
            self.payload_mut().template_contents = Some(template_contents);
        } else if let Some(payload) = self.payload.as_deref_mut() {
            payload.template_contents = None;
        }
        self.release_empty_payload();
    }

    pub(super) fn sync_control_state_from_attribute(
        &mut self,
        namespace: &str,
        local_name: &str,
        input_type: InputType,
        input_context: InputValueSanitizationContext<'_>,
        attribute_name: &str,
        attribute_value: Option<&str>,
    ) {
        if let Some(control_state) = self
            .payload
            .as_deref_mut()
            .and_then(|payload| payload.control_state.as_mut())
        {
            Arc::make_mut(control_state).sync_from_attribute_parts(
                namespace,
                local_name,
                input_type,
                input_context,
                attribute_name,
                attribute_value,
            );
            return;
        }

        // A nonce has an observable distinction between null and the empty
        // string. Other attribute-backed control state belongs to element
        // kinds whose state is materialized during construction. Setting or
        // removing an unrelated attribute must leave an ordinary element
        // allocation-free.
        if attribute_name != "nonce" || attribute_value.is_none() {
            return;
        }

        self.control_state_mut().sync_from_attribute_parts(
            namespace,
            local_name,
            input_type,
            input_context,
            attribute_name,
            attribute_value,
        );
    }

    #[cfg(test)]
    pub(super) fn is_materialized(&self) -> bool {
        self.payload.is_some()
    }

    fn payload_mut(&mut self) -> &mut ElementRareDataPayload {
        self.payload
            .get_or_insert_with(|| Box::new(ElementRareDataPayload::default()))
    }

    fn associations_mut(&mut self) -> &mut ElementAssociations {
        self.payload_mut()
            .associations
            .get_or_insert_with(Box::default)
    }

    fn release_empty_associations(&mut self) {
        if let Some(payload) = self.payload.as_deref_mut()
            && payload
                .associations
                .as_deref()
                .is_some_and(ElementAssociations::is_empty)
        {
            payload.associations = None;
            self.release_empty_payload();
        }
    }

    fn release_empty_payload(&mut self) {
        if self
            .payload
            .as_deref()
            .is_some_and(ElementRareDataPayload::is_empty)
        {
            self.payload = None;
        }
    }
}

#[test]
fn rare_header_contains_only_component_pointers_and_associations() {
    assert_eq!(size_of::<ElementRareData>(), size_of::<usize>());
    assert!(size_of::<ElementRareDataPayload>() <= 56);
}

#[test]
fn attribute_metadata_releases_only_after_the_last_entry_is_removed() {
    let mut data = ElementRareData::default();
    let attribute = Attribute::new("onclick".into(), String::new(), None, String::new());
    let location = Arc::new(SourceLocation::new("document", 2, 7));
    data.set_attribute_source_location(&attribute, Some(location.clone()));
    assert!(data.set_attribute_utf16_units(&attribute, Some(Box::new([0xd800]))));
    let mut cloned = data.clone();

    assert!(data.set_attribute_utf16_units(&attribute, None));
    assert_eq!(
        data.attribute_source_location("", "onclick"),
        Some(&location)
    );
    data.set_attribute_source_location(&attribute, None);
    assert!(!data.is_materialized());

    cloned.set_attribute_source_location(&attribute, None);
    assert_eq!(
        cloned.attribute_utf16_units(&attribute),
        Some([0xd800].as_slice())
    );
    assert!(cloned.set_attribute_utf16_units(&attribute, None));
    assert!(!cloned.is_materialized());
}
