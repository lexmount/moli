//! Typed OM projection of Stylo-owned property grammar and value types.

use cssparser::Parser;
use style::{
    context::QuirksMode,
    custom_properties::{AttrTaint, SpecifiedValue},
    parser::{Parse, ParserContext},
    properties::{
        CSSWideKeyword, Importance, LonghandId, PropertyDeclaration, PropertyDeclarationBlock,
        PropertyDeclarationId, PropertyId, ShorthandId, SourcePropertyDeclaration,
        parse_one_declaration_into,
    },
    stylesheets::{CssRuleType, CssRuleTypes, Origin, UrlExtraData},
    typed_om::{KeywordValue, ToTyped, TypedValue, TypedValueList, UnparsedValue},
    values::specified::{AlignmentBaseline, BaselineSource, Number, WillChange},
};
use style_traits::{ParsingMode, ToCss};

pub(crate) mod easings;
mod images;
#[cfg(test)]
mod keyword_defaults;
mod tokens;

pub use easings::TypedEasingValue;
pub use images::{TypedImageValue, computed_typed_style_value_list};

/// Stylo's general projection plus native image and easing ASTs which its
/// pinned ToTyped implementation cannot project completely.
pub enum TypedStyleValueList {
    Native(TypedValueList),
    Images(Vec<TypedImageValue>),
    Easings(Vec<TypedEasingValue>),
}

impl TypedStyleValueList {
    pub fn native(&self) -> Option<&TypedValueList> {
        match self {
            Self::Native(values) => Some(values),
            Self::Images(_) | Self::Easings(_) => None,
        }
    }

