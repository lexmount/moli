// SPDX-License-Identifier: MIT OR Apache-2.0
//
// Presentational hints belong at the Stylo adapter boundary. Keeping legacy
// HTML attributes and SVG presentation attributes here lets the normal
// cascade, inheritance, and relative-length resolver own the result instead
// of teaching layout about authored attribute strings.

use moli_svg::SvgCapabilities;
use selectors::{Element as SelectorsElement, sink::Push};
use style::{
    applicable_declarations::ApplicableDeclarationBlock,
    context::QuirksMode,
    properties::{
        Importance, PropertyDeclaration, PropertyDeclarationBlock, PropertyId,
        SourcePropertyDeclaration, parse_one_declaration_into,
    },
    rule_tree::{CascadeLevel, CascadeOrigin},
    servo_arc::Arc,
    stylesheets::{CssRuleType, Origin, UrlExtraData, layer_rule::LayerOrder},
    values::{
        generics::{
            NonNegative,
            transform::{GenericTransform, Matrix},
        },
        specified::{
            AspectRatio, LengthPercentage, NoCalcLength, NoCalcPercentage, Number, SVGPathData,
            font::FontSize, svg::DProperty, transform::TransformOperation,
        },
    },
};
use style_traits::{ParsingMode, ToCss};

use crate::dom::{
    NodeId,
    forms::parse_html_integer_prefix,
    native::{DomHost, Element, Node},
};

use super::{presentational_hints::synthesize_hidden_presentational_hint, query::QueryElement};

const HTML_NAMESPACE: &str = "http://www.w3.org/1999/xhtml";
const SVG_NAMESPACE: &str = "http://www.w3.org/2000/svg";

// Mirrors the presentation attributes without element-specific SVG rules.
// These attributes participate in the author cascade as presentation hints:
// author rules and an inline style override them, while inheritance observes
// their parsed CSS value. Geometry and transform attributes are selected by
// `svg_presentation_property_name` because their spelling or applicability
// depends on the element.
const SVG_STYLE_PRESENTATION_ATTRIBUTES: &[&str] = &[
    "alignment-baseline",
    "baseline-shift",
    "buffered-rendering",
    "clip",
    "clip-path",
    "clip-rule",
    "color",
    "color-interpolation",
    "color-interpolation-filters",
    "color-rendering",
    "cursor",
    "direction",
    "display",
    "dominant-baseline",
    "fill",
    "fill-opacity",
    "fill-rule",
    "filter",
    "flood-color",
    "flood-opacity",
    "font-family",
    "font-size",
    "font-size-adjust",
    "font-stretch",
    "font-style",
    "font-variant",
    "font-weight",
    "image-rendering",
    "letter-spacing",
    "lighting-color",
    "marker-end",
    "marker-mid",
    "marker-start",
    "mask",
    "mask-type",
    "opacity",
    "overflow",
    "paint-order",
    "pointer-events",
    "shape-rendering",
    "stop-color",
    "stop-opacity",
    "stroke",
    "stroke-dasharray",
    "stroke-dashoffset",
    "stroke-linecap",
    "stroke-linejoin",
    "stroke-miterlimit",
    "stroke-opacity",
    "stroke-width",
    "text-anchor",
    "text-decoration",
    "text-overflow",
    "text-rendering",
    "transform-origin",
    "unicode-bidi",
    "vector-effect",
    "visibility",
    "white-space",
    "word-spacing",
    "writing-mode",
];

/// Whether changing the attribute can change an element's presentation hints.
/// The local name is the exact name stored by the DOM.
pub fn attribute_affects_presentational_hints(
    host: &DomHost,
    handle: NodeId,
    namespace: Option<&str>,
    name: &str,
) -> bool {
    if namespace.is_some() {
        return false;
    }
    let Some(element) = host.node(handle).and_then(Node::as_element) else {
        return false;
    };
    match element.namespace() {
        HTML_NAMESPACE => html_presentation_attribute_applies(element.local_name(), name),
        SVG_NAMESPACE => {
            svg_presentation_property_name(element, name).is_some()
                || (matches!(name, "width" | "height") && is_outermost_svg(host, handle, element))
        }
        _ => false,
    }
}

fn html_presentation_attribute_applies(local_name: &str, name: &str) -> bool {
    match name {
        "hidden" => true,
        "align" => html_block_alignment(local_name).is_some() || is_html_table_row_part(local_name),
        "color" | "size" => local_name == "font",
        "frameborder" => local_name == "iframe",
        "cellpadding" | "cellspacing" => local_name == "table",
        "bgcolor" | "valign" => local_name == "table" || is_html_table_row_part(local_name),
        "width" => {
            has_html_embedded_dimensions(local_name)
                || matches!(local_name, "table" | "td" | "th" | "col" | "colgroup")
        }
        "height" => {
            has_html_embedded_dimensions(local_name)
                || matches!(local_name, "table" | "col" | "colgroup")
                || is_html_table_row_part(local_name)
        }
        _ => false,
    }
}

