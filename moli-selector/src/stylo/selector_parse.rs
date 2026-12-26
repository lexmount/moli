use cssparser::{CowRcStr, Parser};
use selectors::parser::{
    Component, ParseRelative, Parser as SelectorParserTrait, Selector, SelectorList,
    SelectorParseErrorKind,
};
use style::{
    selector_parser::{NonTSPseudoClass, PseudoElement, SelectorImpl, SelectorParser},
    stylesheets::{Namespaces, Origin, UrlExtraData},
};
use style_traits::{ParseError, StyleParseErrorKind};
use url::Url;

use crate::{SelectorError, dom::native::DomHost};

pub(crate) type DomApiSelectorList = SelectorList<SelectorImpl>;

pub(super) fn parse_dom_api_selector_list(
    host: &DomHost,
    selector: &str,
) -> Result<Option<DomApiSelectorList>, SelectorError> {
    let url = host
        .document_url()
        .cloned()
        .unwrap_or_else(|| Url::parse("about:blank").expect("about:blank is valid"));
    parse_dom_api_selector_list_for_url(selector, url)
}

pub(crate) fn parse_dom_api_selector_list_for_url(
    selector: &str,
    url: Url,
) -> Result<Option<DomApiSelectorList>, SelectorError> {
    let url_data = UrlExtraData::from(url);
    let namespaces = Namespaces::default();
    let parser = DomSelectorParser(SelectorParser {
        stylesheet_origin: Origin::Author,
        namespaces: &namespaces,
        url_data: &url_data,
        for_supports_rule: false,
    });

    // Only filter pseudo-element branches after the entire list has been validated.
    let parsed = DomApiSelectorList::parse(&parser, &mut Parser::new(selector), ParseRelative::No)
        .map_err(|error| SelectorError::syntax(format!("{error:?}")))?;
    let targets_pseudo =
        |s: &Selector<SelectorImpl>| s.has_pseudo_element() || s.is_part() || s.is_slotted();
    if !parsed.slice().iter().any(targets_pseudo) {
        return Ok(Some(parsed));
    }
    let elements: Vec<_> = parsed
        .slice()
        .iter()
        .filter(|s| !targets_pseudo(s))
        .cloned()
        .collect();
    Ok((!elements.is_empty()).then(|| DomApiSelectorList::from_iter(elements.into_iter())))
}

/// DOM queries need syntax validation even for pseudo-elements that Servo cannot style.
/// These terminal pseudos share ::selection's parsing restrictions. The enclosing
/// selector is discarded before any matching or caching can observe this representation.
struct DomSelectorParser<'a>(SelectorParser<'a>);

impl<'i> SelectorParserTrait<'i> for DomSelectorParser<'_> {
    type Impl = SelectorImpl;
    type Error = StyleParseErrorKind;

    fn parse_pseudo_element(&self, name: CowRcStr<'i>) -> Result<PseudoElement, ParseError> {
        if name.eq_ignore_ascii_case("cue") || name.eq_ignore_ascii_case("target-text") {
            return Ok(PseudoElement::Selection);
        }
        self.0.parse_pseudo_element(name)
    }

    fn parse_functional_pseudo_element(
        &self,
        name: CowRcStr<'i>,
        input: &mut Parser<'i>,
    ) -> Result<PseudoElement, ParseError> {
        if !name.eq_ignore_ascii_case("cue") {
            return self.0.parse_functional_pseudo_element(name, input);
        }
        let args = DomApiSelectorList::parse_disallow_pseudo(&self.0, input, ParseRelative::No)?;
        if args
            .slice()
            .iter()
            .any(|s| s.iter_raw_match_order().any(Component::is_combinator))
        {
            return Err(ParseError::custom(SelectorParseErrorKind::InvalidState));
        }
        Ok(PseudoElement::Selection)
    }

    fn parse_non_ts_pseudo_class(
        &self,
        name: CowRcStr<'i>,
    ) -> Result<NonTSPseudoClass, ParseError> {
        self.0.parse_non_ts_pseudo_class(name)
    }

    fn parse_non_ts_functional_pseudo_class(
        &self,
        name: CowRcStr<'i>,
        input: &mut Parser<'i>,
        after_part: bool,
    ) -> Result<NonTSPseudoClass, ParseError> {
        self.0
            .parse_non_ts_functional_pseudo_class(name, input, after_part)
    }

    fn parse_is_and_where(&self) -> bool {
        self.0.parse_is_and_where()
    }
    fn parse_has(&self) -> bool {
        self.0.parse_has()
    }
    fn parse_parent_selector(&self) -> bool {
        self.0.parse_parent_selector()
    }
    fn parse_part(&self) -> bool {
        self.0.parse_part()
    }
    fn parse_host(&self) -> bool {
        self.0.parse_host()
    }
    fn parse_slotted(&self) -> bool {
        self.0.parse_slotted()
    }
}
