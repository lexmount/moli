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

pub(crate) fn dom_api_selector_list_uses_defined_pseudo_class(selector_text: &str) -> bool {
    let input = selector_text;
    let mut parser = Parser::new(input);
    selector_tokens_use_pseudo_class(&mut parser, "defined")
}

fn selector_tokens_use_pseudo_class(parser: &mut Parser<'_>, pseudo_class_name: &str) -> bool {
    let mut previous_was_colon = false;
    while let Ok(token) = parser.next_including_whitespace_and_comments().cloned() {
        match token {
            Token::Colon => {
                if previous_was_colon {
                    previous_was_colon = false;
                    continue;
                }
                previous_was_colon = true;
            }
            Token::Ident(name)
                if previous_was_colon && name.eq_ignore_ascii_case(pseudo_class_name) =>
            {
                return true;
            }
            Token::Function(_) | Token::ParenthesisBlock | Token::CurlyBracketBlock => {
                previous_was_colon = false;
                if parser
                    .parse_nested_block(|parser| {
                        selector_tokens_use_pseudo_class(parser, pseudo_class_name)
                            .then_some(())
                            .ok_or_else(|| cssparser::ParseError::<()>::custom(()))
                    })
                    .is_ok()
                {
                    return true;
                }
            }
            Token::SquareBracketBlock => {
                previous_was_colon = false;
                if consume_nested_component_value(parser, &token).is_err() {
                    return false;
                }
            }
            _ => {
                previous_was_colon = false;
            }
        }
    }
    false
}

pub(crate) fn dom_api_selector_list_has_only_known_pseudo_elements(selector_text: &str) -> bool {
    let input = selector_text;
    let mut parser = Parser::new(input);
    let mut saw_any_selector = false;
    let mut current_has_tokens = false;
    let mut current_ends_with_known_pseudo_element = false;

    while !parser.is_exhausted() {
        let Ok(token) = parser.next_including_whitespace_and_comments().cloned() else {
            return false;
        };
        match token {
            Token::WhiteSpace(_) | Token::Comment(_) => {}
            Token::Comma => {
                if !current_has_tokens || !current_ends_with_known_pseudo_element {
                    return false;
                }
                saw_any_selector = true;
                current_has_tokens = false;
                current_ends_with_known_pseudo_element = false;
            }
            Token::Colon => {
                current_has_tokens = true;
                current_ends_with_known_pseudo_element =
                    parse_known_pseudo_element_after_colon(&mut parser).is_some();
            }
            token => {
                if token.is_parse_error()
                    || matches!(
                        token,
                        Token::Delim('#')
                            | Token::Hash(_)
                            | Token::Number { .. }
                            | Token::Percentage { .. }
                            | Token::Dimension { .. }
                    )
                {
                    return false;
                }
                current_has_tokens = true;
                current_ends_with_known_pseudo_element = false;
                if matches!(
                    token,
                    Token::Function(_)
                        | Token::ParenthesisBlock
                        | Token::SquareBracketBlock
                        | Token::CurlyBracketBlock
                ) && consume_nested_component_value(&mut parser, &token).is_err()
                {
                    return false;
                }
            }
        }
    }

    (saw_any_selector || current_has_tokens) && current_ends_with_known_pseudo_element
}

pub fn selector_list_has_invalid_terminal_pseudo_element_chain(selector_text: &str) -> bool {
    let input = selector_text;
    let mut parser = Parser::new(input);
    let mut selector_has_terminal_pseudo_element = false;

    while !parser.is_exhausted() {
        let Ok(token) = parser.next_including_whitespace_and_comments().cloned() else {
            return false;
        };
        match token {
            Token::WhiteSpace(_) | Token::Comment(_) => {}
            Token::Comma => {
                selector_has_terminal_pseudo_element = false;
            }
            Token::Colon => {
                if let Some(kind) = parse_known_pseudo_element_after_colon(&mut parser) {
                    if selector_has_terminal_pseudo_element {
                        return true;
                    }
                    selector_has_terminal_pseudo_element = kind == KnownPseudoElementKind::Terminal;
                }
            }
            token => {
                if token.is_parse_error() {
                    return false;
                }
                if matches!(
                    token,
                    Token::Function(_)
                        | Token::ParenthesisBlock
                        | Token::SquareBracketBlock
                        | Token::CurlyBracketBlock
                ) && consume_nested_component_value(&mut parser, &token).is_err()
                {
                    return false;
                }
            }
        }
    }

    false
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum KnownPseudoElementKind {
    Terminal,
    Chainable,
}

fn parse_known_pseudo_element_after_colon(
    parser: &mut Parser<'_>,
) -> Option<KnownPseudoElementKind> {
    let state = parser.state();
    if !matches!(
        parser
            .next_including_whitespace_and_comments()
            .cloned()
            .ok()?,
        Token::Colon
    ) {
        parser.reset(&state);
    }
    let Ok(token) = parser.next_including_whitespace_and_comments().cloned() else {
        return None;
    };
    match token {
        Token::Ident(name) => {
            is_known_terminal_pseudo_element_name(name).then_some(KnownPseudoElementKind::Terminal)
        }
        Token::Function(name) => {
            let kind = match name.to_ascii_lowercase().as_str() {
                "cue" | "highlight" => KnownPseudoElementKind::Terminal,
                "part" | "slotted" => KnownPseudoElementKind::Chainable,
                _ => return None,
            };
            let _ = consume_nested_component_value(parser, &Token::Function(name));
            Some(kind)
        }
        _ => None,
    }
}

fn is_known_terminal_pseudo_element_name(name: CowRcStr<'_>) -> bool {
    name.eq_ignore_ascii_case("cue")
        || name.eq_ignore_ascii_case("target-text")
        || simple_pseudo_element(name)
            .is_some_and(|pseudo| !matches!(pseudo, PseudoElement::DetailsContent))
}

fn pseudo_parser() -> SelectorParser<'static> {
    // Standalone pseudo-elements have neither a stylesheet base URL nor namespaces.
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
    match pseudo_parser().parse_pseudo_element(name).ok()? {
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
    match parse_pseudo_element_selector(trimmed) {
        Some(pseudo) => GetComputedStylePseudoElement::PseudoElement(pseudo),
        None => GetComputedStylePseudoElement::EmptyStyle,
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
                pseudo_parser().parse_functional_pseudo_element(name, nested)
            })
            .ok()?,
        _ => return None,
    };
    parser
        .next_including_whitespace_and_comments()
        .is_err()
        .then_some(pseudo)
}

