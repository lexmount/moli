use std::ops::ControlFlow;
use style::{
    properties::{LonghandId, PropertyId, ShorthandId},
    properties_and_values::value::{ComputedValueComponent, ValueInner},
    typed_om::{StyleItem, TypedValue},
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
            let custom = match &id {
                PropertyId::Custom(name) => values.custom_properties().get_for_cssom(name),
                _ => None,
            };
            let mut visit = |item: &dyn StyleItem| {
                let mut value = computed_item(item, property, snapshot);
                // A transform-function registration exposes a component, even
                // when the same CSS text is also a valid transform-list.
                if let StyleMapValue::Typed(TypedValue::Transform(list)) = &mut value
                    && list.len() == 1
                    && let Some(component) = custom.and_then(|custom| match custom.inner() {
                        ValueInner::Component(value) => Some(value),
                        ValueInner::List(list) => list.components.get(items.len()),
                        ValueInner::Universal(_) => None,
                    })
                    && matches!(component, ComputedValueComponent::TransformFunction(_))
                {
                    value = StyleMapValue::TransformComponent(Box::new(list.remove(0)));
                }
                items.push(value);
                match selection {
                    MapValueSelection::First => ControlFlow::Break(()),
                    MapValueSelection::All => ControlFlow::Continue(()),
                }
            };
            if let Some(longhand) = id.longhand_id() {
                let _ = values.visit_computed_items(longhand, &mut visit);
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
        // A scalar shorthand is typed only if the computed components
        // serialize to a single supported grammar branch.
        if let Ok(id) = PropertyId::parse_enabled_for_all_content(property)
            && let Ok(shorthand) = id.as_shorthand()
            && (shorthand == ShorthandId::VerticalAlign
                || shorthand
                    .longhands()
                    .next()
                    .is_some_and(LonghandId::is_logical))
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
                return vec![StyleMapValue::Typed(value)];
            }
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

// A physical corner remains a pair even when its CSS text omits the
// repeated radius. Column-rule lists also have no scalar computed form.
fn computed_item(
    item: &dyn StyleItem,
    property: &str,
    style: &StyloComputedStyleSnapshot,
) -> StyleMapValue {
    if matches!(
        property,
        "column-rule-width"
            | "column-rule-style"
            | "border-image-repeat"
            | "border-top-left-radius"
            | "border-top-right-radius"
            | "border-bottom-left-radius"
            | "border-bottom-right-radius"
    ) {
        return StyleMapValue::Opaque(item.css_text());
    }
    let value = StyleMapValue::from_item(item);
    if !property.starts_with("--") {
        let text = match &value {
            StyleMapValue::Typed(TypedValue::Keyword(keyword)) => &keyword.0,
            StyleMapValue::Opaque(text) => text,
            _ => return value,
        };
        if (text == "currentcolor" || (property == "caret-color" && text == "auto"))
            && let Some(color) = style.property_value("color")
        {
            return StyleMapValue::Opaque(color);
        }
    }
    value
}
