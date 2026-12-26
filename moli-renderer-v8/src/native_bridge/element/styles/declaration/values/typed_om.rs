use std::ops::ControlFlow;
use style::{
    properties::PropertyId,
    typed_om::{StyleItem, TypedValue, UnparsedSegment},
};

use super::{
    ComputedStyleRead, StyloComputedStyleSnapshot, canonical_computed_cssom_query_property_name,
    computed_style_applies_with_observation,
};
use crate::native_bridge::element::styles::{
    MapValueSelection, StyleMapEntries, StyleMapValue,
    computed_names::computed_properties_with_custom,
};
use crate::style_engine::is_enumerated_longhand;

impl ComputedStyleRead<'_> {
    fn map_applies(&self) -> bool {
        computed_style_applies_with_observation(self.runtime, self.handle, Some(self))
    }

    pub(in crate::native_bridge::element::styles) fn typed_om_has(&self, property: &str) -> bool {
        let Some(property) = canonical_computed_cssom_query_property_name(property) else {
            return false;
        };
        if !self.map_applies() {
            return false;
        }
        if is_enumerated_longhand(&property) {
            return true;
        }
        self.with_style_sample(None, |read, style| {
            let id = PropertyId::parse_enabled_for_all_content(&property).ok();
            match (style, id.as_ref()) {
                (Some(style), Some(PropertyId::Custom(name))) => style
                    .computed_values_ref()
                    .custom_properties()
                    .get_for_cssom(name)
                    .is_some(),
                (Some(_), Some(id)) if id.longhand_id().is_some() => true,
                _ => !read.map_serialization(&property, style).is_empty(),
            }
        })
    }

    pub(in crate::native_bridge::element::styles) fn typed_om_values(
        &self,
        property: &str,
        selection: MapValueSelection,
    ) -> Vec<StyleMapValue> {
        let Some(property) = canonical_computed_cssom_query_property_name(property) else {
            return Vec::new();
        };
        if !self.map_applies() {
            return Vec::new();
        }
        self.with_style_sample(None, |read, style| {
            let id = PropertyId::parse_enabled_for_all_content(&property).ok();
            read.sampled_typed_values(&property, id, style, selection)
        })
    }

    pub(in crate::native_bridge::element::styles) fn typed_om_entries(&self) -> StyleMapEntries {
        if !self.map_applies() {
            return Vec::new();
        }
        self.with_style_sample(None, |read, style| {
            let custom =
                style.map_or_else(Vec::new, StyloComputedStyleSnapshot::custom_property_names);
            computed_properties_with_custom(custom)
                .map(|(property, id)| {
                    let items = read.sampled_typed_values(
                        &property,
                        Some(id),
                        style,
                        MapValueSelection::All,
                    );
                    (property, items)
                })
                .collect()
        })
    }

    fn sampled_typed_values(
        &self,
        property: &str,
        id: Option<PropertyId>,
        style: Option<&StyloComputedStyleSnapshot>,
        selection: MapValueSelection,
    ) -> Vec<StyleMapValue> {
        if let (Some(snapshot), Some(id)) = (style, id) {
            let values = snapshot.computed_values_ref();
            let mut items = Vec::with_capacity(1);
            let mut visit = |item: &dyn StyleItem| {
                items.push(StyleMapValue::from_item(item));
                match selection {
                    MapValueSelection::First => ControlFlow::Break(()),
                    MapValueSelection::All => ControlFlow::Continue(()),
                }
            };
            if let Some(longhand) = id.longhand_id() {
                let _ = values.visit_computed_items(longhand, &mut visit);
                return items;
            }
            if let PropertyId::Custom(name) = &id {
                if let Some(custom) = values.custom_properties().get_for_cssom(name) {
                    if let Some(value) = custom.as_universal()
                        && let Some(text) = self.resolve_custom_functions(
                            self.handle,
                            property,
                            Some(values),
                            &value.css,
                            |parts| parts.concat(),
                        )
                    {
                        let segment = UnparsedSegment::String(text);
                        return vec![StyleMapValue::Typed(TypedValue::Unparsed(
                            std::iter::once(segment).collect(),
                        ))];
                    }
                    let _ = custom.visit_computed_items(&mut visit);
                }
                return items;
            }
        }
        let text = self.map_serialization(property, style);
        if text.is_empty() && !is_enumerated_longhand(property) {
            return Vec::new();
        }
        vec![StyleMapValue::Opaque(text)]
    }

    fn map_serialization(
        &self,
        property: &str,
        style: Option<&StyloComputedStyleSnapshot>,
    ) -> String {
        // Stylo has computed serializers for some shorthands. Moli supplies
        // the rest (including layered shorthands) and compatibility aliases.
        style
            .and_then(|style| style.property_value(property))
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| self.serialize_property(property, style))
    }
}
