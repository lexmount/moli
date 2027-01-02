use style::moli_declaration_block::OpaqueValue;
use style::properties::{ComputedValues, LonghandId, PropertyId};

use super::{
    ComputedStyleRead, StyloComputedStyleSnapshot, computed_style_applies_with_observation,
};
use crate::native_bridge::element::styles::{
    StyleMapEntries, StyleMapValue, StyleMapValues, computed_names::computed_properties_with_custom,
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

    pub(in crate::native_bridge::element::styles) fn typed_om_values<V: StyleMapValues>(
        &self,
        property: &StyleMapProperty,
    ) -> V {
        self.with_map_sample(|sample| {
            sampled_typed_values(sample.computed_values_ref(), &property.id, V::default())
        })
    }

    pub(in crate::native_bridge::element::styles) fn typed_om_entries(&self) -> StyleMapEntries {
        self.with_map_sample(|sample| {
            let values = sample.computed_values_ref();
            computed_properties_with_custom(sample.custom_property_names())
                .map(|(property, id)| {
                    let items = sampled_typed_values(values, &id, Vec::with_capacity(1));
                    (property, items)
                })
                .collect()
        })
    }
}

fn sampled_typed_values<V: StyleMapValues>(
    values: &ComputedValues,
    id: &PropertyId,
    mut items: V,
) -> V {
    match id {
        PropertyId::Custom(name) => {
            if let Some(custom) = values.custom_properties().get_for_cssom(name) {
                let _ = custom
                    .visit_computed_items(&mut |item| items.accept(StyleMapValue::from_item(item)));
            }
        }
        PropertyId::NonCustom(id) => match id.longhand_or_shorthand() {
            // The computed value has two axes even when both serialize
            // as a single keyword. Keep specified keywords typed.
            Ok(longhand @ LonghandId::ScrollSnapAlign) => {
                let _ = values.visit_computed_items(longhand, &mut |item| {
                    items.accept(StyleMapValue::Opaque(OpaqueValue::text(item.css_text())))
                });
            }
            Ok(longhand) => {
                let _ =
                    values.visit_computed_style_values(longhand, &mut |item| items.accept(item));
            }
            Err(shorthand) => {
                if let Some(item) = values.computed_map_shorthand(shorthand) {
                    let _ = items.accept(item);
                }
            }
        },
    }
    items
}
