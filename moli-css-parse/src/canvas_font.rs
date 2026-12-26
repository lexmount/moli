//! Canvas stores a computed font snapshot, independent of later style changes.

use cssparser::Parser;
use style::{
    context::TreeCountingCaches,
    device::Device,
    dom::DummyElementContext,
    properties::{ComputedValues, StyleBuilder, shorthands::font, style_structs::Font},
    rule_cache::RuleCacheConditions,
    servo_arc::Arc,
    stylesheets::{CssRuleType, container_rule::ContainerSizeQuery},
    values::{
        computed::{Context, Length, ToComputedValue, font::SingleFontFamily},
        specified::{FontFamily, FontSize, FontWeight, LengthPercentage},
    },
};
use style_traits::ToCss;

use crate::font_face::font_load_query_contains_css_wide_keyword;

fn parse_system_font_shorthand(css_text: &str) -> Option<&'static str> {
    let mut parser = Parser::new(css_text);
    let name = parser.expect_ident_cloned().ok()?;
    if !parser.is_exhausted() {
        return None;
    }
    [
        "caption",
        "icon",
        "menu",
        "message-box",
        "small-caption",
        "status-bar",
    ]
    .into_iter()
    .find(|keyword| name.eq_ignore_ascii_case(keyword))
}

/// The canvas element supplies inherited values when connected. A detached
/// element still has a document for viewport and root-relative units.
pub struct CanvasFontSource {
    pub device: Device,
    pub inherited: Option<Arc<ComputedValues>>,
}

const DEFAULT_CANVAS_FONT_SIZE: f32 = 10.0;

impl CanvasFontSource {
    pub(crate) fn standalone() -> Self {
        let device = crate::device::standalone_device();
        device.set_root_font_size(DEFAULT_CANVAS_FONT_SIZE);
        Self {
            device,
            inherited: None,
        }
    }

    pub(crate) fn with_context<R>(self, compute: impl FnOnce(&Context<'_>) -> R) -> R {
        let parent = self.inherited.unwrap_or_else(default_canvas_style);
        compute(&Context::new(
            StyleBuilder::for_inheritance(&self.device, None, Some(&parent), None),
            self.device.quirks_mode(),
            &mut RuleCacheConditions::default(),
            ContainerSizeQuery::none(),
            style::rule_tree::RuleCascadeFlags::empty(),
            &DummyElementContext {},
            &mut TreeCountingCaches::default(),
        ))
    }
}

fn default_canvas_style() -> Arc<ComputedValues> {
    let mut font = Font::initial_values();
    let mut size = font.clone_font_size();
    size.computed_size.0 = Length::new(DEFAULT_CANVAS_FONT_SIZE);
    size.used_size = size.computed_size;
    font.set_font_size(size);
    ComputedValues::initial_values_with_font_override(font)
}

/// Split the computed shorthand around the independently writable caps value.
/// The drawing context can then serialize it without reparsing a font string.
pub struct CanvasFont {
    pub style_weight: String,
    pub size_family: String,
    pub stretch: String,
    pub variant_caps: String,
}

pub fn parse_css_font_for_canvas(
    value: &str,
    source: impl FnOnce() -> Option<CanvasFontSource>,
) -> Option<CanvasFont> {
    // Servo has no platform system-font resolver. Use the headless UI font
    // and let Stylo resolve the document's medium size.
    let value = if parse_system_font_shorthand(value).is_some() {
        "medium Arial"
    } else {
        value
    };
    if font_load_query_contains_css_wide_keyword(value) {
        return None;
    }
    let font = crate::stylo_stylesheet::with_descriptor_declaration_context(
        CssRuleType::Style,
        |context| {
            Parser::new(value)
                .parse_entirely(|input| font::parse_value(context, input))
                .ok()
        },
    )?;
    serialize(&font, source)
}

fn serialize(
    font: &font::Longhands,
    source: impl FnOnce() -> Option<CanvasFontSource>,
) -> Option<CanvasFont> {
    let compute = |context: &Context<'_>| {
        let size = font.font_size.to_computed_value(context).computed_size();
        let weight = font.font_weight.to_computed_value(context);
        (size.to_css_string(), weight)
    };