fn consume_nested_component_value<'i>(
    input: &mut Parser<'i>,
    token: &Token<'i>,
) -> Result<(), cssparser::ParseError<()>> {
    if matches!(
        token,
        Token::Function(_)
            | Token::ParenthesisBlock
            | Token::SquareBracketBlock
            | Token::CurlyBracketBlock
    ) {
        input.parse_nested_block(consume_component_values)?;
    }
    Ok(())
}

fn consume_component_values<'i>(input: &mut Parser<'i>) -> Result<(), cssparser::ParseError<()>> {
    while !input.is_exhausted() {
        let token = input
            .next_including_whitespace_and_comments()
            .map_err(cssparser::ParseError::from)?
            .clone();
        if token.is_parse_error() {
            return Err(cssparser::BasicParseError::unexpected_token().into());
        }
        consume_nested_component_value(input, &token)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
        for invalid in [
            ":highlight(name)",
            "::highlight(x y)",
            "::highlight(*)",
            "::view-transition-new(*)",
            "::before ",
            "::target-text",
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

    #[test]
    fn detects_known_terminal_pseudo_element_selectors_with_css_tokens() {
        assert!(dom_api_selector_list_has_only_known_pseudo_elements(
            "#target::before"
        ));
        assert!(dom_api_selector_list_has_only_known_pseudo_elements(
            "#target:first-line, #other::after"
        ));
        assert!(dom_api_selector_list_has_only_known_pseudo_elements(
            "#target::placeholder"
        ));
        assert!(dom_api_selector_list_has_only_known_pseudo_elements(
            "#target::selection, #other::marker"
        ));
        assert!(dom_api_selector_list_has_only_known_pseudo_elements(
            "#file::file-selector-button"
        ));
        assert!(!dom_api_selector_list_has_only_known_pseudo_elements(
            "#target::example"
        ));
        assert!(!dom_api_selector_list_has_only_known_pseudo_elements(
            "#target::before, .real"
        ));
        assert!(dom_api_selector_list_has_only_known_pseudo_elements(
            "::slotted(foo)"
        ));
        assert!(dom_api_selector_list_has_only_known_pseudo_elements(
            "::slotted(foo"
        ));
        assert!(dom_api_selector_list_has_only_known_pseudo_elements(
            "#target::part(label)"
        ));
        assert!(dom_api_selector_list_has_only_known_pseudo_elements(
            "#target::highlight(foo)"
        ));
    }

    #[test]
    fn detects_invalid_terminal_pseudo_element_chains() {
        assert!(selector_list_has_invalid_terminal_pseudo_element_chain(
            "::before::highlight(foo)"
        ));
        assert!(selector_list_has_invalid_terminal_pseudo_element_chain(
            "::highlight(foo)::after"
        ));
        assert!(selector_list_has_invalid_terminal_pseudo_element_chain(
            "::highlight(foo)::part(label)"
        ));
        assert!(!selector_list_has_invalid_terminal_pseudo_element_chain(
            "::part(label)::highlight(foo)"
        ));
        assert!(!selector_list_has_invalid_terminal_pseudo_element_chain(
            "#target::highlight(foo), #other::after"
        ));
    }

    #[test]
    fn detects_defined_pseudo_class_with_css_tokens() {
        assert!(dom_api_selector_list_uses_defined_pseudo_class(":defined"));
        assert!(dom_api_selector_list_uses_defined_pseudo_class(
            "wpt-defined-case:Defined"
        ));
        assert!(dom_api_selector_list_uses_defined_pseudo_class(
            ":is(:DEFINED)"
        ));
        assert!(dom_api_selector_list_uses_defined_pseudo_class(
            r#":\64 efined"#
        ));
        assert!(!dom_api_selector_list_uses_defined_pseudo_class(".defined"));
        assert!(!dom_api_selector_list_uses_defined_pseudo_class(
            "[data-x=':defined']"
        ));
        assert!(!dom_api_selector_list_uses_defined_pseudo_class(
            "div:definedish"
        ));
        assert!(!dom_api_selector_list_uses_defined_pseudo_class(
            "div::defined"
        ));
    }
}
