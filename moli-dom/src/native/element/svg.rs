use moli_svg::{
    SvgAttributeState, SvgCapabilities, SvgElementDescriptor, SvgPropertyId, SvgValue,
    SvgValueError, XLINK_NAMESPACE, svg_descriptor,
};
use std::sync::atomic::{AtomicU64, Ordering};
use thin_vec::ThinVec;

use super::{Element, SvgUserTransform};
use crate::native::{
    DomAttributeMutationOutcome, DomHost, DomMutationEffects, NativeDom, NativeNodeId,
};

/// SVG properties materialized by a live API and the root's user transform.
/// Authored attributes stay on Element and mutations invalidate cached properties.
#[derive(Clone, Debug, Default)]
pub(super) struct SvgDomState {
    properties: ThinVec<(SvgPropertyId, SvgAttributeState, u64)>,
    pub(super) user_transform: Option<Box<SvgUserTransform>>,
}

impl SvgDomState {
    fn get(&self, property: SvgPropertyId) -> Option<(&SvgAttributeState, u64)> {
        self.properties
            .iter()
            .find_map(|(id, value, revision)| (*id == property).then_some((value, *revision)))
    }

    fn insert(&mut self, property: SvgPropertyId, value: SvgAttributeState) -> u64 {
        // A new materialization is distinct even if a numeric setter produced
        // exactly the attribute text that was there before. Snapshots share
        // the old revision until the matching attribute is invalidated.
        static NEXT_REVISION: AtomicU64 = AtomicU64::new(1);
        let revision = NEXT_REVISION.fetch_add(1, Ordering::Relaxed);
        debug_assert!(self.get(property).is_none());
        self.properties.push((property, value, revision));
        revision
    }

    pub(super) fn attribute_index(&self, namespace: &str, local_name: &str) -> Option<usize> {
        self.properties.iter().position(|(id, ..)| {
            let name = id.name();
            name.namespace == namespace && name.local_name == local_name
        })
    }

    pub(super) fn remove(&mut self, index: usize) -> bool {
        self.properties.remove(index);
        self.is_empty()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.properties.is_empty() && self.user_transform.is_none()
    }
}

/// Borrow the same native element that queries, mutation and events see.
#[derive(Clone, Copy)]
pub struct SvgElementRef<'a> {
    handle: NativeNodeId,
    element: &'a Element,
    descriptor: &'static SvgElementDescriptor,
}

impl<'a> SvgElementRef<'a> {
    pub fn handle(self) -> NativeNodeId {
        self.handle
    }

    pub fn descriptor(self) -> &'static SvgElementDescriptor {
        self.descriptor
    }

    pub fn as_geometry(self) -> Option<SvgGeometryRef<'a>> {
        self.descriptor
            .capabilities
            .contains(SvgCapabilities::GEOMETRY)
            .then_some(SvgGeometryRef(self))
    }

    pub fn raw_attribute(self, property: SvgPropertyId) -> Option<&'a str> {
        let name = self.descriptor.attribute(property)?.name();
        self.element.attribute_ns(name.namespace, name.local_name)
    }

    pub fn base_value(self, property: SvgPropertyId) -> Option<SvgAttributeState> {
        if let Some(value) = self.cached_value(property) {
            return Some(value.clone());
        }
        let spec = self.descriptor.attribute(property)?;
        let name = spec.name();
        Some(spec.parse(self.element.attribute_ns(name.namespace, name.local_name)))
    }

    pub fn serialize_base_value(
        self,
        property: SvgPropertyId,
        value: &SvgValue,
    ) -> Result<String, SvgValueError> {
        self.descriptor
            .attribute(property)
            .ok_or(SvgValueError::UnsupportedProperty)?
            .serialize(value)
    }

    fn cached_value(self, property: SvgPropertyId) -> Option<&'a SvgAttributeState> {
        self.element
            .rare_data
            .svg_state()?
            .get(property)
            .map(|(state, _)| state)
    }

    pub fn prepare_base_value<'v>(
        self,
        property: SvgPropertyId,
        value: &'v SvgValue,
    ) -> Result<SvgBaseValueWrite<'v>, SvgValueError> {
        Ok(SvgBaseValueWrite {
            handle: self.handle,
            property,
            value,
            serialized: self.serialize_base_value(property, value)?,
        })
    }
}

