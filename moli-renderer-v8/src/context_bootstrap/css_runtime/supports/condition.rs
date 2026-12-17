use cssparser::Parser;
use style::{
    moli_declaration_block::with_detached_style_context,
    stylesheets::supports_rule::parse_condition_or_declaration,
};

#[cfg(test)]
pub(super) fn css_supports_condition_text(input: &str) -> bool {
    css_supports_condition_text_in_document(input, || None)
}

pub(super) fn css_supports_condition_text_in_document(
    input: &str,
    owner: impl FnOnce() -> Option<(*mut super::PageScriptHost, super::DomHandle)>,
) -> bool {
    crate::style_engine::ensure_stylo_browser_compat_prefs();
    let Ok(condition) = Parser::new(input).parse_entirely(parse_condition_or_declaration) else {
        return false;
    };
    super::with_supports_lookup(condition.references_name(), owner, |lookup| {
        with_detached_style_context(|context| condition.eval_with_names(context, &lookup))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn css_supports_font_function_names_are_ascii_case_insensitive() {
        for function in [
            "font-format",
            "FONT-FORMAT",
            "Font-Format",
            "font-fo\\72 mat",
        ] {
            assert!(css_supports_condition_text(&format!(
                "{function}(opentype)"
            )));
            assert!(!css_supports_condition_text(&format!(
                "{function}(unknown)"
            )));
            assert!(!css_supports_condition_text(&format!(
                "{function}('opentype')"
            )));
        }
        for function in ["font-tech", "FONT-TECH", "Font-Tech", "font-te\\63 h"] {
            assert!(css_supports_condition_text(&format!(
                "{function}(variations)"
            )));
            assert!(!css_supports_condition_text(&format!(
                "{function}(unknown)"
            )));
            assert!(!css_supports_condition_text(&format!(
                "{function}(variations, palettes)"
            )));
        }
        assert!(css_supports_condition_text(
            "FONT-FORMAT(opentype) and FONT-TECH(variations)"
        ));
        assert!(css_supports_condition_text("not FONT-FORMAT(unknown)"));
    }

    #[test]
    fn css_supports_selector_condition_uses_selector_parser() {
        assert!(css_supports_condition_text(
            "selector(::part(mypart):hover)"
        ));
        assert!(css_supports_condition_text(
            "selector(::part(mypart):lang(en))"
        ));
        assert!(css_supports_condition_text(
            "selector(::part(mypart):dir(ltr))"
        ));
        assert!(css_supports_condition_text(
            "selector(::part(mypart):is(:hover))"
        ));
        assert!(css_supports_condition_text(
            "selector(div:is(.primary, .secondary))"
        ));
        assert!(!css_supports_condition_text(
            "selector(::part(mypart):is(:first-child))"
        ));
        assert!(!css_supports_condition_text(
            "selector(::part(mypart):where(:first-child))"
        ));
        assert!(!css_supports_condition_text("selector()"));
        assert!(!css_supports_condition_text("selector(div, div)"));
    }

    #[test]
    fn css_supports_font_feature_conditions_use_known_single_idents() {
        assert!(css_supports_condition_text("font-format(opentype)"));
        assert!(css_supports_condition_text("font-format(TrueType)"));
        assert!(css_supports_condition_text("font-tech(features-opentype)"));
        assert!(css_supports_condition_text("font-tech(color-COLRv0)"));
        assert!(css_supports_condition_text(
            "(display: block) and font-tech(features-opentype)"
        ));
        assert!(!css_supports_condition_text("font-format(xyzzy)"));
        assert!(!css_supports_condition_text(
            "font-format(opentype, truetype)"
        ));
        assert!(!css_supports_condition_text("font-format('opentype')"));
        assert!(!css_supports_condition_text("font-tech(feature-opentype)"));
        assert!(!css_supports_condition_text(
            "font-tech(features-opentype color-COLRv1)"
        ));
        assert!(!css_supports_condition_text(
            "font-tech(features-opentype, color-COLRv0)"
        ));
        assert!(!css_supports_condition_text(
            "font-tech('features-opentype')"
        ));
    }

    #[test]
    fn css_supports_at_rule_function_names_are_ascii_case_insensitive() {
        for function in ["at-rule", "AT-RULE", "At-Rule", "at-\\72 ule"] {
            assert!(css_supports_condition_text(&format!(
                "{function}(@SUPPORTS)"
            )));
            assert!(!css_supports_condition_text(&format!(
                "{function}(@unknown)"
            )));
            assert!(!css_supports_condition_text(&format!(
                "{function}('@supports')"
            )));
        }
        assert!(css_supports_condition_text(
            "AT-RULE(@media) and (color: red)"
        ));
        assert!(css_supports_condition_text("not AT-RULE(@unknown)"));
    }

    #[test]
    fn css_supports_at_rule_uses_decoded_keywords_in_conditions() {
        assert!(css_supports_condition_text(
            r"at-rule(@\53 WASH) and (at-rule(@\6d edia) or at-rule(@unknown))"
        ));
        assert!(!css_supports_condition_text(
            r"at-rule(@\53 WASH extra) or at-rule(@unknown)"
        ));
        assert!(!css_supports_condition_text("at-rule(@media) trailing"));
    }

    #[test]
    fn css_supports_at_rule_condition_uses_known_single_at_keywords() {
        assert!(css_supports_condition_text("at-rule(@supports)"));
        assert!(css_supports_condition_text("at-rule( @media )"));
        assert!(css_supports_condition_text("at-rule(@counter-style)"));
        assert!(css_supports_condition_text("at-rule(@import)"));
        assert!(css_supports_condition_text("at-rule(@swash)"));
        assert!(css_supports_condition_text("at-rule(@starting-style)"));
        assert!(css_supports_condition_text(
            "at-rule(@media) and (display: block)"
        ));
        assert!(!css_supports_condition_text("not at-rule(@media)"));
        assert!(!css_supports_condition_text("at-rule(@doesnotexist)"));
        assert!(!css_supports_condition_text("at-rule(@charset)"));
        assert!(!css_supports_condition_text(
            "at-rule(@counter-style; system: fixed)"
        ));
        assert!(!css_supports_condition_text("at-rule(supports)"));
    }

    #[test]
    fn css_supports_condition_matches_import_condition_edges() {
        assert!(css_supports_condition_text("display: block !important"));
        assert!(!css_supports_condition_text("supports(display:block)"));
        assert!(!css_supports_condition_text("foo:bar"));
        assert!(css_supports_condition_text("(--be: to be)"));
        assert!(!css_supports_condition_text("not (--be: to be)"));
        assert!(!css_supports_condition_text("future-extension(4)"));
        assert!(!css_supports_condition_text(
            "(color: blue) and future-extension(4)"
        ));
        assert!(!css_supports_condition_text("()"));
        assert!(!css_supports_condition_text("(())"));
        assert!(!css_supports_condition_text("((test))"));
        assert!(!css_supports_condition_text("(test)"));
        assert!(css_supports_condition_text("(display:block) or (foo:bar)"));
    }
}