    pub fn len(&self) -> usize {
        match self {
            Self::Native(values) => values.values.len(),
            Self::Images(values) => values.len(),
            Self::Easings(values) => values.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn is_single_image(&self) -> bool {
        match self {
            Self::Native(values) => matches!(values.values.as_slice(), [TypedValue::Image(_)]),
            Self::Images(values) => matches!(values.as_slice(), [TypedImageValue::Image(_)]),
            Self::Easings(_) => false,
        }
    }
}

pub struct ParsedTypedStyleValue {
    /// CSSOM serialization of the validated declaration (including shorthands).
    pub css_text: String,
    /// None denotes a property-associated value without a specialized projection.
    pub values: Option<TypedStyleValueList>,
    /// Declaration text used when CSSOM serialization drops information that
    /// determines how an opaque value reifies in Typed OM.
    pub declaration_text: Option<String>,
}

/// These SVG stroke properties accept a number in addition to length and percentage.
pub fn is_svg_stroke_length(property: &PropertyId) -> bool {
    matches!(
        property.longhand_id(),
        Some(LonghandId::StrokeWidth | LonghandId::StrokeDashoffset | LonghandId::StrokeDasharray)
    )
}

fn specified_svg_stroke_number(
    property: &PropertyId,
    css_text: &str,
    url_data: &UrlExtraData,
) -> Option<Number> {
    if !is_svg_stroke_length(property) {
        return None;
    }
    let context = ParserContext::new(
        Origin::Author,
        url_data,
        Some(CssRuleType::Style),
        ParsingMode::DEFAULT,
        QuirksMode::NoQuirks,
        Default::default(),
        None,
        None,
        AttrTaint::default(),
    );
    Parser::new(css_text)
        .parse_entirely(|input| {
            if property.longhand_id() == Some(LonghandId::StrokeDashoffset) {
                Number::parse(&context, input)
            } else {
                Number::parse_non_negative(&context, input)
            }
        })
        .ok()
}

/// Parse exactly one value, never a declaration list or an !important suffix.
/// Interface exposure and Chromium compatibility property aliases belong to the
/// caller. Use Stylo's property grammar with the system font shorthand
/// recognized by CSSOM's compatibility storage.
pub fn parse_typed_style_value(
    property: &str,
    css_text: &str,
    base_url: Option<&url::Url>,
) -> Option<ParsedTypedStyleValue> {
    let id = PropertyId::parse_enabled_for_all_content(property).ok()?;
    if let PropertyId::NonCustom(id) = &id
        && !id.allowed_in_rule(CssRuleTypes::from(CssRuleType::Style))
    {
        return None;
    }
    if property.eq_ignore_ascii_case("font")
        && let Some(keyword) = crate::font_face::parse_system_font_shorthand(css_text)
    {
        return Some(ParsedTypedStyleValue {
            css_text: keyword.to_owned(),
            values: None,
            declaration_text: None,
        });
    }
    // Empty or comment-only text cannot produce a CSSStyleValue for parse().
    Parser::new(css_text).next().ok()?;
    let base_url = base_url
        .cloned()
        .unwrap_or_else(|| url::Url::parse("about:blank").expect("static URL"));
    let url_data = UrlExtraData::from(base_url);
    // The SVG stroke grammar accepts unitless user coordinates. Stylo
    // stores them as lengths. Preserve the specified number's type for
    // Typed OM and adapt numeric calculations to the native length grammar.
    let svg_number = specified_svg_stroke_number(&id, css_text, &url_data);
    let svg_length = svg_number
        .as_ref()
        .and_then(Number::as_calc)
        .map(|_| format!("calc({css_text} * 1px)"));
    let declaration_text = svg_length.as_deref().unwrap_or(css_text);
    let mut declarations = SourcePropertyDeclaration::default();
    parse_one_declaration_into(
        &mut declarations,
        id.clone(),
        declaration_text,
        Origin::Author,
        &url_data,
        None,
        ParsingMode::DEFAULT,
        QuirksMode::NoQuirks,
        CssRuleType::Style,
    )
    .ok()?;
    let mut block = PropertyDeclarationBlock::new();
    block.extend(declarations.drain(), Importance::Normal);
    if let Some(longhand) = explicit_component_longhand(property)
        && let Some(value) = typed_component_value_from_block(&block, longhand)
    {
        return Some(value);
    }
    let mut serialized = String::new();
    block.property_value_to_css(&id, &mut serialized).ok()?;
    let unparsed = property.starts_with("--")
        || block
            .declaration_importance_iter()
            .any(|(value, _)| matches!(value, PropertyDeclaration::WithVariables(_)));
    let values = if unparsed {
        Some(TypedValueList {
            values: [TypedValue::Unparsed(reify_unparsed_style_value(
                css_text,
                Some(&url_data),
            )?)]
            .into_iter()
            .collect(),
        })
    } else if let Some(keyword) = css_wide_keyword(&block) {
        // Shorthand expansion stores the same CSS-wide keyword on each longhand.
        keyword.to_typed_value_list()
    } else if id.longhand_id() == Some(LonghandId::WillChange) {
        let (declaration, _) =
            block.get(PropertyDeclarationId::Longhand(LonghandId::WillChange))?;
        will_change_typed_values(declaration)
    } else if let Some(svg_number) = svg_number {
        svg_number.to_typed_value_list()
    } else if matches!(id.as_shorthand(), Ok(ShorthandId::VerticalAlign)) {
        // CSS Inline expands vertical-align into baseline longhands, but
        // Typed OM explicitly exposes its scalar numeric/keyword forms.
        // Read the original AST: shorthand serialization collapses a literal
        // 0px into `baseline`, losing its numeric type.
        vertical_align_values(&block, css_text, &serialized)
    } else if let Some((start, end)) = id.as_shorthand().ok().and_then(logical_length_pair) {
        let (start, _) = block.get(PropertyDeclarationId::Longhand(start))?;
        let (end, _) = block.get(PropertyDeclarationId::Longhand(end))?;
        matching_longhand_values(start, end)
    } else {
        block.property_value_to_typed_value_list(&id).ok()?
    };
    let values = values.map(TypedStyleValueList::Native).or_else(|| {
        let (declaration, _) = block.get(id.as_shorthand().err()?)?;
        specified_two_axis_values(declaration, &serialized)
            .map(TypedStyleValueList::Native)
            .or_else(|| images::from_declaration(declaration).map(TypedStyleValueList::Images))
            .or_else(|| easings::from_declaration(declaration).map(TypedStyleValueList::Easings))
            .or_else(|| {
                let longhand = id.longhand_id()?;
                if !reifies_single_identifier(longhand) {
                    return None;
                }
                identifier_value_list(&serialized).map(TypedStyleValueList::Native)
            })
    });
    Some(ParsedTypedStyleValue {
        css_text: serialized,
        values,
        declaration_text: None,
    })
}

/// These properties can serialize a pair and a single keyword identically.
/// Read their components from the declaration before CSSOM shortens the value.
pub fn explicit_component_longhand(property: &str) -> Option<LonghandId> {
    if property.eq_ignore_ascii_case("paint-order") {
        Some(LonghandId::PaintOrder)
    } else if property.eq_ignore_ascii_case("scroll-snap-type") {
        Some(LonghandId::ScrollSnapType)
    } else {
        None
    }
}

pub(crate) fn typed_component_value_from_block(
    block: &PropertyDeclarationBlock,
    longhand: LonghandId,
) -> Option<ParsedTypedStyleValue> {
    let (declaration, _) = block.get(PropertyDeclarationId::Longhand(longhand))?;
    typed_component_value(declaration)
}

/// Keep the full component list for copies of an opaque Typed OM value.
pub fn typed_component_value(declaration: &PropertyDeclaration) -> Option<ParsedTypedStyleValue> {
    fn reify<T: ToCss + ToTyped>(
        value: &T,
        components: impl FnOnce() -> String,
    ) -> ParsedTypedStyleValue {
        let css_text = value.to_css_string();
        let values = value.to_typed_value_list().map(TypedStyleValueList::Native);
        let declaration_text = values
            .is_none()
            .then(components)
            .filter(|text| *text != css_text);
        ParsedTypedStyleValue {
            css_text,
            values,
            declaration_text,
        }
    }

    match declaration {
        PropertyDeclaration::PaintOrder(value) => {
            Some(reify(value, || value.specified_components_to_css_string()))
        }
        PropertyDeclaration::ScrollSnapType(value) => {
            Some(reify(value, || value.specified_components_to_css_string()))
        }
        _ => None,
    }
}

// These declarations' serialized forms preserve the distinction between a
// single identifier and an opaque value such as symbols() or two overflow sides.
fn reifies_single_identifier(id: LonghandId) -> bool {
    matches!(
        id,
        LonghandId::ListStyleType
            | LonghandId::TextOverflow
            | LonghandId::GridRowStart
            | LonghandId::GridRowEnd
            | LonghandId::GridColumnStart
            | LonghandId::GridColumnEnd
    )
}

fn identifier_value_list(css: &str) -> Option<TypedValueList> {
    let keyword = Parser::new(css)
        .parse_entirely(|input| {
            Ok::<_, cssparser::ParseError<()>>(input.expect_ident_cloned()?.to_string())
        })
        .ok()?;
    Some(TypedValueList {
        values: [TypedValue::Keyword(KeywordValue(keyword))]
            .into_iter()
            .collect(),
    })
}

fn will_change_typed_values(declaration: &PropertyDeclaration) -> Option<TypedValueList> {
    let PropertyDeclaration::WillChange(value) = declaration else {
        return None;
    };
    // The feature list is one opaque value, even when it has only one item.
    if *value == WillChange::auto() {
        value.to_typed_value_list()
    } else {
        None
    }
}

fn logical_length_pair(shorthand: ShorthandId) -> Option<(LonghandId, LonghandId)> {
    if !matches!(
        shorthand,
        ShorthandId::MarginBlock
            | ShorthandId::MarginInline
            | ShorthandId::PaddingBlock
            | ShorthandId::PaddingInline
            | ShorthandId::InsetBlock
            | ShorthandId::InsetInline
    ) {
        return None;
    }
    let mut longhands = shorthand.longhands();
    Some((longhands.next()?, longhands.next()?))
}

fn matching_longhand_values(
    start: &PropertyDeclaration,
    end: &PropertyDeclaration,
) -> Option<TypedValueList> {
    // The shorthand can expose one typed component when both sides serialize
    // to the same value. Distinct sides remain a single opaque CSSStyleValue.
    let mut start_css = String::new();
    let mut end_css = String::new();
    start.to_css(&mut start_css).ok()?;
    end.to_css(&mut end_css).ok()?;
    if start_css != end_css {
        return None;
    }
    start.to_typed_value_list()
}

fn specified_two_axis_values(
    declaration: &PropertyDeclaration,
    serialized: &str,
) -> Option<TypedValueList> {
    if matches!(
        declaration,
        PropertyDeclaration::BorderImageRepeat(_) | PropertyDeclaration::ScrollSnapAlign(_)
    ) {
        // Stylo serializes matching axes as one keyword after validating both.
        // Preserve a distinct pair as an opaque, property-associated value.
        return identifier_value_list(serialized);
    }

    let radius = match declaration {
        PropertyDeclaration::BorderTopLeftRadius(radius)
        | PropertyDeclaration::BorderTopRightRadius(radius)
        | PropertyDeclaration::BorderBottomRightRadius(radius)
        | PropertyDeclaration::BorderBottomLeftRadius(radius)
        | PropertyDeclaration::BorderStartStartRadius(radius)
        | PropertyDeclaration::BorderStartEndRadius(radius)
        | PropertyDeclaration::BorderEndStartRadius(radius)
        | PropertyDeclaration::BorderEndEndRadius(radius) => &radius.0,
        _ => return None,
    };
    // Stylo stores the two axes even when CSSOM serializes them as one
    // specified value. A pair with distinct axes remains a CSSStyleValue.
    if radius.width != radius.height {
        return None;
    }
    radius.width.to_typed_value_list()
}

fn vertical_align_values(
    block: &PropertyDeclarationBlock,
    source: &str,
    serialized: &str,
) -> Option<TypedValueList> {
    if let Some(keyword) = css_wide_keyword(block) {
        return keyword.to_typed_value_list();
    }
    if Parser::new(source)
        .parse_entirely(|input| Ok::<_, cssparser::ParseError<()>>(input.expect_ident_cloned()?))
        .is_ok()
    {
        return Some(TypedValueList {
            values: [TypedValue::Keyword(KeywordValue(serialized.to_owned()))]
                .into_iter()
                .collect(),
        });
    }
    let (PropertyDeclaration::AlignmentBaseline(alignment), _) = block.get(
        PropertyDeclarationId::Longhand(LonghandId::AlignmentBaseline),
    )?
    else {
        return None;
    };
    let (PropertyDeclaration::BaselineSource(baseline), _) =
        block.get(PropertyDeclarationId::Longhand(LonghandId::BaselineSource))?
    else {
        return None;
    };
    if *alignment != AlignmentBaseline::Baseline || *baseline != BaselineSource::Auto {
        return None;
    }
    let (PropertyDeclaration::BaselineShift(shift), _) =
        block.get(PropertyDeclarationId::Longhand(LonghandId::BaselineShift))?
    else {
        return None;
    };
    let values = shift.to_typed_value_list()?;
    matches!(values.values.as_slice(), [TypedValue::Numeric(_)]).then_some(values)
}

fn css_wide_keyword(block: &PropertyDeclarationBlock) -> Option<CSSWideKeyword> {
    let mut declarations = block.declaration_importance_iter();
    let keyword = declarations.next()?.0.get_css_wide_keyword()?;
    declarations
        .all(|(declaration, _)| declaration.get_css_wide_keyword() == Some(keyword))
        .then_some(keyword)
}

/// Preserve var() references in raw tokens, including inside other functions.
/// Stylo validates and recovers the token stream first. The token projection is
/// iterative and leaves env()/attr() as raw syntax instead of treating them as
/// CSSVariableReferenceValue objects (whose names must begin with --).
pub fn reify_unparsed_style_value(
    css_text: &str,
    url_data: Option<&UrlExtraData>,
) -> Option<UnparsedValue> {
    let fallback_url;
    let url_data = match url_data {
        Some(value) => value,
        None => {
            fallback_url = UrlExtraData::from(url::Url::parse("about:blank").ok()?);
            &fallback_url
        }
    };
    let value = Parser::new(css_text)
        .parse_entirely(|input| SpecifiedValue::parse(input, None, url_data))
        .ok()?;
    tokens::reify(value.css_text())
}

#[cfg(test)]
mod tests {
    use super::*;
    use style::typed_om::{NumericValue, UnparsedSegment};

    #[test]
    fn scalar_identifiers_preserve_their_spelling_and_compound_boundaries() {
        crate::ensure_stylo_browser_compat_prefs();
        for (property, css, keyword) in [
            ("list-style-type", "none", "none"),
            ("list-style-type", r"Marker\ name", "Marker name"),
            ("text-overflow", "ellipsis", "ellipsis"),
            ("paint-order", "normal", "normal"),
            ("paint-order", "fill", "fill"),
            ("paint-order", "stroke", "stroke"),
            ("paint-order", "markers", "markers"),
        ] {
            let parsed = parse_typed_style_value(property, css, None)
                .unwrap_or_else(|| panic!("valid {property}: {css}"));
            assert!(matches!(
                native_values(parsed).values.as_slice(),
                [TypedValue::Keyword(value)] if value.0 == keyword
            ));
        }
        for (property, css) in [
            ("list-style-type", r#""Marker name""#),
            ("text-overflow", "clip ellipsis"),
        ] {
            let parsed = parse_typed_style_value(property, css, None)
                .unwrap_or_else(|| panic!("valid {property}: {css}"));
            assert!(parsed.values.is_none(), "{property}: {css}");
        }
        let pair = parse_typed_style_value("paint-order", "fill stroke", None).unwrap();
        assert!(pair.values.is_none());
        assert_eq!(pair.css_text, "fill");
        assert_eq!(pair.declaration_text.as_deref(), Some("fill stroke"));
    }

    #[test]
    fn matching_keyword_axes_reify_as_a_specified_keyword() {
        for (property, same_axes, keyword, different_axes) in [
            ("border-image-repeat", "round round", "round", "round space"),
            ("scroll-snap-align", "end end", "end", "end start"),
        ] {
            let scalar = parse_typed_style_value(property, same_axes, None).unwrap();
            assert_eq!(scalar.css_text, keyword);
            assert!(matches!(
                scalar.values.unwrap().native().unwrap().values.as_slice(),
                [TypedValue::Keyword(value)] if value.0 == keyword
            ));

            let pair = parse_typed_style_value(property, different_axes, None).unwrap();
            assert_eq!(pair.css_text, different_axes);
            assert!(pair.values.is_none());
        }
    }

    #[test]
    fn corner_radius_reifies_a_specified_scalar() {
        for property in ["border-top-left-radius", "border-start-start-radius"] {
            let scalar = parse_typed_style_value(property, "5% 5%", None).unwrap();
            assert_eq!(scalar.css_text, "5%");
            assert!(matches!(
                scalar.values.unwrap().native().unwrap().values.as_slice(),
                [TypedValue::Numeric(NumericValue::Unit(unit))] if unit.unit_str() == "percent"
            ));

            let pair = parse_typed_style_value(property, "5% 7px", None).unwrap();
            assert_eq!(pair.css_text, "5% 7px");
            assert!(pair.values.is_none());
        }
    }

    #[test]
    fn logical_shorthands_reify_matching_lengths_and_percentages() {
        for property in [
            "margin-block",
            "margin-inline",
            "padding-block",
            "padding-inline",
            "inset-block",
            "inset-inline",
        ] {
            for (text, unit) in [("3px", "px"), ("20% 20%", "percent")] {
                let scalar = parse_typed_style_value(property, text, None).unwrap();
                assert!(matches!(
                    scalar.values.unwrap().native().unwrap().values.as_slice(),
                    [TypedValue::Numeric(NumericValue::Unit(value))] if value.unit_str() == unit
                ));
            }
            let pair = parse_typed_style_value(property, "3px 20%", None).unwrap();
            assert_eq!(pair.css_text, "3px 20%");
            assert!(pair.values.is_none());
        }
    }

    #[test]
    fn initial_baseline_shift_interpolates_from_zero() {
        use style::properties::{ComputedValues, style_structs::Font};
        use style::values::animated::{Animate, Context, Procedure, ToAnimatedValue};
        use style::values::computed::{BaselineShift, Length, LengthPercentage};
        let style = ComputedValues::initial_values_with_font_override(Font::initial_values());
        let context = Context { style: &style };
        let initial = style.clone_baseline_shift();
        assert_eq!(initial.to_css_string(), "0px");
        let shift = BaselineShift::Length(LengthPercentage::new_length(Length::new(8.0)));
        let initial = initial.to_animated_value(&context);
        let shift = shift.to_animated_value(&context);
        let midpoint = initial
            .animate(&shift, Procedure::Interpolate { progress: 0.5 })
            .unwrap();
        assert_eq!(
            BaselineShift::from_animated_value(midpoint).to_css_string(),
            "4px"
        );
    }

    fn native_values(parsed: ParsedTypedStyleValue) -> TypedValueList {
        match parsed.values.expect("typed values") {
            TypedStyleValueList::Native(values) => values,
            TypedStyleValueList::Images(_) | TypedStyleValueList::Easings(_) => {
                panic!("unexpected non-native projection")
            }
        }
    }

    #[test]
    fn vertical_align_keeps_typed_scalars_despite_native_shorthand_expansion() {
        for (source, unit) in [("0px", "px"), ("0%", "percent"), ("3em", "em")] {
            let values =
                native_values(parse_typed_style_value("vertical-align", source, None).unwrap());
            assert!(
                matches!(&values.values[0], TypedValue::Numeric(NumericValue::Unit(value)) if value.unit_str() == unit),
                "{source}"
            );
        }
        for source in ["baseline", "super", "initial", "inherit", r"\62 aseline"] {
            let values =
                native_values(parse_typed_style_value("vertical-align", source, None).unwrap());
            assert!(
                matches!(&values.values[0], TypedValue::Keyword(_)),
                "{source}"
            );
        }
        for source in ["calc(0px + 0em)", "calc(0% + 0%)"] {
            let values =
                native_values(parse_typed_style_value("vertical-align", source, None).unwrap());
            assert!(
                matches!(&values.values[0], TypedValue::Numeric(_)),
                "{source}"
            );
        }
        let compound = parse_typed_style_value("vertical-align", "first 2px", None).unwrap();
        assert!(compound.values.is_none());
        assert!(
            parse_typed_style_value("background", "0px", None)
                .unwrap()
                .values
                .is_none()
        );
    }

    #[test]
    fn css_wide_keywords_reify_across_longhands_and_shorthands() {
        for property in [
            "all",
            "width",
            "color",
            "animation-name",
            "margin",
            "margin-inline",
            "background",
            "background-position",
            "border",
        ] {
            for keyword in ["initial", "inherit", "unset", "revert", "revert-layer"] {
                let source = format!("/**/{} /**/", keyword.to_ascii_uppercase());
                let parsed = parse_typed_style_value(property, &source, None)
                    .unwrap_or_else(|| panic!("{property}: {source}"));
                let values = native_values(parsed);
                assert_eq!(values.values.len(), 1, "{property}: {keyword}");
                assert!(
                    matches!(&values.values[0], TypedValue::Keyword(value) if value.0 == keyword),
                    "{property}: {keyword}"
                );
            }
        }
        for property in ["all", "margin"] {
            let parsed = parse_typed_style_value(property, r"\69 nherit", None).unwrap();
            assert!(matches!(
                &native_values(parsed).values[0], TypedValue::Keyword(value) if value.0 == "inherit"
            ));
        }
        for (property, source) in [
            ("margin", "initial 1px"),
            ("margin", "initial, inherit"),
            ("all", "auto"),
            ("unknown-property", "initial"),
        ] {
            assert!(parse_typed_style_value(property, source, None).is_none());
        }
        for (property, source) in [
            ("margin", "auto"),
            ("background", "none"),
            ("font", "medium serif"),
        ] {
            assert!(
                parse_typed_style_value(property, source, None)
                    .unwrap()
                    .values
                    .is_none()
            );
        }
        for (property, source) in [
            ("all", "var(--x, initial)"),
            ("margin", "var(--x, initial)"),
            ("--x", "initial"),
        ] {
            let parsed = parse_typed_style_value(property, source, None).unwrap();
            assert!(matches!(
                &native_values(parsed).values[0],
                TypedValue::Unparsed(_)
            ));
        }
    }

    #[test]
    fn typed_property_parsing_uses_grammar_and_property_types() {
        for (name, value) in [
            ("width", "10deg"),
            ("margin", "10deg"),
            ("display", "block; color: red"),
            ("width", "1px !important"),
            ("--x", "one; two"),
            ("--x", "!important"),
            ("--x", ""),
            ("--x", "/**/"),
        ] {
            assert!(
                parse_typed_style_value(name, value, None).is_none(),
                "{name}: {value}"
            );
        }
        let parsed = parse_typed_style_value("width", "0", None).unwrap();
        let TypedValue::Numeric(NumericValue::Unit(value)) = &native_values(parsed).values[0]
        else {
            panic!("length zero must remain a dimension");
        };
        assert_eq!(value.unit_str(), "px");
        assert_eq!(value.value, 0.0);
        assert_eq!(
            parse_typed_style_value("transition-duration", "1s, 2s", None)
                .unwrap()
                .values
                .unwrap()
                .len(),
            2
        );
        assert!(
            parse_typed_style_value("margin", "1px", None)
                .unwrap()
                .values
                .is_none()
        );
        assert!(
            parse_typed_style_value("color", "red", None)
                .unwrap()
                .values
                .is_none()
        );
    }

    #[test]
    fn unparsed_projection_retains_empty_nested_and_non_var_fallbacks() {
        let parsed =
            parse_typed_style_value("margin", "calc(1px + var(--x, env(foo, var(--y,))))", None)
                .unwrap();
        let TypedValue::Unparsed(parts) = &native_values(parsed).values[0] else {
            panic!("unparsed shorthand");
        };
        assert!(matches!(&parts[0], UnparsedSegment::String(text) if text == "calc(1px + "));
        let UnparsedSegment::VariableReference(reference) = &parts[1] else {
            panic!("outer reference");
        };
        assert_eq!(reference.variable, "--x");
        assert!(reference.has_fallback);
        assert!(
            matches!(&reference.fallback[0], UnparsedSegment::String(text) if text == " env(foo, ")
        );
        let UnparsedSegment::VariableReference(inner) = &reference.fallback[1] else {
            panic!("inner reference");
        };
        assert!(inner.has_fallback);
        assert!(inner.fallback.is_empty());
        assert!(matches!(&reference.fallback[2], UnparsedSegment::String(text) if text == ")"));
        assert!(matches!(&parts[2], UnparsedSegment::String(text) if text == ")"));
        let eof = reify_unparsed_style_value("var(--eof", None).unwrap();
        assert!(
            matches!(&eof[0], UnparsedSegment::VariableReference(value) if value.variable == "--eof" && !value.has_fallback)
        );
    }
}
