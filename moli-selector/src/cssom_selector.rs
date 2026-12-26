use cssparser::{Parser, Token};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GetComputedStylePseudoElement {
    OriginatingElement,
    EmptyStyle,
    PseudoElement(String),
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
            is_known_terminal_pseudo_element_name(&name).then_some(KnownPseudoElementKind::Terminal)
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

fn is_known_terminal_pseudo_element_name(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "after"
            | "backdrop"
            | "before"
            | "checkmark"
            | "cue"
            | "file-selector-button"
            | "first-letter"
            | "first-line"
            | "grammar-error"
            | "marker"
            | "picker-icon"
            | "placeholder"
            | "selection"
            | "spelling-error"
            | "target-text"
            | "view-transition"
    )
}

pub fn get_computed_style_pseudo_element(value: &str) -> GetComputedStylePseudoElement {
    let trimmed = value.trim_start();
    if !trimmed.starts_with(':') {
        return GetComputedStylePseudoElement::OriginatingElement;
    }
    let (double_colon, rest) = if let Some(rest) = trimmed.strip_prefix("::") {
        (true, rest)
    } else {
        (false, &trimmed[1..])
    };
    match parse_get_computed_style_pseudo_component(rest, double_colon) {
        Some(pseudo) => GetComputedStylePseudoElement::PseudoElement(pseudo),
        None => GetComputedStylePseudoElement::EmptyStyle,
    }
}

fn parse_get_computed_style_pseudo_component(value: &str, allow_modern: bool) -> Option<String> {
    let input = value;
    let mut parser = Parser::new(input);
    let token = parser
        .next_including_whitespace_and_comments()
        .ok()?
        .clone();
    let pseudo = match token {
        Token::Ident(name) => {
            let name = name.to_ascii_lowercase();
            if matches!(
                name.as_str(),
                "before" | "after" | "first-line" | "first-letter"
            ) || (allow_modern
                && (name == "details-content" || is_known_terminal_pseudo_element_name(&name)))
            {
                name
            } else {
                return None;
            }
        }
        Token::Function(name) if allow_modern => {
            let name = name.to_ascii_lowercase();
            let argument = parser
                .parse_nested_block(|nested| {
                    parse_functional_pseudo_element_argument(&name, nested)
                })
                .ok()?;
            format!("{name}({argument})")
        }
        _ => return None,
    };
    parser
        .next_including_whitespace_and_comments()
        .is_err()
        .then_some(pseudo)
}

fn parse_functional_pseudo_element_argument<'i>(
    name: &str,
    parser: &mut Parser<'i>,
) -> Result<String, cssparser::ParseError<()>> {
    let argument = match name {
        "highlight"
        | "view-transition-image-pair"
        | "view-transition-group"
        | "view-transition-old"
        | "view-transition-new" => {
            let ident = parser
                .expect_ident_cloned()
                .map_err(cssparser::ParseError::from)?;
            let ident = ident.to_string();
            if ident == "*" {
                return Err(cssparser::ParseError::custom(()));
            }
            ident
        }
        "picker" => {
            let ident = parser
                .expect_ident_cloned()
                .map_err(cssparser::ParseError::from)?;
            if !ident.eq_ignore_ascii_case("select") {
                return Err(cssparser::ParseError::custom(()));
            }
            "select".to_owned()
        }
        _ => return Err(cssparser::ParseError::custom(())),
    };
    if parser.is_exhausted() {
        Ok(argument)
    } else {
        Err(cssparser::ParseError::custom(()))
    }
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
            GetComputedStylePseudoElement::PseudoElement("before".to_owned())
        );
        assert_eq!(
            get_computed_style_pseudo_element(":checkmark"),
            GetComputedStylePseudoElement::EmptyStyle
        );
        assert_eq!(
            get_computed_style_pseudo_element("::checkmark"),
            GetComputedStylePseudoElement::PseudoElement("checkmark".to_owned())
        );
        assert_eq!(
            get_computed_style_pseudo_element("::highlight( n\\61me )"),
            GetComputedStylePseudoElement::PseudoElement("highlight(name)".to_owned())
        );
        assert_eq!(
            get_computed_style_pseudo_element("::picker(select)"),
            GetComputedStylePseudoElement::PseudoElement("picker(select)".to_owned())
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