/// Keep the validated native value and its serialization together through
/// the ordinary attribute mutation, including observer and style effects.
pub struct SvgBaseValueWrite<'a> {
    handle: NativeNodeId,
    property: SvgPropertyId,
    value: &'a SvgValue,
    serialized: String,
}

impl SvgBaseValueWrite<'_> {
    pub fn serialized(&self) -> &str {
        &self.serialized
    }

    pub fn apply(&self, host: &mut DomHost) -> DomAttributeMutationOutcome {
        let name = self.property.name();
        let outcome = host.set_attribute_ns_mutation_outcome(
            self.handle,
            (!name.namespace.is_empty()).then_some(name.namespace),
            (name.namespace == XLINK_NAMESPACE).then_some("xlink"),
            name.local_name,
            &self.serialized,
        );
        // Reflected text may omit precision or lose a live value such as
        // a slice mode set on an SVGPreserveAspectRatio aligned to none.
        // Publish the new value before the caller dispatches mutation callbacks.
        if matches!(
            self.value,
            SvgValue::Length(_)
                | SvgValue::LengthList(_)
                | SvgValue::Orient(_)
                | SvgValue::Number(_)
                | SvgValue::NumberList(_)
                | SvgValue::PreserveAspectRatio(_)
                | SvgValue::Points(_)
                | SvgValue::TransformList(_)
        ) {
            let _ = host.retain_svg_base_value(
                self.handle,
                self.property,
                SvgAttributeState::Valid(self.value.clone()),
            );
        }
        outcome
    }
}

#[derive(Clone, Copy)]
pub struct SvgGeometryRef<'a>(SvgElementRef<'a>);

impl<'a> SvgGeometryRef<'a> {
    pub fn element(self) -> SvgElementRef<'a> {
        self.0
    }

    pub fn length(self, property: SvgPropertyId) -> Option<moli_svg::SvgLength> {
        match self.0.base_value(property)? {
            SvgAttributeState::Valid(SvgValue::Length(value)) if value.value.is_finite() => {
                Some(value)
            }
            _ => None,
        }
    }

    pub fn path_length(self) -> Option<f64> {
        match self.0.base_value(SvgPropertyId::PathLength)? {
            SvgAttributeState::Valid(SvgValue::Number(value))
                if value.is_finite() && value >= 0.0 =>
            {
                Some(value)
            }
            _ => None,
        }
    }
}

impl Element {
    pub fn svg_descriptor(&self) -> Option<&'static SvgElementDescriptor> {
        svg_descriptor(self.namespace(), self.local_name())
    }

    pub fn svg_href(&self) -> Option<&str> {
        if !self
            .svg_descriptor()?
            .capabilities
            .contains(SvgCapabilities::URI_REFERENCE)
        {
            return None;
        }
        self.attribute("href")
            .or_else(|| self.attribute_ns(XLINK_NAMESPACE, "href"))
    }
}

impl NativeDom {
    pub fn svg_element(&self, handle: NativeNodeId) -> Option<SvgElementRef<'_>> {
        let element = self.element(handle)?;
        Some(SvgElementRef {
            handle,
            element,
            descriptor: element.svg_descriptor()?,
        })
    }
}

impl DomHost {
    pub fn svg_element(&self, handle: NativeNodeId) -> Option<SvgElementRef<'_>> {
        self.dom().svg_element(handle)
    }

    /// A binding may retain the interpreted base value across calls. An
    /// ordinary read borrows the element without materializing this state.
    pub fn materialize_svg_base_value(
        &mut self,
        handle: NativeNodeId,
        property: SvgPropertyId,
    ) -> Option<SvgAttributeState> {
        self.materialize_svg_base_value_with_revision(handle, property)
            .map(|(value, _)| value)
    }

    /// Live lists use the revision to retain item identity until replacement.
    pub fn materialize_svg_base_value_with_revision(
        &mut self,
        handle: NativeNodeId,
        property: SvgPropertyId,
    ) -> Option<(SvgAttributeState, u64)> {
        let element = self.svg_element(handle)?;
        if let Some((value, revision)) = element
            .element
            .rare_data
            .svg_state()
            .and_then(|s| s.get(property))
        {
            return Some((value.clone(), revision));
        }
        let value = element.base_value(property)?;
        let revision = self.retain_svg_base_value(handle, property, value.clone())?;
        Some((value, revision))
    }

    fn retain_svg_base_value(
        &mut self,
        handle: NativeNodeId,
        property: SvgPropertyId,
        value: SvgAttributeState,
    ) -> Option<u64> {
        let state = self
            .node_mut(handle)?
            .data_mut()
            .as_element_mut()?
            .rare_data
            .svg_state_mut();
        Some(state.insert(property, value))
    }

    pub fn set_svg_base_value(
        &mut self,
        handle: NativeNodeId,
        property: SvgPropertyId,
        value: &SvgValue,
    ) -> Result<DomMutationEffects, SvgValueError> {
        let write = self
            .svg_element(handle)
            .ok_or(SvgValueError::UnsupportedProperty)?
            .prepare_base_value(property, value)?;
        Ok(write.apply(self).into_effects())
    }
}

