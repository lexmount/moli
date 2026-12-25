use moli_webapi::css_values::StyleValue;
use std::ops::ControlFlow;
use style::{
    properties::PropertyId,
    typed_om::{ComputedItem, NumericValue, TypedValue},
};

use super::{
    ComputedStyleRead, StyloComputedStyleSnapshot, canonical_computed_cssom_query_property_name,
    computed_style_applies_with_observation,
};
use crate::native_bridge::element::styles::{
    MapValueSelection, StyleMapValue, computed_names::computed_property_names_with_custom,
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
            read.sampled_typed_values(&property, style, selection)
        })
    }

    pub(in crate::native_bridge::element::styles) fn typed_om_entries(
        &self,
    ) -> Vec<(String, Vec<StyleMapValue>)> {
        if !self.map_applies() {
            return Vec::new();
        }
        self.with_style_sample(None, |read, style| {
            let custom =
                style.map_or_else(Vec::new, StyloComputedStyleSnapshot::custom_property_names);
            computed_property_names_with_custom(custom)
                .into_iter()
                .map(|property| {
                    let items = read.sampled_typed_values(&property, style, MapValueSelection::All);
                    (property, items)
                })
                .collect()
        })
    }

    fn sampled_typed_values(
        &self,
        property: &str,
        style: Option<&StyloComputedStyleSnapshot>,
        selection: MapValueSelection,
    ) -> Vec<StyleMapValue> {
        if let Some(snapshot) = style
            && let Ok(id) = PropertyId::parse_enabled_for_all_content(property)
        {
            let values = snapshot.computed_values_ref();
            let mut items = Vec::new();
            let mut visit = |item: &dyn ComputedItem| {
                items.push(self.reify(item, property, snapshot));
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
                    let _ = custom.visit_computed_items(&mut visit);
                }
                return items;
            }
        }
        let text = self.map_serialization(property, style);
        if text.is_empty() && !is_enumerated_longhand(property) {
            return Vec::new();
        }
        vec![StyleMapValue::Simple(StyleValue::Opaque(text))]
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

    fn reify(
        &self,
        item: &dyn ComputedItem,
        property: &str,
        style: &StyloComputedStyleSnapshot,
    ) -> StyleMapValue {
        let simple = match item.reify() {
            Some(TypedValue::Numeric(NumericValue::Unit(unit))) => StyleValue::Unit {
                value: f64::from(unit.value),
                unit: unit.unit,
            },
            Some(TypedValue::Numeric(value @ NumericValue::Math(_))) => {
                return StyleMapValue::Math(Box::new(value));
            }
            Some(TypedValue::Keyword(keyword)) => StyleValue::Keyword(keyword.0),
            Some(TypedValue::Unparsed(mut segments)) => {
                use style::typed_om::UnparsedSegment;
                if let [UnparsedSegment::String(text)] = segments.as_mut_slice()
                    && !super::dashed_no_arg_function_calls(text).is_empty()
                {
                    *text = self.serialize_property(property, Some(style));
                }
                return StyleMapValue::Unparsed(segments);
            }
            _ => {
                let text = item.css_text();
                let text = super::computed_shadow_text(property, &text, || {
                    style.property_value("color").unwrap_or_default()
                })
                .unwrap_or(text);
                StyleValue::Opaque(text)
            }
        };
        StyleMapValue::Simple(simple)
    }
}