fn is_html_table_row_part(local_name: &str) -> bool {
    matches!(local_name, "thead" | "tbody" | "tfoot" | "tr" | "td" | "th")
}

fn has_html_embedded_dimensions(local_name: &str) -> bool {
    matches!(local_name, "img" | "object" | "iframe")
}

fn is_outermost_svg(host: &DomHost, handle: NodeId, element: &Element) -> bool {
    element.local_name() == "svg"
        && host
            .parent_node(handle)
            .and_then(|parent| host.node(parent))
            .and_then(Node::as_element)
            .is_none_or(|parent| parent.namespace() != SVG_NAMESPACE)
}

impl QueryElement<'_> {
    pub(in crate::stylo) fn synthesize_presentational_hints<V>(&self, hints: &mut V)
    where
        V: Push<ApplicableDeclarationBlock>,
    {
        // Stylo collects presentation hints before checking
        // `AuthorStylesEnabled`, so the adapter must apply the same Document
        // policy explicitly. Otherwise SVG attributes such as `fill` and
        // legacy HTML attributes such as `cellpadding` leak into an
        // author-style-disabled cascade.
        if !self.author_styles_enabled() {
            return;
        }
        let element = self.element();
        let mut block = PropertyDeclarationBlock::new();
        if element.namespace() == SVG_NAMESPACE {
            if is_outermost_svg(self.host(), self.handle(), element) {
                append_root_svg_size_declarations(element, &mut block);
            }

            let host = self.host();
            let base_url = host
                .svg_use_source_for_node(self.handle())
                .map(|(document, _)| document)
                .or_else(|| host.owner_document_handle(self.handle()))
                .and_then(|document| host.document_base_url_for_handle(document));
            if let Some(base_url) = base_url {
                append_svg_style_presentation_declarations(
                    element,
                    &UrlExtraData::from(base_url),
                    self.read_quirks_mode(),
                    &mut block,
                );
            }
        } else if element.namespace() == HTML_NAMESPACE {
            append_html_direction_declaration(*self, &mut block);
            append_html_text_alignment_declaration(*self, &mut block);
            if element.local_name() == "font" {
                if let Some(color) = element
                    .attribute_ns("", "color")
                    .and_then(parse_html_legacy_color)
                {
                    append_parsed_presentation_declaration(*self, "color", &color, &mut block);
                }
                if let Some(size) = element
                    .attribute_ns("", "size")
                    .and_then(parse_html_legacy_font_size)
                {
                    block.push(
                        PropertyDeclaration::FontSize(FontSize::from_html_size(size)),
                        Importance::Normal,
                    );
                }
            }
            if element.local_name() == "img" {
                append_html_image_size_declarations(element, &mut block);
            } else if has_html_embedded_dimensions(element.local_name()) {
                append_html_embedded_dimension_declarations(element, &mut block);
            } else {
                append_html_table_presentation_declarations(*self, &mut block);
            }
            if html_presentation_attribute_applies(element.local_name(), "frameborder")
                && let Some(value) = element.attribute_ns("", "frameborder")
                && parse_html_integer_prefix(value).unwrap_or(0) == 0
            {
                append_parsed_presentation_declaration(*self, "border-width", "0", &mut block);
            }
        }

        if !block.is_empty() {
            hints.push(ApplicableDeclarationBlock::from_declarations(
                Arc::new(self.shared_lock().wrap(block)),
                CascadeLevel::new(CascadeOrigin::PresHints),
                LayerOrder::root(),
            ));
        }
        synthesize_hidden_presentational_hint(
            self.host(),
            self.handle(),
            self.shared_lock(),
            hints,
        );
    }
}

fn append_html_direction_declaration(
    query_element: QueryElement<'_>,
    block: &mut PropertyDeclarationBlock,
) {
    use crate::CssDirection;
    use style::properties::generated::longhands::direction::computed_value::T as Direction;

    // The HTML direction hint participates below author CSS. The UA's bidi
    // isolation rule is separate, and layout consumes both computed values.
    // Per WHATWG HTML §15.3.5, dir="auto" and <bdi> without valid dir="ltr|rtl"
    // resolve their directionality from first-strong text direction.
    if let Some(direction) = query_element.directionality_hint() {
        let direction = match direction {
            CssDirection::Ltr => Direction::Ltr,
            CssDirection::Rtl => Direction::Rtl,
        };
        block.push(
            PropertyDeclaration::Direction(direction),
            Importance::Normal,
        );
    }
}

