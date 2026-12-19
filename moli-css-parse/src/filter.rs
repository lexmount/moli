//! CSS filter-value-list parsing shared by rendering clients.

use cssparser::Parser;
use style::{
    parser::Parse,
    stylesheets::CssRuleType,
    values::{
        computed::{Context, Filter, ToComputedValue},
        specified::effects::Filter as SpecifiedFilter,
    },
};

/// Parse one whole list. An absent context accepts only context-free filters.
/// Resolve currentColor on drop shadows at paint time.
pub fn parse_css_filter_list(value: &str, context: Option<&Context<'_>>) -> Option<Vec<Filter>> {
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

    if let Some(context) = context {
        return Some(
            specified
                .iter()
                .map(|filter| filter.to_computed_value(context))
                .collect(),
        );
    }
    specified
        .iter()
        .map(SpecifiedFilter::to_computed_value_without_context)
        .collect::<Result<Vec<_>, _>>()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn css_filter_parser_requires_one_complete_value_list() {
        let parse =
            |s| crate::device::with_initial_css_context(|c| parse_css_filter_list(s, Some(c)));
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
        assert_eq!(list.len(), 4);
        assert!(matches!(list[0], Filter::Blur(l) if l.px() == 32.0));
        assert!(matches!(list[1], Filter::Opacity(a) if (a.0 - 0.6).abs() < 0.001));
        assert!(matches!(list[2], Filter::Contrast(a) if a.0 == 2.0));
        assert!(matches!(list[3], Filter::DropShadow(_)));
        assert!(parse("none").unwrap().is_empty());
        assert_eq!(
            parse_css_filter_list("blur(4px) brightness(50%)", None)
                .unwrap()
                .len(),
            2
        );
        assert!(parse_css_filter_list("blur(1em)", None).is_none());
    }
}
