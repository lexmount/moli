use super::TypedStyleValueList;
use style::{
    properties::{ComputedValues, LonghandId, PropertyDeclaration, PropertyId},
    values::specified::Image,
};
use style_traits::ToCss;

/// A single native <image> iteration, including the distinct `none` keyword.
/// CSSImageValue is opaque: preserve the native AST's serialization without
/// interpreting function names or splitting commas inside image functions.
pub enum TypedImageValue {
    None,
    Image(String),
}

fn reify(image: &Image) -> TypedImageValue {
    match image {
        Image::None => TypedImageValue::None,
        _ => TypedImageValue::Image(image.to_css_string()),
    }
}

pub(super) fn from_declaration(declaration: &PropertyDeclaration) -> Option<Vec<TypedImageValue>> {
    match declaration {
        PropertyDeclaration::BackgroundImage(images) => Some(images.0.iter().map(reify).collect()),
        PropertyDeclaration::MaskImage(images) => Some(images.0.iter().map(reify).collect()),
        PropertyDeclaration::BorderImageSource(image)
        | PropertyDeclaration::ListStyleImage(image) => Some(vec![reify(image)]),
        _ => None,
    }
}

pub fn computed_typed_style_value_list(
    computed: &ComputedValues,
    property: &PropertyId,
) -> Option<TypedStyleValueList> {
    if let Ok(shorthand) = property.as_shorthand() {
        if let Some((start, end)) = super::logical_length_pair(shorthand) {
            let start = computed.computed_or_resolved_declaration(start, None);
            let end = computed.computed_or_resolved_declaration(end, None);
            return super::matching_longhand_values(&start, &end).map(TypedStyleValueList::Native);
        }
        return computed
            .shorthand_value_to_typed_value_list(shorthand)
            .map(TypedStyleValueList::Native);
    }
    let id = property.longhand_id()?;
    if id == LonghandId::WillChange {
        let declaration = computed.computed_or_resolved_declaration(id, None);
        return super::will_change_typed_values(&declaration).map(TypedStyleValueList::Native);
    }
    if let Some(values) = computed.property_value_to_typed_value_list(id) {
        return Some(TypedStyleValueList::Native(values));
    }
    match id {
        LonghandId::BackgroundImage
        | LonghandId::MaskImage
        | LonghandId::BorderImageSource
        | LonghandId::ListStyleImage => {
            // Keep computed colors (including symbolic currentcolor), lengths
            // and absolute URLs. This converts
            // the computed AST directly; it does not parse CSSOM used values.
            let declaration = computed.computed_or_resolved_declaration(id, None);
            from_declaration(&declaration).map(TypedStyleValueList::Images)
        }
        LonghandId::AnimationTimingFunction | LonghandId::TransitionTimingFunction => {
            let declaration = computed.computed_or_resolved_declaration(id, None);
            super::easings::from_declaration(&declaration).map(TypedStyleValueList::Easings)
        }
        LonghandId::TransitionProperty => {
            // Computed single property names are identifiers, including known
            // properties whose specified values remain opaque in Typed OM.
            // A multi-property list remains one unsupported CSSStyleValue.
            let PropertyDeclaration::TransitionProperty(properties) =
                computed.computed_or_resolved_declaration(id, None)
            else {
                return None;
            };
            let mut properties = properties.0.iter();
            let property = properties.next()?;
            if properties.next().is_some() {
                return None;
            }
            use style::values::specified::animation::TransitionProperty;
            let keyword = match property {
                TransitionProperty::NonCustom(id) => id.name().to_owned(),
                TransitionProperty::Custom(name) => format!("--{name}"),
                TransitionProperty::Unsupported(ident) => ident.0.to_string(),
            };
            Some(TypedStyleValueList::Native(
                style::typed_om::TypedValueList {
                    values: [style::typed_om::TypedValue::Keyword(
                        style::typed_om::KeywordValue(keyword),
                    )]
                    .into_iter()
                    .collect(),
                },
            ))
        }
        id if super::reifies_single_identifier(id) => {
            let declaration = computed.computed_or_resolved_declaration(id, None);
            let mut css = String::new();
            declaration.to_css(&mut css).ok()?;
            super::identifier_value_list(&css).map(TypedStyleValueList::Native)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_typed_style_value;
    use style::typed_om::TypedValue;

    #[test]
    fn native_image_iterations_preserve_nested_functions_none_and_urls() {
        let source = r#"linear-gradient(red, blue), none, image-set(url("a,b.png") 1x, radial-gradient(red, blue) 2x), url("end.png")"#;
        // mask-image requires browser prefs and is covered by the V8 fixture.
        let property = "background-image";
        let parsed = parse_typed_style_value(property, source, None)
            .unwrap_or_else(|| panic!("valid {property}: {source}"));
        let Some(TypedStyleValueList::Images(images)) = parsed.values else {
            panic!("native image projection: {property}");
        };
        assert_eq!(images.len(), 4);
        assert!(matches!(images[1], TypedImageValue::None));
        let texts: Vec<_> = images
            .iter()
            .map(|value| match value {
                TypedImageValue::None => "none",
                TypedImageValue::Image(text) => text,
            })
            .collect();
        assert_eq!(texts.join(", "), parsed.css_text);
        assert!(texts[2].contains("a,b.png"));
        assert!(texts[2].contains("radial-gradient("));
    }

    #[test]
    fn image_projection_keeps_property_grammar_and_unparsed_boundaries() {
        for property in [
            "background-image",
            "border-image-source",
            "list-style-image",
        ] {
            let parsed =
                parse_typed_style_value(property, r"\6c inear-gradient(red, blue)", None).unwrap();
            assert!(parsed.values.unwrap().is_single_image());
        }
        for property in ["background", "border-image"] {
            let parsed =
                parse_typed_style_value(property, "linear-gradient(red, blue)", None).unwrap();
            assert!(parsed.values.is_none(), "{property} must remain opaque");
        }
        for (property, source) in [
            ("background-image", "linear-gradient(var(--x), blue)"),
            ("--image", "linear-gradient(red, blue)"),
        ] {
            let parsed = parse_typed_style_value(property, source, None).unwrap();
            let values = parsed.values.unwrap();
            assert!(matches!(
                values.native().unwrap().values.as_slice(),
                [TypedValue::Unparsed(_)]
            ));
        }
        for (property, source) in [
            ("width", "linear-gradient(red, blue)"),
            ("border-image-source", "linear-gradient(red, blue), none"),
            ("background-image", "linear-gradient()"),
            ("background-image", "image-set(url(a) -1x)"),
        ] {
            assert!(
                parse_typed_style_value(property, source, None).is_none(),
                "invalid {property}: {source}"
            );
        }
    }
}
