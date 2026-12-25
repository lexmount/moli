use moli_webapi::css_values::StyleValue;
use style::{
    properties::{LonghandId, PropertyId},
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
        self.with_style_sample(None, |read, style| {
            if !computed_style_applies_with_observation(read.runtime, read.handle, Some(read)) {
                return None;
            }
            reify_property(&property, style, || {
                let text = read.serialize_property(&property, style);
                if text.is_empty() {
                    // An enumerated property may have an empty value.
                    let custom = style
                        .map_or_else(Vec::new, StyloComputedStyleSnapshot::custom_property_names);
                    if !computed_property_names_with_custom(custom).contains(&property) {
                        return None;
                    }
                }
                Some(text)
            })
        })
    }
}

/// Defer the CSSOM fallback until the sampled computed value cannot be
/// represented directly. Never start a second observation for the fallback.
fn reify_property(
    property: &str,
    style: Option<&StyloComputedStyleSnapshot>,
    serialize: impl FnOnce() -> Option<String>,
) -> Option<Vec<StyleValue>> {
    if property.starts_with("--") {
        return Some(vec![StyleValue::from_text(serialize()?.trim(), false)]);
    }

    let Ok(PropertyId::NonCustom(id)) = PropertyId::parse_enabled_for_all_content(property) else {
        return serialize().map(text_list);
    };
    // Commas in these grammars belong to one value. A shorthand also
    // stays opaque when its longhands compress to a single token.
    let whole = match id.longhand_or_shorthand() {
        Err(_) | Ok(LonghandId::FontFamily) => StyleValue::Opaque(serialize()?),
        Ok(LonghandId::WillChange) => keyword_or_opaque(serialize()?, "auto"),
        Ok(LonghandId::StrokeDasharray) => keyword_or_opaque(serialize()?, "none"),
        Ok(
            LonghandId::TextShadow
            | LonghandId::BoxShadow
            | LonghandId::Cursor
            | LonghandId::TransitionProperty,
        ) => StyleValue::from_text(serialize()?.trim(), true),
        Ok(longhand) => {
            return style
                .and_then(|style| reify_longhand(style, longhand))
                .or_else(|| serialize().map(text_list));
        }
    };
    Some(vec![whole])
}

fn reify_longhand(style: &StyloComputedStyleSnapshot, id: LonghandId) -> Option<Vec<StyleValue>> {
    let values = style.computed_values();
    // Reify size layers independently so one unsupported pair cannot
    // flatten a layer or force its neighbours through CSS text.
    let sizes: Option<&[BackgroundSize]> = match id {
        LonghandId::BackgroundSize => Some(&values.get_background().background_size.0),
        LonghandId::MaskSize => Some(&values.get_svg().mask_size.0),
        _ => None,
    };
    if let Some(sizes) = sizes {
        return Some(sizes.iter().map(size_layer).collect());
    }
    let list = values.property_value_to_typed_value_list(id)?.values;
    match list.as_slice() {
        [] => None,
        // Keep mixed computed expressions intact until CSSMathValue is supported.
        [TypedValue::Numeric(NumericValue::Math(_))] => {
            Some(vec![StyleValue::Opaque(style.property_value(id.name())?)])
        }
        _ => list.into_iter().map(simple_value).collect(),
    }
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

fn keyword_or_opaque(text: String, keyword: &str) -> StyleValue {
    if text == keyword {
        StyleValue::Keyword(text)
    } else {
        StyleValue::Opaque(text)
    }
}

fn text_list(text: String) -> Vec<StyleValue> {
    top_level_comma_separated_component_values(&text)
        .unwrap_or_else(|| vec![text])
        .into_iter()
        .map(|component| StyleValue::from_text(component.trim(), true))
        .collect()
}
