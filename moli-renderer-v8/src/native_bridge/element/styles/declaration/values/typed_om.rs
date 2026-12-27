use std::ops::ControlFlow;
use style::properties::{ComputedValues, PropertyId};

use super::{
    ComputedStyleRead, StyloComputedStyleSnapshot, computed_style_applies_with_observation,
};
use crate::native_bridge::element::styles::{
    MapValueSelection, StyleMapEntries, StyleMapValue,
    computed_names::computed_properties_with_custom,
};
use crate::style_engine::StyleMapProperty;

impl ComputedStyleRead<'_> {
    fn map_applies(&self) -> bool {
        self.style_snapshot().is_some()
            && computed_style_applies_with_observation(self.runtime, self.handle, Some(self))
    }

    // A missing sample exposes an empty map. Never synthesize a computed
    // item from the resolved CSSOM string, even for enumerated longhands.
    pub(in crate::native_bridge::element::styles) fn with_map_sample<T: Default>(
        &self,
        project: impl FnOnce(&StyloComputedStyleSnapshot) -> T,
    ) -> T {
        if !self.map_applies() {
            return T::default();
        }
        self.with_style_sample(None, |_, style| style.map(project).unwrap_or_default())
    }

    pub(in crate::native_bridge::element::styles) fn typed_om_has(
        &self,
        property: &StyleMapProperty,
    ) -> bool {
        match &property.id {
            PropertyId::Custom(name) => self.with_map_sample(|sample| {
                sample
                    .computed_values_ref()
                    .custom_properties()
                    .get_for_cssom(name)
                    .is_some()
            }),
            PropertyId::NonCustom(id) => match id.longhand_or_shorthand() {
                Ok(_) => self.map_applies(),
                Err(shorthand) => self.with_map_sample(|sample| {
                    sample
                        .computed_values_ref()
                        .has_computed_map_shorthand(shorthand)
                }),
            },
        }
    }

    pub(in crate::native_bridge::element::styles) fn typed_om_values(
        &self,
        property: &StyleMapProperty,
        selection: MapValueSelection,
    ) -> Vec<StyleMapValue> {
        self.with_map_sample(|sample| {
            sampled_typed_values(sample.computed_values_ref(), &property.id, selection)
        })
    }

    pub(in crate::native_bridge::element::styles) fn typed_om_entries(&self) -> StyleMapEntries {
        self.with_map_sample(|sample| {
            let values = sample.computed_values_ref();
            computed_properties_with_custom(sample.custom_property_names())
                .map(|(property, id)| {
                    let items = sampled_typed_values(values, &id, MapValueSelection::All);
                    (property, items)
                })
                .collect()
        })
    }
}

fn sampled_typed_values(
    values: &ComputedValues,
    id: &PropertyId,
    selection: MapValueSelection,
) -> Vec<StyleMapValue> {
    let mut items = Vec::with_capacity(1);
    let mut visit = |item| {
        items.push(item);
        match selection {
            MapValueSelection::First => ControlFlow::Break(()),
            MapValueSelection::All => ControlFlow::Continue(()),
        }
    };
    match id {
        PropertyId::Custom(name) => {
            if let Some(custom) = values.custom_properties().get_for_cssom(name) {
                let _ =
                    custom.visit_computed_items(&mut |item| visit(StyleMapValue::from_item(item)));
            }
        }
        PropertyId::NonCustom(id) => match id.longhand_or_shorthand() {
            Ok(longhand) => {
                let _ = values.visit_computed_style_values(longhand, &mut visit);
            }
            Err(shorthand) => items.extend(values.computed_map_shorthand(shorthand)),
        },
    }
    items
}
