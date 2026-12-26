use std::ops::ControlFlow;
use style::{moli_declaration_block::OpaqueValue, properties::PropertyId};

use super::{
    ComputedStyleRead, StyloComputedStyleSnapshot, computed_style_applies_with_observation,
};
use crate::native_bridge::element::styles::{
    MapValueSelection, StyleMapEntries, StyleMapValue,
    computed_names::computed_properties_with_custom,
};
use crate::style_engine::{StyleMapProperty, is_enumerated_longhand};

impl ComputedStyleRead<'_> {
    fn map_applies(&self) -> bool {
        computed_style_applies_with_observation(self.runtime, self.handle, Some(self))
    }

    pub(in crate::native_bridge::element::styles) fn typed_om_has(
        &self,
        property: &StyleMapProperty,
    ) -> bool {
        if !self.map_applies() {
            return false;
        }
        if is_enumerated_longhand(&property.name) {
            return true;
        }
        self.with_style_sample(None, |_, style| {
            let Some(style) = style.map(StyloComputedStyleSnapshot::computed_values_ref) else {
                return false;
            };
            match &property.id {
                PropertyId::Custom(name) => style.custom_properties().get_for_cssom(name).is_some(),
                PropertyId::NonCustom(id) => match id.longhand_or_shorthand() {
                    Ok(_) => true,
                    Err(shorthand) => {
                        super::computed_properties::has_computed_shorthand(style, shorthand)
                    }
                },
            }
        })
    }

    pub(in crate::native_bridge::element::styles) fn typed_om_values(
        &self,
        property: &StyleMapProperty,
        selection: MapValueSelection,
    ) -> Vec<StyleMapValue> {
        if !self.map_applies() {
            return Vec::new();
        }
        self.with_style_sample(None, |read, style| {
            read.sampled_typed_values(&property.name, &property.id, style, selection)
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
                    let items =
                        read.sampled_typed_values(&property, &id, style, MapValueSelection::All);
                    (property, items)
                })
                .collect()
        })
    }

    fn sampled_typed_values(
        &self,
        property: &str,
        id: &PropertyId,
        style: Option<&StyloComputedStyleSnapshot>,
        selection: MapValueSelection,
    ) -> Vec<StyleMapValue> {
        if let Some(snapshot) = style {
            let values = snapshot.computed_values_ref();
            let mut items = Vec::with_capacity(1);
            let mut visit = |item| {
                items.push(item);
                match selection {
                    MapValueSelection::First => ControlFlow::Break(()),
                    MapValueSelection::All => ControlFlow::Continue(()),
                }
            };
            if let Some(longhand) = id.longhand_id() {
                let _ = values.visit_computed_style_values(longhand, &mut visit);
                return items;
            }
            if let PropertyId::Custom(name) = id {
                if let Some(custom) = values.custom_properties().get_for_cssom(name) {
                    let _ = custom
                        .visit_computed_items(&mut |item| visit(StyleMapValue::from_item(item)));
                }
                return items;
            }
            if let Ok(shorthand) = id.as_shorthand()
                && let Some(value) = values.computed_shorthand_style_value(shorthand)
            {
                return vec![value];
            }
        }
        let text = self.map_serialization(property, id, style);
        if text.is_empty() && !is_enumerated_longhand(property) {
            return Vec::new();
        }
        vec![StyleMapValue::Opaque(OpaqueValue::text(text))]
    }

    fn map_serialization(
        &self,
        property: &str,
        id: &PropertyId,
        style: Option<&StyloComputedStyleSnapshot>,
    ) -> String {
        // Stylo has computed serializers for some shorthands. Moli supplies
        // the rest (including layered shorthands) and compatibility aliases.
        style
            .and_then(|style| style.property_value_by_id(id))
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| self.serialize_property(property, id, style))
    }
}