fn append_html_text_alignment_declaration(
    element: QueryElement<'_>,
    block: &mut PropertyDeclarationBlock,
) {
    let native = element.element();
    let Some(legacy_block_alignment) = html_block_alignment(native.local_name()) else {
        return;
    };
    let Some(value) = native.attribute_ns("", "align") else {
        return;
    };

    // The legacy values on div and p also align block descendants.
    let alignment = match (legacy_block_alignment, value.to_ascii_lowercase().as_str()) {
        (true, "center" | "middle") => "-moz-center",
        (true, "left") => "-moz-left",
        (true, "right") => "-moz-right",
        (false, "middle") => "center",
        _ => value,
    };
    append_parsed_presentation_declaration(element, "text-align", alignment, block);
}

fn html_block_alignment(local_name: &str) -> Option<bool> {
    match local_name {
        "div" | "p" => Some(true),
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => Some(false),
        _ => None,
    }
}

fn append_html_image_size_declarations(element: &Element, block: &mut PropertyDeclarationBlock) {
    let dimensions = ["width", "height"].map(|attribute| {
        element
            .attribute_ns("", attribute)
            .and_then(|value| parse_html_dimension(value, true, true))
    });
    // Both absolute dimension attributes also map to `aspect-ratio: auto w/h`.
    // This survives an author width/height override, including height:auto,
    // while an author aspect-ratio declaration can override the hint itself.
    if let [
        Some(LengthPercentage::Length(width)),
        Some(LengthPercentage::Length(height)),
    ] = &dimensions
        && let Some(width) = width.to_px_if_absolute()
        && let Some(height) = height.to_px_if_absolute()
    {
        block.push(
            PropertyDeclaration::AspectRatio(Box::new(AspectRatio::from_mapped_ratio(
                width, height,
            ))),
            Importance::Normal,
        );
    }
    for (dimension, is_width) in dimensions.into_iter().zip([true, false]) {
        let Some(size) = dimension else {
            continue;
        };
        let size = style::values::generics::length::Size::LengthPercentage(NonNegative(size));
        block.push(
            if is_width {
                PropertyDeclaration::Width(size)
            } else {
                PropertyDeclaration::Height(size)
            },
            Importance::Normal,
        );
    }
}

fn append_html_table_presentation_declarations(
    element: QueryElement<'_>,
    block: &mut PropertyDeclarationBlock,
) {
    let native = element.element();
    let local_name = native.local_name();
    let is_cell = matches!(local_name, "td" | "th");
    let is_column = matches!(local_name, "col" | "colgroup");
    // Table dimensions are presentation hints, including column-group widths.
    // Keep them in the cascade so author CSS can override them and the table
    // algorithm receives the same constraints as an authored CSS length.
    // Table/cell widths ignore zero; column widths preserve it.
    if html_presentation_attribute_applies(local_name, "width")
        && let Some(width) = native
            .attribute_ns("", "width")
            .and_then(|value| parse_html_dimension(value, true, is_column))
    {
        use style::values::generics::length::Size;
        block.push(
            PropertyDeclaration::Width(Size::LengthPercentage(NonNegative(width))),
            Importance::Normal,
        );
    }

    // Only cell heights ignore zero. Blink also maps height on col/colgroup
    // through HTMLTablePartElement, observable when their display is changed.
    if html_presentation_attribute_applies(local_name, "height")
        && let Some(height) = native
            .attribute_ns("", "height")
            .and_then(|value| parse_html_dimension(value, true, !is_cell))
    {
        use style::values::generics::length::Size;
        block.push(
            PropertyDeclaration::Height(Size::LengthPercentage(NonNegative(height))),
            Importance::Normal,
        );
    }

    if local_name == "table" {
        if let Some(spacing) = native
            .attribute_ns("", "cellspacing")
            .filter(|value| !value.is_empty())
            .and_then(|value| parse_html_dimension(value, false, true))
        {
            append_parsed_presentation_declaration(
                element,
                "border-spacing",
                &spacing.to_css_string(),
                block,
            );
        }

        if let Some(vertical_align) = native
            .attribute_ns("", "valign")
            .filter(|value| !value.is_empty())
        {
            append_parsed_presentation_declaration(
                element,
                "vertical-align",
                vertical_align,
                block,
            );
        }
    }

    if html_presentation_attribute_applies(local_name, "bgcolor")
        && let Some(color) = native
            .attribute_ns("", "bgcolor")
            .and_then(parse_html_legacy_color)
    {
        append_parsed_presentation_declaration(element, "background-color", &color, block);
    }

    if is_html_table_row_part(local_name) {
        append_html_table_part_alignment_declarations(element, block);
    }

    if is_cell {
        append_html_table_cell_padding_declarations(element, block);
    }
}