#[cfg(test)]
mod tests {
    use moli_svg::{
        SVG_NAMESPACE, SvgAttributeGrammar,
        SvgAttributeState::*,
        SvgElementKind, SvgLength, SvgLengthUnit,
        SvgPropertyId::{Href, Width, X, XlinkHref},
    };

    use crate::native::DomMutationRecordKind;

    use super::*;

    #[test]
    fn svg_views_check_namespace_and_element_capabilities_without_allocating_state() {
        let mut host = DomHost::from_dom(NativeDom::new_html("https://svg.test/".parse().unwrap()));
        let html_rect = host.create_element("rect");
        let svg_rect = host.create_element_ns(Some(SVG_NAMESPACE), "rect").unwrap();
        let svg_text = host.create_element_ns(Some(SVG_NAMESPACE), "text").unwrap();
        let unknown = host.create_element_ns(Some(SVG_NAMESPACE), "RECT").unwrap();

        assert!(host.svg_element(html_rect).is_none());
        let rect = host.svg_element(svg_rect).unwrap();
        assert_eq!(rect.handle(), svg_rect);
        assert_eq!(rect.descriptor().kind, SvgElementKind::Rect);
        assert!(rect.as_geometry().is_some());
        assert_eq!(rect.base_value(Width), Some(Missing));
        assert_eq!(
            rect.descriptor().attribute(X).unwrap().grammar,
            SvgAttributeGrammar::Length
        );
        let text = host.svg_element(svg_text).unwrap();
        assert!(text.as_geometry().is_none());
        assert_eq!(
            text.descriptor().attribute(X).unwrap().grammar,
            SvgAttributeGrammar::LengthList
        );
        let unknown = host.svg_element(unknown).unwrap();
        assert_eq!(unknown.descriptor().interface, "SVGElement");
        assert_eq!(unknown.base_value(Width), None);
        assert!(!rect.element.rare_data.is_materialized());
        assert!(!text.element.rare_data.is_materialized());
    }

    #[test]
    fn typed_svg_writes_use_attribute_effects_and_keep_snapshot_and_clone_ownership() {
        let mut host = DomHost::from_dom(NativeDom::new_html("https://svg.test/".parse().unwrap()));
        let rect = host.create_element_ns(Some(SVG_NAMESPACE), "rect").unwrap();
        assert!(host.set_attribute(rect, "width", "10"));
        let original = SvgValue::Length(SvgLength::new(10.0, SvgLengthUnit::Number));
        assert_eq!(
            host.materialize_svg_base_value(rect, Width),
            Some(Valid(original.clone()))
        );
        let snapshot = host.snapshot_document();

        assert!(host.set_attribute_ns(rect, Some("urn:test"), Some("other"), "width", "99"));
        let cached = host.svg_element(rect).unwrap().cached_value(Width).unwrap();
        let previous = snapshot
            .svg_element(rect)
            .unwrap()
            .cached_value(Width)
            .unwrap();
        assert!(std::ptr::eq(cached, previous));

        host.set_devtools_mutation_records_enabled(true);
        let updated = SvgValue::Length(SvgLength::new(25.0, SvgLengthUnit::Percentage));
        let effects = host.set_svg_base_value(rect, Width, &updated).unwrap();
        assert!(effects.did_change());
        assert_eq!(effects.style().attribute_mutations().len(), 1);
        assert!(matches!(
            effects.observer_records().records(),
            [record] if record.target() == rect
                && matches!(record.kind(), DomMutationRecordKind::Attributes(attribute)
                    if attribute.local_name() == "width"
                        && attribute.namespace().is_none()
                        && attribute.old_value() == Some("10")
                        && attribute.new_value() == Some("25%"))
        ));
        assert_eq!(
            host.get_attribute_ns(rect, None, "width").as_deref(),
            Some("25%")
        );
        assert_eq!(
            host.materialize_svg_base_value(rect, Width),
            Some(Valid(updated))
        );
        assert_eq!(
            snapshot.svg_element(rect).unwrap().base_value(Width),
            Some(Valid(original))
        );

        let dom_clone = host.clone_node(rect, false).unwrap();
        assert_eq!(
            host.get_attribute_ns(dom_clone, Some("urn:test"), "width")
                .as_deref(),
            Some("99"),
        );
        let svg_clone = host.svg_element(dom_clone).unwrap();
        assert!(svg_clone.cached_value(Width).is_none());
        assert_eq!(
            svg_clone
                .as_geometry()
                .unwrap()
                .length(Width)
                .unwrap()
                .value,
            25.0
        );

        assert!(host.set_attribute(rect, "width", "bad"));
        assert_eq!(host.materialize_svg_base_value(rect, Width), Some(Invalid));
        assert!(host.remove_attribute_ns(rect, None, "width"));
        assert_eq!(
            host.svg_element(rect).unwrap().base_value(Width),
            Some(Missing)
        );
        assert_eq!(
            host.set_svg_base_value(rect, Width, &SvgValue::Number(3.0))
                .unwrap_err(),
            SvgValueError::WrongGrammar
        );
    }