    // Absolute sizes and weights do not need a style observation.
    let absolute = matches!(&font.font_size, FontSize::Length(LengthPercentage::Length(l)) if l.length_unit().is_absolute())
        && matches!(&font.font_weight, FontWeight::Absolute(_));
    let (size, weight) = if absolute {
        crate::device::with_initial_css_context(compute)
    } else {
        source()
            .unwrap_or_else(CanvasFontSource::standalone)
            .with_context(compute)
    };

    // The line height is always normal and omitted. Serialize named families
    // individually so that a quoted generic remains distinct from a keyword.
    let FontFamily::Values(families) = &font.font_family else {
        return None;
    };
    let mut parts = Vec::with_capacity(2);
    let style = font.font_style.to_css_string();
    if style != "normal" {
        parts.push(style);
    }
    match weight.value() {
        400.0 => {}
        700.0 => parts.push("bold".into()),
        _ => parts.push(weight.to_css_string()),
    }
    let families = families
        .iter()
        .map(serialize_family)
        .collect::<Vec<_>>()
        .join(", ");
    Some(CanvasFont {
        style_weight: parts.join(" "),
        size_family: format!("{size} {families}"),
        stretch: font.font_width.to_css_string(),
        variant_caps: font.font_variant_caps.to_css_string(),
    })
}

fn serialize_family(family: &SingleFontFamily) -> String {
    match family {
        SingleFontFamily::Generic(generic) => generic.to_css_string(),
        SingleFontFamily::FamilyName(name) => {
            let name: &str = name.name.as_ref();
            let mut parser = Parser::new(name);
            let one_ident = parser
                .expect_ident()
                .is_ok_and(|ident| ident.as_ref() == name)
                && parser.is_exhausted();
            if one_ident
                && !matches!(
                    name.to_ascii_lowercase().as_str(),
                    "serif"
                        | "sans-serif"
                        | "monospace"
                        | "cursive"
                        | "fantasy"
                        | "system-ui"
                        | "math"
                        | "initial"
                        | "inherit"
                        | "unset"
                        | "revert"
                        | "revert-layer"
                        | "default"
                )
            {
                return name.to_owned();
            }
            let mut text = String::new();
            cssparser::serialize_string(name, &mut text).expect("writing to a String");
            text
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canvas_font_skips_style_reads_for_absolute_sizes_and_invalid_input() {
        let parse = |value| parse_css_font_for_canvas(value, || panic!("unexpected style read"));
        let font =
            parse(r#"italic small-caps 400 condensed 0.25in/2 A B, "serif", SERIF"#).unwrap();
        assert_eq!(font.style_weight, "italic");
        assert_eq!(font.size_family, r#"24px "A B", "serif", serif"#);
        assert_eq!(font.stretch, "condensed");
        assert_eq!(font.variant_caps, "small-caps");
        for value in [
            "inherit",
            "12px Arial;",
            "var(--font)",
            "10px serif !important",
            "16px default",
        ] {
            assert!(parse(value).is_none(), "{value}");
        }
    }

    #[test]
    fn canvas_font_without_a_style_source_uses_the_initial_canvas_font() {
        for (value, style_weight, size_family) in [
            ("bolder 1em serif", "bold", "10px serif"),
            ("150% monospace", "", "15px monospace"),
            ("calc(50% + 1px) Arial", "", "6px Arial"),
        ] {
            let font = parse_css_font_for_canvas(value, || None).unwrap();
            assert_eq!(font.style_weight, style_weight);
            assert_eq!(font.size_family, size_family);
            assert_eq!(font.stretch, "normal");
            assert_eq!(font.variant_caps, "normal");
        }
    }
}