fn append_html_table_part_alignment_declarations(
    element: QueryElement<'_>,
    block: &mut PropertyDeclarationBlock,
) {
    let native = element.element();
    if let Some(vertical_align) = native.attribute_ns("", "valign") {
        let vertical_align = match vertical_align.to_ascii_lowercase().as_str() {
            "top" => "top",
            "middle" => "middle",
            "bottom" => "bottom",
            "baseline" => "baseline",
            _ => vertical_align,
        };
        append_parsed_presentation_declaration(element, "vertical-align", vertical_align, block);
    }

    if let Some(text_align) = native.attribute_ns("", "align") {
        let text_align = match text_align.to_ascii_lowercase().as_str() {
            "middle" | "center" => "-moz-center",
            "absmiddle" => "center",
            "left" => "-moz-left",
            "right" => "-moz-right",
            _ => text_align,
        };
        append_parsed_presentation_declaration(element, "text-align", text_align, block);
    }
}

fn append_parsed_presentation_declaration(
    element: QueryElement<'_>,
    property_name: &str,
    value: &str,
    block: &mut PropertyDeclarationBlock,
) {
    let Some(base_url) = element
        .host()
        .owner_document_handle(element.handle())
        .and_then(|document| element.host().document_base_url_for_handle(document))
    else {
        return;
    };
    let Ok(property) = PropertyId::parse_enabled_for_all_content(property_name) else {
        return;
    };
    let mut declarations = SourcePropertyDeclaration::default();
    if parse_one_declaration_into(
        &mut declarations,
        property,
        value,
        Origin::Author,
        &UrlExtraData::from(base_url),
        None,
        ParsingMode::DEFAULT,
        element.read_quirks_mode(),
        CssRuleType::Style,
    )
    .is_ok()
    {
        block.extend(declarations.drain(), Importance::Normal);
    }
}

/// Parses the legacy HTML dimension grammar used by HTML presentation attributes.
///
/// Blink accepts an initial run of ASCII digits, an optional fractional part,
/// and then either `%` or arbitrary trailing garbage. Blink classifies an
/// immediately trailing `*` as a relative dimension and omits the resulting
/// presentation hint. A leading `+`, a leading decimal point, and percentage
/// values in `cellspacing` remain invalid.
fn parse_html_dimension(
    value: &str,
    allow_percentage: bool,
    allow_zero: bool,
) -> Option<LengthPercentage> {
    let bytes = value.as_bytes();
    let mut current = bytes
        .iter()
        .position(|byte| !is_html_space(*byte))
        .unwrap_or(bytes.len());
    let number_start = current;
    if !bytes.get(current).is_some_and(u8::is_ascii_digit) {
        return None;
    }
    current += 1;
    while bytes.get(current).is_some_and(u8::is_ascii_digit) {
        current += 1;
    }
    if bytes.get(current) == Some(&b'.') {
        current += 1;
        while bytes.get(current).is_some_and(u8::is_ascii_digit) {
            current += 1;
        }
    }

    let number = value[number_start..current].parse::<f64>().ok()?;
    let number = number.min(f64::from(f32::MAX)) as f32;
    if bytes.get(current) == Some(&b'*') {
        return None;
    }
    if number == 0.0 && !allow_zero {
        return None;
    }
    if bytes.get(current) == Some(&b'%') {
        return allow_percentage
            .then(|| LengthPercentage::Percentage(NoCalcPercentage::new(number / 100.0)));
    }
    Some(LengthPercentage::Length(NoCalcLength::from_px(number)))
}

fn is_html_space(byte: u8) -> bool {
    matches!(byte, b'\t' | b'\n' | 0x0c | b'\r' | b' ')
}

/// Parses an HTML legacy color and returns an opaque CSS hex color.
///
/// This follows Blink's `ParseColorWithLegacyRules`: standard three/six digit
/// hex and named colors win, while other non-empty values use HTML's historical
/// replacement-and-component algorithm.
/// Parse the integer prefix of an HTML `font` element's legacy size.
fn parse_html_legacy_font_size(value: &str) -> Option<u8> {
    let value = value.trim_ascii_start();
    let (base, sign, digits) = if let Some(rest) = value.strip_prefix('+') {
        (3, 1, rest)
    } else if let Some(rest) = value.strip_prefix('-') {
        (3, -1, rest)
    } else {
        (0, 1, value)
    };
    let mut digits = digits.bytes().take_while(u8::is_ascii_digit);
    let first = digits.next()? - b'0';
    let size = digits.fold(first, |size, digit| {
        size.saturating_mul(10).saturating_add(digit - b'0')
    });
    Some((base + sign * i32::from(size)).clamp(1, 7) as u8)
}

