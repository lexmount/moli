use std::ops::ControlFlow;
use style::{
    moli_declaration_block::OpaqueValue,
    properties::{LonghandId, PropertyId, ShorthandId},
    properties_and_values::value::{ComputedValueComponent, ValueInner},
    typed_om::TypedValue,
};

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
            self.sampled_typed_values(&property.name, &property.id, sample, V::default())
        })
    }

    pub(in crate::native_bridge::element::styles) fn typed_om_entries(&self) -> StyleMapEntries {
        self.with_map_sample(|sample| {
            computed_properties_with_custom(sample.custom_property_names())
                .map(|(property, id)| {
                    let items =
                        self.sampled_typed_values(&property, &id, sample, Vec::with_capacity(1));
                    (property, items)
                })
                .collect()
        })
    }

    fn sampled_typed_values<V: StyleMapValues>(
        &self,
        property: &str,
        id: &PropertyId,
        snapshot: &StyloComputedStyleSnapshot,
        mut items: V,
    ) -> V {
        let values = snapshot.computed_values_ref();
        let mut index = 0;
        let custom = match id {
            PropertyId::Custom(name) => values.custom_properties().get_for_cssom(name),
            _ => None,
        };
        let mut visit = |mut value: StyleMapValue| {
            // A transform-function registration exposes a component, even
            // when the same CSS text is also a valid transform-list.
            if let StyleMapValue::Typed(TypedValue::Transform(list)) = &mut value
                && list.len() == 1
                && let Some(component) = custom.and_then(|custom| match custom.inner() {
                    ValueInner::Component(value) => Some(value),
                    ValueInner::List(list) => list.components.get(index),
                    ValueInner::Universal(_) => None,
                })
                && matches!(component, ComputedValueComponent::TransformFunction(_))
            {
                value = StyleMapValue::TransformComponent(Box::new(list.remove(0)));
            }
            index += 1;
            items.accept(value)
        };
        if let Some(longhand) = id.longhand_id() {
            // Computed pairs and lists stay opaque even when equal components
            // serialize as a single keyword or length.
            if matches!(
                property,
                "column-rule-width"
                    | "column-rule-style"
                    | "border-image-repeat"
                    | "scroll-snap-align"
                    | "border-top-left-radius"
                    | "border-top-right-radius"
                    | "border-bottom-left-radius"
                    | "border-bottom-right-radius"
            ) {
                let _ = values.visit_computed_items(longhand, &mut |item| {
                    visit(StyleMapValue::Opaque(OpaqueValue::text(item.css_text())))
                });
            } else {
                let _ = values.visit_computed_style_values(longhand, &mut |value| {
                    let resolves_to_color = match &value {
                        StyleMapValue::Typed(TypedValue::Keyword(keyword)) => {
                            keyword.0 == "currentcolor"
                                || (property == "caret-color" && keyword.0 == "auto")
                        }
                        StyleMapValue::Opaque(value)
                            if property.ends_with("color")
                                || matches!(property, "fill" | "stroke") =>
                        {
                            value.css_text().is_some_and(|text| {
                                text == "currentcolor"
                                    || (property == "caret-color" && text == "auto")
                            })
                        }
                        _ => false,
                    };
                    if resolves_to_color
                        && let Some(color) = snapshot.resolved_property_value(
                            PropertyId::NonCustom(LonghandId::Color.into()),
                        )
                    {
                        return visit(StyleMapValue::Opaque(OpaqueValue::text(color)));
                    }
                    visit(value)
                });
            }
            return items;
        }
        if matches!(id, PropertyId::Custom(_)) {
            if let Some(custom) = custom {
                if let Some(value) = custom.as_universal()
                    && let Some(text) = self.resolve_custom_functions(
                        self.handle,
                        property,
                        Some(values),
                        &value.css,
                        moli_css_parse::join_css_token_streams,
                    )
                {
                    let segment = style::typed_om::UnparsedSegment::String(text);
                    let _ = visit(StyleMapValue::Typed(TypedValue::Unparsed(
                        std::iter::once(segment).collect(),
                    )));
                    return items;
                }
                let _ =
                    custom.visit_computed_items(&mut |item| visit(StyleMapValue::from_item(item)));
            }
            return items;
        }
        if let Ok(shorthand) = id.as_shorthand() {
            let Some(value) = values.computed_map_shorthand(shorthand) else {
                return items;
            };
            if (shorthand == ShorthandId::VerticalAlign
                || shorthand
                    .longhands()
                    .next()
                    .is_some_and(LonghandId::is_logical))
                && let StyleMapValue::Opaque(opaque) = &value
                && let Some(text) = opaque.css_text()
                && let Some(parsed) =
                    style::moli_declaration_block::with_detached_style_context(|context| {
                        moli_css_parse::ParsedCssomProperty::parse(property, &text, false, context)
                    })
            {
                let mut typed = None;
                let _ = parsed.visit_specified_items(&mut |item| {
                    typed = item.reify();
                    ControlFlow::Break(())
                });
                if let Some(value) = typed {
                    let _ = items.accept(StyleMapValue::Typed(value));
                    return items;
                }
            }
            let _ = items.accept(value);
        }
        items
    }
}
