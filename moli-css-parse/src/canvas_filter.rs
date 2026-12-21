//! Parse the Canvas filter setter as a single CSS filter-value-list.
//! Font-relative units and currentColor use the source at assignment time.

use cssparser::Parser;
use style::{
    color::AbsoluteColor,
    parser::Parse,
    stylesheets::CssRuleType,
    values::{
        computed::{Filter, ToComputedValue},
        specified::effects::Filter as SpecifiedFilter,
    },
};
use style::{
    context::TreeCountingCaches,
    device::Device,
    dom::DummyElementContext,
    properties::{ComputedValues, StyleBuilder, style_structs::Font},
    rule_cache::RuleCacheConditions,
    servo_arc::Arc,
    stylesheets::container_rule::ContainerSizeQuery,
    values::computed::{Context, Length},
};

/// The canvas element supplies inherited values when connected. A detached
/// element still has a document for viewport and root-relative units.
pub struct CanvasFilterSource {
    pub device: Device,
    pub inherited: Option<Arc<ComputedValues>>,
}

const DEFAULT_CANVAS_FONT_SIZE: f32 = 10.0;

impl CanvasFilterSource {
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

pub struct CanvasFilterList {
    pub filters: Vec<Filter>,
    pub current_color: AbsoluteColor,
}

pub fn parse_css_filter_for_canvas(
    value: &str,
    source: impl FnOnce() -> Option<CanvasFilterSource>,
) -> Option<CanvasFilterList> {
    let specified = crate::stylo_stylesheet::with_descriptor_declaration_context(
        CssRuleType::Style,
        |context| {
            let mut parser = Parser::new(value);
            let mut filters = Vec::new();
            if parser
                .try_parse(|p| p.expect_ident_matching("none"))
                .is_ok()
            {
                parser.expect_exhausted().ok()?;
            } else {
                loop {
                    filters.push(SpecifiedFilter::parse(context, &mut parser).ok()?);
                    if parser.is_exhausted() {
                        break;
                    }
                }
            }
            Some(filters)
        },
    )?;
    // Most filters, including absolute blur lengths, need no style observation.
    if !specified
        .iter()
        .any(|f| matches!(f, SpecifiedFilter::DropShadow(_)))
        && let Ok(filters) = specified
            .iter()
            .map(SpecifiedFilter::to_computed_value_without_context)
            .collect::<Result<Vec<_>, _>>()
    {
        return Some(CanvasFilterList {
            filters,
            current_color: AbsoluteColor::BLACK,
        });
    }
    let source = source().unwrap_or_else(CanvasFilterSource::standalone);
    let current_color = source
        .inherited
        .as_ref()
        .map_or(AbsoluteColor::BLACK, |style| style.clone_color());
    let filters = source.with_context(|context| {
        specified
            .iter()
            .map(|filter| filter.to_computed_value(context))
            .collect()
    });
    Some(CanvasFilterList {
        filters,
        current_color,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn canvas_filter_parses_one_complete_value_list() {
        let parse = |s| parse_css_filter_for_canvas(s, || None);
        for s in [
            "",
            "unset",
            "initial",
            "inherit",
            "none blur(1px)",
            "blur(5)",
            "blur(-2px)",
            "invert(1);",
            "hue-rotate(2)",
            "var(--x)",
            "opacity() garbage",
        ] {
            assert!(parse(s).is_none(), "{s}");
        }
        let list = parse("blur(2em) opacity(60%) contrast(2) drop-shadow(0 1px red)").unwrap();
        assert_eq!(list.filters.len(), 4);
        assert!(matches!(list.filters[0], Filter::Blur(l) if l.px() == 20.0));
        assert!(matches!(list.filters[1], Filter::Opacity(a) if (a.0 - 0.6).abs() < 0.001));
        assert!(matches!(list.filters[2], Filter::Contrast(a) if a.0 == 2.0));
        assert!(matches!(list.filters[3], Filter::DropShadow(_)));
        assert!(parse("none").unwrap().filters.is_empty());
        assert_eq!(
            parse_css_filter_for_canvas("blur(4px) brightness(50%)", || panic!(
                "absolute filters do not need a document"
            ))
            .unwrap()
            .filters
            .len(),
            2
        );
    }
}