fn parse_html_legacy_color(value: &str) -> Option<String> {
    if value.is_empty() {
        return None;
    }
    let value =
        value.trim_matches(|character| matches!(character, '\t' | '\n' | '\u{000c}' | '\r' | ' '));
    if value.eq_ignore_ascii_case("transparent") {
        return None;
    }

    if let Some(color) = parse_short_or_long_hex_color(value) {
        return Some(color);
    }
    if let Ok((red, green, blue)) = cssparser::color::parse_named_color(value) {
        return Some(format!("#{red:02x}{green:02x}{blue:02x}"));
    }

    let mut digits = Vec::with_capacity(130);
    let value = value.strip_prefix('#').unwrap_or(value);
    for character in value.chars() {
        for unit in 0..character.len_utf16() {
            if digits.len() == 128 {
                break;
            }
            digits.push(if unit == 0 && character.is_ascii_hexdigit() {
                character as u8
            } else {
                b'0'
            });
        }
        if digits.len() == 128 {
            break;
        }
    }
    if digits.is_empty() {
        return Some("#000000".to_owned());
    }

    digits.extend_from_slice(b"00");
    if digits.len() < 6 {
        return Some(format!(
            "#{:02x}{:02x}{:02x}",
            hex_nibble(digits[0]),
            hex_nibble(digits[1]),
            hex_nibble(digits[2]),
        ));
    }

    let component_length = digits.len() / 3;
    let search_window = component_length.min(8);
    let mut red = component_length - search_window;
    let mut green = component_length * 2 - search_window;
    let mut blue = component_length * 3 - search_window;
    while digits[red] == b'0'
        && digits[green] == b'0'
        && digits[blue] == b'0'
        && component_length - red > 2
    {
        red += 1;
        green += 1;
        blue += 1;
    }
    Some(format!(
        "#{:02x}{:02x}{:02x}",
        hex_byte(digits[red], digits[red + 1]),
        hex_byte(digits[green], digits[green + 1]),
        hex_byte(digits[blue], digits[blue + 1]),
    ))
}

fn parse_short_or_long_hex_color(value: &str) -> Option<String> {
    let digits = value.strip_prefix('#')?.as_bytes();
    match digits {
        [red, green, blue] if digits.iter().all(u8::is_ascii_hexdigit) => Some(format!(
            "#{0:01x}{0:01x}{1:01x}{1:01x}{2:01x}{2:01x}",
            hex_nibble(*red),
            hex_nibble(*green),
            hex_nibble(*blue),
        )),
        [
            red_high,
            red_low,
            green_high,
            green_low,
            blue_high,
            blue_low,
        ] if digits.iter().all(u8::is_ascii_hexdigit) => Some(format!(
            "#{:02x}{:02x}{:02x}",
            hex_byte(*red_high, *red_low),
            hex_byte(*green_high, *green_low),
            hex_byte(*blue_high, *blue_low),
        )),
        _ => None,
    }
}

fn hex_nibble(byte: u8) -> u8 {
    match byte {
        b'0'..=b'9' => byte - b'0',
        b'a'..=b'f' => byte - b'a' + 10,
        b'A'..=b'F' => byte - b'A' + 10,
        _ => 0,
    }
}

fn hex_byte(high: u8, low: u8) -> u8 {
    hex_nibble(high) * 16 + hex_nibble(low)
}

fn append_root_svg_size_declarations(element: &Element, block: &mut PropertyDeclarationBlock) {
    for (attribute, is_width) in [("width", true), ("height", false)] {
        let Some(value) = element.attribute_ns("", attribute) else {
            continue;
        };
        let Some(size) = parse_svg_size_attribute(value) else {
            continue;
        };
        use style::values::generics::length::Size;
        let size = Size::LengthPercentage(NonNegative(size));
        let declaration = if is_width {
            PropertyDeclaration::Width(size)
        } else {
            PropertyDeclaration::Height(size)
        };
        block.push(declaration, Importance::Normal);
    }
}

