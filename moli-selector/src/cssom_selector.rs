use cssparser::{CowRcStr, Parser, Token};
use selectors::parser::{Parser as _, is_css2_pseudo_element};
use std::sync::LazyLock;
use style::{
    selector_parser::{PseudoElement, SelectorParser},
    stylesheets::{Namespaces, Origin, UrlExtraData},
};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum GetComputedStylePseudoElement {
    OriginatingElement,
    EmptyStyle,
    PseudoElement(PseudoElement),
}

pub(crate) fn standalone_selector_parser() -> SelectorParser<'static> {
    // DOM queries and CSSOM pseudo-elements are author selectors without a
    // stylesheet namespace map. URL-dependent states such as :target are
    // resolved by the matching element, not the Servo selector parser.
    static URL: LazyLock<UrlExtraData> = LazyLock::new(|| {
        UrlExtraData::from(url::Url::parse("about:blank").expect("about:blank is valid"))
    });
    static NAMESPACES: LazyLock<Namespaces> = LazyLock::new(Namespaces::default);
    SelectorParser {
        stylesheet_origin: Origin::Author,
        namespaces: &NAMESPACES,
        url_data: &URL,
        for_supports_rule: false,
    }
}

fn simple_pseudo_element(name: CowRcStr<'_>) -> Option<PseudoElement> {
    match standalone_selector_parser()
        .parse_pseudo_element(name)
        .ok()?
    {
        // These Stylo control parts aren't exposed through Moli's CSSOM.
        PseudoElement::ColorSwatch
        | PseudoElement::SliderFill
        | PseudoElement::SliderThumb
        | PseudoElement::SliderTrack
        | PseudoElement::MozProgressBar => None,
        pseudo => Some(pseudo),
    }
}

pub fn get_computed_style_pseudo_element(value: &str) -> GetComputedStylePseudoElement {
    let trimmed = value.trim_start();
    if !trimmed.starts_with(':') {
        return GetComputedStylePseudoElement::OriginatingElement;
    }
    // Stylo preserves unknown ::-webkit- names to keep selector lists valid.
    // They have no computed style to expose through CSSOM.
    match parse_pseudo_element_selector(trimmed) {
        Some(pseudo) if !pseudo.is_unknown_webkit_pseudo_element() => {
            GetComputedStylePseudoElement::PseudoElement(pseudo)
        }
        _ => GetComputedStylePseudoElement::EmptyStyle,
    }
}

/// Parse a single CSSOM pseudo-element selector, including its leading colon(s).
pub fn parse_pseudo_element_selector(value: &str) -> Option<PseudoElement> {
    let rest = value.strip_prefix(':')?;
    let modern = rest.strip_prefix(':');
    let mut parser = Parser::new(modern.unwrap_or(rest));
    let token = parser
        .next_including_whitespace_and_comments()
        .ok()?
        .clone();
    let pseudo = match token {
        Token::Ident(name) if modern.is_some() || is_css2_pseudo_element(&name) => {
            simple_pseudo_element(name)?
        }
        Token::Function(name) if modern.is_some() => parser
            .parse_nested_block(|nested| {
                standalone_selector_parser().parse_functional_pseudo_element(name, nested)
            })
            .ok()?,
        _ => return None,
    };
    parser
        .next_including_whitespace_and_comments()
        .is_err()
        .then_some(pseudo)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_webkit_pseudos_parse_but_have_no_computed_style() {
        for name in [
            "::-webkit-file-upload-button",
            "::-WeBkIt-unknown",
            r"::-\77 ebkit-unknown",
        ] {
            assert!(
                parse_pseudo_element_selector(name)
                    .unwrap()
                    .is_unknown_webkit_pseudo_element()
            );
            assert_eq!(
                get_computed_style_pseudo_element(name),
                GetComputedStylePseudoElement::EmptyStyle,
                "{name}"
            );
        }
        assert_eq!(
            get_computed_style_pseudo_element("::file-selector-button"),
            GetComputedStylePseudoElement::PseudoElement(PseudoElement::FileSelectorButton)
        );
    }

    #[test]
    fn parses_get_computed_style_pseudo_element_argument() {
        assert_eq!(
            get_computed_style_pseudo_element("before"),
            GetComputedStylePseudoElement::OriginatingElement
        );
        assert_eq!(
            get_computed_style_pseudo_element("file-selector-button"),
            GetComputedStylePseudoElement::OriginatingElement
        );
        assert_eq!(
            get_computed_style_pseudo_element(":before"),
            GetComputedStylePseudoElement::PseudoElement(PseudoElement::Before)
        );
        assert_eq!(
            get_computed_style_pseudo_element(":checkmark"),
            GetComputedStylePseudoElement::EmptyStyle
        );
        assert_eq!(
            get_computed_style_pseudo_element("::checkmark"),
            GetComputedStylePseudoElement::PseudoElement(PseudoElement::Checkmark)
        );
        assert_eq!(
            get_computed_style_pseudo_element("::highlight( n\\61me )"),
            GetComputedStylePseudoElement::PseudoElement(PseudoElement::Highlight("name".into()))
        );
        assert_eq!(
            get_computed_style_pseudo_element("::picker(select)"),
            GetComputedStylePseudoElement::PseudoElement(PseudoElement::Picker)
        );
        assert_eq!(
            get_computed_style_pseudo_element("::picker(div)"),
            GetComputedStylePseudoElement::EmptyStyle
        );
        assert_eq!(
            get_computed_style_pseudo_element("::before(test)"),
            GetComputedStylePseudoElement::EmptyStyle
        );
    }

    #[test]
    fn functional_pseudo_elements_decode_one_case_sensitive_identifier() {
        assert_eq!(
            get_computed_style_pseudo_element(r"::VIEW-TRANSITION-GROUP( Ab\29 c )"),
            GetComputedStylePseudoElement::PseudoElement(PseudoElement::ViewTransitionGroup(
                "Ab)c".into()
            ))
        );
        assert_eq!(
            get_computed_style_pseudo_element(r"::highlight(\2a)"),
            GetComputedStylePseudoElement::PseudoElement(PseudoElement::Highlight("*".into()))
        );
        for (name, pseudo) in [
            ("::target-text", PseudoElement::TargetText),
            ("::search-text", PseudoElement::SearchText),
        ] {
            assert_eq!(
                get_computed_style_pseudo_element(name),
                GetComputedStylePseudoElement::PseudoElement(pseudo)
            );
        }
        for invalid in [
            ":highlight(name)",
            "::highlight(x y)",
            "::highlight(*)",
            "::view-transition-new(*)",
            "::before ",
            "::cue",
            "::slider-thumb",
        ] {
            assert_eq!(
                get_computed_style_pseudo_element(invalid),
                GetComputedStylePseudoElement::EmptyStyle,
                "{invalid}"
            );
        }
    }
}