    #[test]
    fn svg_numeric_values_survive_reflection_until_an_attribute_write() {
        let mut host = DomHost::from_dom(NativeDom::new_html("https://svg.test/".parse().unwrap()));
        let rect = host.create_element_ns(Some(SVG_NAMESPACE), "rect").unwrap();
        assert!(host.set_attribute(rect, "x", "0.03in"));
        let (authored, before) = host
            .materialize_svg_base_value_with_revision(rect, X)
            .unwrap();
        let length = SvgLength::from_webidl(f64::from(0.03_f32), SvgLengthUnit::In);
        let numeric = SvgValue::Length(length);
        let _ = host.set_svg_base_value(rect, X, &numeric).unwrap();
        let (state, after) = host
            .materialize_svg_base_value_with_revision(rect, X)
            .unwrap();
        assert_eq!(state, Valid(numeric));
        assert_ne!(before, after);
        assert_eq!(host.get_attribute(rect, "x").as_deref(), Some("0.03in"));
        assert!(!host.set_attribute(rect, "x", "0.03in"));
        assert_eq!(host.materialize_svg_base_value(rect, X), Some(authored));
    }

    #[test]
    fn svg_script_properties_and_form_state_detach_independently_on_snapshot_write() {
        let mut host = DomHost::from_dom(NativeDom::new_html("https://svg.test/".parse().unwrap()));
        let input = host.create_element("input");
        let script = host
            .create_element_ns(Some(SVG_NAMESPACE), "script")
            .unwrap();
        let svg_href = SvgValue::UriReference("/legacy.js".into());
        let _ = host
            .set_svg_base_value(script, XlinkHref, &svg_href)
            .unwrap();
        assert_eq!(
            host.materialize_svg_base_value(script, XlinkHref),
            Some(Valid(svg_href))
        );
        assert_eq!(host.materialize_svg_base_value(script, Href), Some(Missing));
        let snapshot = host.snapshot_document();

        assert!(host.set_attribute(script, "nonce", "new"));
        let live_script = host.dom().element(script).unwrap();
        let old_script = snapshot.element(script).unwrap();
        assert!(!std::ptr::eq(
            live_script.control_state(),
            old_script.control_state()
        ));
        assert!(std::ptr::eq(
            live_script.rare_data.svg_state().unwrap(),
            old_script.rare_data.svg_state().unwrap(),
        ));
        assert!(std::ptr::eq(
            host.dom().element(input).unwrap().control_state(),
            snapshot.element(input).unwrap().control_state(),
        ));
        assert_eq!(old_script.cryptographic_nonce(), None);
        assert_eq!(live_script.svg_href(), Some("/legacy.js"));

        assert!(host.set_attribute(script, "href", ""));
        assert_eq!(host.dom().element(script).unwrap().svg_href(), Some(""));
        assert_eq!(
            snapshot.element(script).unwrap().svg_href(),
            Some("/legacy.js")
        );
    }
}