fn append_svg_style_presentation_declarations(
    element: &Element,
    url_data: &UrlExtraData,
    quirks_mode: QuirksMode,
    block: &mut PropertyDeclarationBlock,
) {
    for attribute in element.attributes() {
        if !attribute.namespace().is_empty() {
            continue;
        }
        let Some(property_name) = svg_presentation_property_name(element, attribute.local_name())
        else {
            continue;
        };
        if property_name == "d" {
            // SVG attributes retain the complete commands preceding a syntax
            // error. The CSS `d: path()` parser rejects the entire declaration.
            let (path, _) = SVGPathData::parse_bytes(attribute.value().as_bytes());
            block.push(
                PropertyDeclaration::D(DProperty::Path(path)),
                Importance::Normal,
            );
            continue;
        }
        let Ok(property) = PropertyId::parse_enabled_for_all_content(property_name) else {
            continue;
        };
        let mut declarations = SourcePropertyDeclaration::default();
        if parse_one_declaration_into(
            &mut declarations,
            property,
            attribute.value(),
            Origin::Author,
            url_data,
            None,
            ParsingMode::ALLOW_UNITLESS_LENGTH | ParsingMode::ALLOW_ALL_NUMERIC_VALUES,
            quirks_mode,
            CssRuleType::Style,
        )
        .is_ok()
        {
            block.extend(declarations.drain(), Importance::Normal);
        } else if property_name == "transform"
            && let Some(list) = moli_svg::parse_transform_attribute(attribute.value())
            && let Some(matrix) =
                moli_svg::consolidate_transform_matrices(list.into_iter().map(|item| item.matrix))
        {
            // SVG also accepts transform lists that the CSS grammar does not,
            // including rotate(angle, cx, cy) and whitespace-separated arguments.
            let [a, b, c, d, e, f] = [matrix.a, matrix.b, matrix.c, matrix.d, matrix.e, matrix.f]
                .map(|value| value as f32);
            if [a, b, c, d, e, f].into_iter().all(f32::is_finite) {
                let [a, b, c, d, e, f] = [a, b, c, d, e, f].map(Number::new);
                let transform = GenericTransform(
                    vec![TransformOperation::Matrix(Matrix { a, b, c, d, e, f })].into(),
                );
                block.push(
                    PropertyDeclaration::Transform(transform),
                    Importance::Normal,
                );
            }
        }
    }
}

fn svg_presentation_property_name<'a>(
    element: &Element,
    attribute_name: &'a str,
) -> Option<&'a str> {
    let descriptor = element.svg_descriptor()?;
    // The timing `fill` attribute on SVG animation elements must not be
    // reinterpreted as the CSS fill presentation hint. Other presentation
    // attributes remain eligible even though they do not affect rendering.
    if attribute_name == "fill" && descriptor.capabilities.contains(SvgCapabilities::ANIMATION) {
        return None;
    }

    if SVG_STYLE_PRESENTATION_ATTRIBUTES.contains(&attribute_name) {
        return Some(attribute_name);
    }

    descriptor.attribute_named("", attribute_name)?.presentation
}

fn append_html_table_cell_padding_declarations(
    element: QueryElement<'_>,
    block: &mut PropertyDeclarationBlock,
) {
    // Blink's HTMLTableCellElement asks its nearest parent table for a shared
    // cell style. Cells without a parent table instead receive the equivalent
    // 1px fallback from the UA stylesheet.
    let mut ancestor = element.parent_element();
    let padding = loop {
        let Some(current) = ancestor else {
            return;
        };
        let native = current.element();
        if native.namespace() == HTML_NAMESPACE && native.local_name() == "table" {
            break parse_html_table_cell_padding(native.attribute_ns("", "cellpadding"));
        }
        ancestor = current.parent_element();
    };

    // Chromium omits the shared declaration for zero rather than emitting
    // `padding: 0`. That distinction lets lower cascade origins remain
    // observable when the legacy attribute disables the default padding.
    if padding == 0 {
        return;
    }

    let padding = NonNegative(LengthPercentage::Length(NoCalcLength::from_px(f32::from(
        padding,
    ))));
    for declaration in [
        PropertyDeclaration::PaddingTop(padding.clone()),
        PropertyDeclaration::PaddingRight(padding.clone()),
        PropertyDeclaration::PaddingBottom(padding.clone()),
        PropertyDeclaration::PaddingLeft(padding),
    ] {
        block.push(declaration, Importance::Normal);
    }
}

