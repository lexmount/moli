use moli_webapi::css_values::StyleValue;
use style::{
    properties::{ComputedValues, LonghandId, PropertyId},
    typed_om::{NumericValue, ToTyped, TypedValue},
    values::computed::background::BackgroundSize,
};
use style_traits::ToCss;

use super::{
    ComputedStyleRead, StyloComputedStyleSnapshot, canonical_computed_cssom_query_property_name,
    computed_style_applies_with_observation, top_level_comma_separated_component_values,
};
use crate::native_bridge::element::styles::computed_names::computed_property_names_with_custom;

impl ComputedStyleRead<'_> {
    pub(in crate::native_bridge::element::styles) fn typed_om_values(
        &self,
        property: &str,
    ) -> Option<Vec<StyleValue>> {
        let property = canonical_computed_cssom_query_property_name(property)?;
        let id = PropertyId::parse_enabled_for_all_content(&property).ok();
        self.with_style_sample(None, |read, style| {
            if !computed_style_applies_with_observation(read.runtime, read.handle, Some(read)) {
                return None;
            }
            if let Some(style) = style
                && let Some(longhand) = id.as_ref().and_then(PropertyId::longhand_id)
                && let Some(values) = reify_longhand(&style.computed_values(), longhand)
            {
                return Some(values);
            }

            // Preserve compatibility serialization for grammars with no direct typed result.
            let text = read.serialize_property(&property, style);
            if text.is_empty() {
                // An enumerated property may have an empty value.
                let custom =
                    style.map_or_else(Vec::new, StyloComputedStyleSnapshot::custom_property_names);
                if !computed_property_names_with_custom(custom).contains(&property) {
                    return None;
                }
            }
            Some(text_fallback(id, text))
        })
    }
}

fn reify_longhand(values: &ComputedValues, id: LonghandId) -> Option<Vec<StyleValue>> {
    let sizes: Option<&[BackgroundSize]> = match id {
        LonghandId::BackgroundSize => Some(&values.get_background().background_size.0),
        LonghandId::MaskSize => Some(&values.get_svg().mask_size.0),
        _ => None,
    };
    if let Some(sizes) = sizes {
        return Some(sizes.iter().map(size_layer).collect());
    }
    let list = values.property_value_to_typed_value_list(id)?.values;
    // A single feature or dash still belongs to the compound value. Only
    // the standalone keyword alternative can be exposed on its own.
    match (id, list.as_slice()) {
        (_, []) => return None,
        (LonghandId::WillChange, [TypedValue::Keyword(keyword)]) if keyword.0 != "auto" => {
            return None;
        }
        (LonghandId::StrokeDasharray, [TypedValue::Numeric(_)]) => return None,
        _ => {}
    }

    let count = list.len();
    let mut result = Vec::with_capacity(count);
    let mut components = Vec::new();
    for (index, value) in list.into_iter().enumerate() {
        if let Some(value) = simple_value(value) {
            result.push(value);
            continue;
        }
        // Serialize once, on the first unsupported item. Keep the original
        // numeric values of its siblings and preserve the entire expression
        // if the serialized boundaries do not match Stylo's list.
        if components.is_empty() {
            let mut text = String::new();
            values
                .computed_or_resolved_value(id, None, &mut text)
                .ok()?;
            if count == 1 {
                return Some(vec![StyleValue::Opaque(text)]);
            }
            let Some(parts) = top_level_comma_separated_component_values(&text)
                .filter(|parts| parts.len() == count)
            else {
                return Some(vec![StyleValue::Opaque(text)]);
            };
            components = parts;
        }
        result.push(StyleValue::Opaque(std::mem::take(&mut components[index])));
    }
    Some(result)
}

fn size_layer(size: &BackgroundSize) -> StyleValue {
    let component = match size {
        BackgroundSize::ExplicitSize { width, height } if height.is_auto() => {
            width.to_typed_value()
        }
        BackgroundSize::ExplicitSize { .. } => None,
        BackgroundSize::Cover | BackgroundSize::Contain => size.to_typed_value(),
    };
    component
        .and_then(simple_value)
        .unwrap_or_else(|| StyleValue::Opaque(size.to_css_string()))
}

fn simple_value(value: TypedValue) -> Option<StyleValue> {
    match value {
        TypedValue::Numeric(NumericValue::Unit(unit)) => Some(StyleValue::Unit {
            value: f64::from(unit.value),
            unit: unit.unit,
        }),
        TypedValue::Keyword(keyword) => Some(StyleValue::Keyword(keyword.0)),
        _ => None,
    }
}

/// A comma in a shorthand, a custom property or a compound grammar
/// belongs to the value itself. Only split independent list entries.
fn text_fallback(id: Option<PropertyId>, text: String) -> Vec<StyleValue> {
    let whole = match id {
        Some(PropertyId::Custom(_)) => StyleValue::from_text(text.trim(), false),
        Some(PropertyId::NonCustom(id)) => match id.longhand_or_shorthand() {
            Err(_)
            | Ok(LonghandId::FontFamily | LonghandId::WillChange | LonghandId::StrokeDasharray) => {
                StyleValue::Opaque(text)
            }
            Ok(
                LonghandId::TextShadow
                | LonghandId::BoxShadow
                | LonghandId::Cursor
                | LonghandId::TransitionProperty,
            ) => StyleValue::from_text(text.trim(), true),
            _ => return text_list(text),
        },
        None => return text_list(text),
    };
    vec![whole]
}

fn text_list(text: String) -> Vec<StyleValue> {
    top_level_comma_separated_component_values(&text)
        .unwrap_or_else(|| vec![text])
        .into_iter()
        .map(|component| StyleValue::from_text(component.trim(), true))
        .collect()
}
