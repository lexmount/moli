use selectors::parser::{ParseRelative, Selector, SelectorList};
use style::{
    selector_parser::{SelectorImpl, SelectorParser},
    stylesheets::{Namespaces, Origin, UrlExtraData},
};
use url::Url;

use crate::{
    SelectorError,
    cssom_selector::{
        dom_api_selector_list_has_only_known_pseudo_elements,
        selector_list_has_invalid_terminal_pseudo_element_chain,
    },
    dom::native::DomHost,
};

type DomApiSelectorList = SelectorList<SelectorImpl>;

pub(crate) enum ParsedDomApiSelectorList {
    EmptyKnownPseudoElement,
    Parsed(DomApiSelectorList),
}

pub(super) fn parse_dom_api_selector_list(
    host: &DomHost,
    selector: &str,
) -> Result<ParsedDomApiSelectorList, SelectorError> {
    let url = host
        .document_url()
        .cloned()
        .unwrap_or_else(|| Url::parse("about:blank").expect("about:blank is valid"));
    parse_dom_api_selector_list_for_url(selector, url)
}

pub(crate) fn parse_dom_api_selector_list_for_url(
    selector: &str,
    url: Url,
) -> Result<ParsedDomApiSelectorList, SelectorError> {
    if selector_list_has_invalid_terminal_pseudo_element_chain(selector) {
        return Err(SelectorError::syntax(
            "terminal pseudo-elements cannot be chained",
        ));
    }
    if dom_api_selector_list_has_only_known_pseudo_elements(selector) {
        return Ok(ParsedDomApiSelectorList::EmptyKnownPseudoElement);
    }

    // Validate the whole selector list before excluding pseudo-element branches.
    let parsed = parse_dom_api_selector_list_text_for_url(selector, url)?;
    let targets_pseudo =
        |s: &Selector<SelectorImpl>| s.has_pseudo_element() || s.is_part() || s.is_slotted();
    if !parsed.slice().iter().any(targets_pseudo) {
        return Ok(ParsedDomApiSelectorList::Parsed(parsed));
    }

    let elements: Vec<_> = parsed
        .slice()
        .iter()
        .filter(|s| !targets_pseudo(s))
        .cloned()
        .collect();
    if elements.is_empty() {
        return Ok(ParsedDomApiSelectorList::EmptyKnownPseudoElement);
    }
    Ok(ParsedDomApiSelectorList::Parsed(
        DomApiSelectorList::from_iter(elements.into_iter()),
    ))
}

fn parse_dom_api_selector_list_text_for_url(
    selector: &str,
    url: Url,
) -> Result<DomApiSelectorList, SelectorError> {
    let url_data = UrlExtraData::from(url);
    let namespaces = Namespaces::default();
    let parser = SelectorParser {
        stylesheet_origin: Origin::Author,
        namespaces: &namespaces,
        url_data: &url_data,
        for_supports_rule: false,
    };
    DomApiSelectorList::parse(
        &parser,
        &mut cssparser::Parser::new(selector),
        ParseRelative::No,
    )
    .map_err(|error| SelectorError::syntax(format!("{error:?}")))
}