fn append_html_embedded_dimension_declarations(
    element: &Element,
    block: &mut PropertyDeclarationBlock,
) {
    for (attribute, is_width) in [("width", true), ("height", false)] {
        let Some(value) = element.attribute_ns("", attribute) else {
            continue;
        };
        let Some(dimension) = parse_html_dimension_attribute(value) else {
            continue;
        };
        use style::values::generics::length::Size;
        let size = match dimension {
            HtmlDimension::Pixels(value) => LengthPercentage::Length(NoCalcLength::from_px(value)),
            HtmlDimension::Percentage(value) => {
                LengthPercentage::Percentage(NoCalcPercentage::new(value / 100.0))
            }
        };
        let size = Size::LengthPercentage(NonNegative(size));
        let declaration = if is_width {
            PropertyDeclaration::Width(size)
        } else {
            PropertyDeclaration::Height(size)
        };
        block.push(declaration, Importance::Normal);
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum HtmlDimension {
    Pixels(f32),
    Percentage(f32),
}

/// Parses an HTML dimension value as a non-negative CSS pixel length or
/// percentage. HTML's legacy algorithm deliberately accepts trailing junk,
/// but requires the value itself to start with an ASCII digit after leading
/// ASCII whitespace.
fn parse_html_dimension_attribute(value: &str) -> Option<HtmlDimension> {
    let value = value.trim_start_matches(['\t', '\n', '\u{000C}', '\r', ' ']);
    let bytes = value.as_bytes();
    if !bytes.first().is_some_and(u8::is_ascii_digit) {
        return None;
    }

    let integer_end = bytes
        .iter()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    let mut number_end = integer_end;
    if bytes.get(integer_end) == Some(&b'.') {
        number_end += 1;
        number_end += bytes[number_end..]
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count();
    }

    let number = value[..number_end]
        .parse::<f32>()
        .ok()
        .filter(|number| number.is_finite())?;
    if bytes.get(number_end) == Some(&b'%') {
        Some(HtmlDimension::Percentage(number))
    } else {
        Some(HtmlDimension::Pixels(number))
    }
}

/// Mirrors Blink's legacy `cellpadding` state: an absent or exactly empty
/// attribute keeps the historical 1px default; non-empty values use loose
/// signed-integer parsing and are clamped to `uint16_t`.
fn parse_html_table_cell_padding(value: Option<&str>) -> u16 {
    let Some(value) = value else {
        return 1;
    };
    if value.is_empty() {
        return 1;
    }

    parse_loose_i32(value)
        .unwrap_or(0)
        .clamp(0, i32::from(u16::MAX)) as u16
}

fn parse_loose_i32(value: &str) -> Option<i32> {
    let value = value.trim_start();
    let digits_start = usize::from(value.starts_with(['+', '-']));
    let digits_len = value[digits_start..]
        .bytes()
        .take_while(u8::is_ascii_digit)
        .count();
    (digits_len != 0)
        .then(|| &value[..digits_start + digits_len])
        .and_then(|number| number.parse().ok())
}

/// Parses the SVG 2 root `width`/`height` presentation attributes.
///
/// These are CSS `<length-percentage>` values, unlike legacy HTML dimension
/// attributes. Unitless numbers are SVG user units and therefore CSS pixels;
/// relative units such as `em`, `rem`, and viewport units remain specified
/// lengths here so Stylo resolves them in the element's real style context.
fn parse_svg_size_attribute(value: &str) -> Option<LengthPercentage> {
    let value = value.trim();
    if let Some(number) = value.strip_suffix('%') {
        let value = number.trim().parse::<f32>().ok()?;
        return (value.is_finite() && value >= 0.0)
            .then(|| LengthPercentage::Percentage(NoCalcPercentage::new(value / 100.0)));
    }

    // A CSS dimension has no whitespace between its number and unit. Taking
    // only a trailing alphabetic run leaves scientific notation such as
    // `1e3` intact because it ends in a digit.
    let number_len = value
        .trim_end_matches(|character: char| character.is_ascii_alphabetic())
        .len();
    let (number, unit) = value.split_at(number_len);
    let value = number
        .trim()
        .parse::<f32>()
        .ok()
        .filter(|value| value.is_finite() && *value >= 0.0)?;
    let length = if unit.is_empty() {
        NoCalcLength::from_px(value)
    } else {
        NoCalcLength::parse_dimension_with_flags(ParsingMode::DEFAULT, false, value, unit).ok()?
    };
    Some(LengthPercentage::Length(length))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn svg_size_attribute_preserves_relative_units_for_stylo() {
        assert!(parse_svg_size_attribute("1em").is_some());
        assert!(parse_svg_size_attribute("1.5rem").is_some());
        assert!(parse_svg_size_attribute("24").is_some());
        assert!(parse_svg_size_attribute("50%").is_some());
        assert!(parse_svg_size_attribute("auto").is_none());
        assert!(parse_svg_size_attribute("-1em").is_none());
    }

    #[test]
    fn svg_special_presentation_attributes_follow_element_scopes() {
        let element = |local_name: &str| {
            Element::new(
                local_name.to_owned(),
                SVG_NAMESPACE.to_owned(),
                None,
                Vec::new(),
            )
        };

        for local_name in ["foreignObject", "image", "rect", "use"] {
            let element = element(local_name);
            for attribute in ["x", "y", "width", "height"] {
                assert_eq!(
                    svg_presentation_property_name(&element, attribute),
                    Some(attribute),
                    "{attribute} on {local_name}"
                );
            }
        }
        for local_name in ["g", "symbol"] {
            let element = element(local_name);
            assert_eq!(
                svg_presentation_property_name(&element, "transform"),
                Some("transform")
            );
        }
        assert_eq!(
            svg_presentation_property_name(&element("pattern"), "patternTransform"),
            Some("transform")
        );
        assert_eq!(
            svg_presentation_property_name(&element("linearGradient"), "gradientTransform"),
            Some("transform")
        );
        assert_eq!(
            svg_presentation_property_name(&element("linearGradient"), "gradienttransform"),
            None
        );
        assert_eq!(
            svg_presentation_property_name(&element("radialGradient"), "gradientTransform"),
            Some("transform")
        );

        let group = element("g");
        for attribute in ["r", "x", "y", "width", "height", "viewBox"] {
            assert_eq!(svg_presentation_property_name(&group, attribute), None);
        }
        for local_name in ["pattern", "linearGradient", "radialGradient"] {
            assert_eq!(
                svg_presentation_property_name(&element(local_name), "transform"),
                None
            );
        }
        let animate = element("animate");
        assert_eq!(svg_presentation_property_name(&animate, "fill"), None);
        assert_eq!(
            svg_presentation_property_name(&animate, "stroke"),
            Some("stroke")
        );
    }

    #[test]
    fn html_table_cell_padding_matches_blink_legacy_parsing() {
        assert_eq!(parse_html_table_cell_padding(None), 1);
        assert_eq!(parse_html_table_cell_padding(Some("")), 1);
        assert_eq!(parse_html_table_cell_padding(Some("0")), 0);
        assert_eq!(parse_html_table_cell_padding(Some("  +12px")), 12);
        assert_eq!(parse_html_table_cell_padding(Some("-3")), 0);
        assert_eq!(parse_html_table_cell_padding(Some("70000")), u16::MAX);
        assert_eq!(parse_html_table_cell_padding(Some("not-a-number")), 0);
        assert_eq!(parse_html_table_cell_padding(Some("   ")), 0);
        assert_eq!(parse_html_table_cell_padding(Some("2147483648")), 0);
    }

    #[test]
    fn html_table_dimensions_match_blink_legacy_parsing() {
        assert_eq!(
            parse_html_dimension("85%", true, false),
            Some(LengthPercentage::Percentage(NoCalcPercentage::new(0.85)))
        );
        assert_eq!(
            parse_html_dimension(" 10foo", true, true),
            Some(LengthPercentage::Length(NoCalcLength::from_px(10.0)))
        );
        assert_eq!(
            parse_html_dimension("10.%", true, true),
            Some(LengthPercentage::Percentage(NoCalcPercentage::new(0.1)))
        );
        assert!(parse_html_dimension("+10", true, true).is_none());
        assert!(parse_html_dimension(".5", true, true).is_none());
        assert!(parse_html_dimension("50%", false, true).is_none());
        assert!(parse_html_dimension("0", true, false).is_none());
        assert!(parse_html_dimension("10*", true, true).is_none());
        assert_eq!(
            parse_html_dimension("10 *", true, true),
            Some(LengthPercentage::Length(NoCalcLength::from_px(10.0)))
        );
    }

    #[test]
    fn html_table_colors_match_blink_legacy_parsing() {
        assert_eq!(
            parse_html_legacy_color("#f6f6ef").as_deref(),
            Some("#f6f6ef")
        );
        assert_eq!(parse_html_legacy_color("#f60").as_deref(), Some("#ff6600"));
        assert_eq!(parse_html_legacy_color("red").as_deref(), Some("#ff0000"));
        assert_eq!(
            parse_html_legacy_color("chucknorris").as_deref(),
            Some("#c00000")
        );
        assert_eq!(parse_html_legacy_color("transparent"), None);
        assert_eq!(parse_html_legacy_color(""), None);
    }

    #[test]
    fn html_dimension_attribute_uses_legacy_dimension_parsing() {
        assert_eq!(
            parse_html_dimension_attribute("  100"),
            Some(HtmlDimension::Pixels(100.0))
        );
        assert_eq!(
            parse_html_dimension_attribute("12.5px"),
            Some(HtmlDimension::Pixels(12.5))
        );
        assert_eq!(
            parse_html_dimension_attribute("25.5%ignored"),
            Some(HtmlDimension::Percentage(25.5))
        );
        assert_eq!(
            parse_html_dimension_attribute("1.%"),
            Some(HtmlDimension::Percentage(1.0))
        );
        assert_eq!(
            parse_html_dimension_attribute("1."),
            Some(HtmlDimension::Pixels(1.0))
        );
        assert_eq!(
            parse_html_dimension_attribute("1.%ignored"),
            Some(HtmlDimension::Percentage(1.0))
        );
        assert_eq!(
            parse_html_dimension_attribute("1.x%"),
            Some(HtmlDimension::Pixels(1.0))
        );
        assert_eq!(
            parse_html_dimension_attribute("1 %"),
            Some(HtmlDimension::Pixels(1.0))
        );
        assert_eq!(parse_html_dimension_attribute("\u{a0}10"), None);
        assert_eq!(
            parse_html_dimension_attribute("0%"),
            Some(HtmlDimension::Percentage(0.0))
        );
        assert_eq!(parse_html_dimension_attribute("+10"), None);
        assert_eq!(parse_html_dimension_attribute(".5"), None);
        assert_eq!(parse_html_dimension_attribute("auto"), None);
    }
}
