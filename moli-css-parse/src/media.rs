//! Native Stylo media-query parsing and evaluation, shared by DOM and renderer users.

use crate::device::create_device;
use cssparser::Parser;
use euclid::{Scale, Size2D};
use style::{
    context::QuirksMode,
    device::Device,
    media_queries::MediaList,
    parser::ParserContext,
    stylesheets::{CssRuleType, Origin, UrlExtraData},
    values::specified::source_size_list::SourceSizeList,
};
use style_traits::{ParsingMode, ToCss};

pub fn parse_media_query_list(media_text: &str) -> MediaList {
    parse_media_query_list_with_context(
        media_text,
        &url::Url::parse("about:blank").expect("static URL"),
        QuirksMode::NoQuirks,
    )
}

pub fn parse_media_query_list_with_context(
    media_text: &str,
    base_url: &url::Url,
    quirks_mode: QuirksMode,
) -> MediaList {
    with_stylo_media_context(base_url, quirks_mode, |context| {
        MediaList::parse(context, &mut Parser::new(media_text))
    })
}

pub fn evaluate_media_query_list(
    media_text: &str,
    device: &Device,
    base_url: &url::Url,
    quirks_mode: QuirksMode,
) -> bool {
    let media_list = parse_media_query_list_with_context(media_text, base_url, quirks_mode);
    let mut custom_media = style::stylesheets::CustomMediaEvaluator::none();
    media_list.evaluate(device, quirks_mode, &mut custom_media)
}

/// The HTML auto component and its CSS fallback. Whether auto is eligible
/// depends on the image, and both the layout and the media can change.
pub struct ParsedSourceSizes {
    pub leading_auto: bool,
    pub list: SourceSizeList,
}

pub fn parse_source_size_list(sizes: &str, quirks_mode: QuirksMode) -> ParsedSourceSizes {
    with_stylo_media_context(
        &url::Url::parse("about:blank").expect("static URL"),
        quirks_mode,
        |context| {
            let mut input = Parser::new(sizes);
            let leading_auto = input
                .try_parse(|input| {
                    input.expect_ident_matching("auto")?;
                    if input.is_exhausted() {
                        Ok(())
                    } else {
                        input.expect_comma()
                    }
                })
                .is_ok();
            ParsedSourceSizes {
                leading_auto,
                list: SourceSizeList::parse(context, &mut input),
            }
        },
    )
}

/// Evaluates an un-emulated screen environment with explicit viewport and
/// screen sizes. Live embedders can supply preferences through their Device.
pub fn screen_media_query_matches(
    media_text: &str,
    quirks_mode: bool,
    viewport: (f32, f32),
    screen: (f32, f32),
    pixel_ratio: f32,
) -> bool {
    if media_text.is_empty() {
        return true;
    }
    let quirks_mode = if quirks_mode {
        QuirksMode::Quirks
    } else {
        QuirksMode::NoQuirks
    };
    let device = create_device(
        style::media_queries::MediaType::screen(),
        quirks_mode,
        Size2D::new(viewport.0, viewport.1),
        Size2D::new(screen.0 * pixel_ratio, screen.1 * pixel_ratio),
        Scale::new(pixel_ratio),
        style::queries::values::PrefersColorScheme::Light,
        Default::default(),
    );
    evaluate_media_query_list(
        media_text,
        &device,
        &url::Url::parse("about:blank").expect("static URL"),
        quirks_mode,
    )
}

/// CSSOM compares the serialization of individual queries. Preserve the
/// original parsed values and order, including duplicates from mediaText.
pub fn append_media_query_list_medium(list: &mut MediaList, mut medium: MediaList) -> bool {
    if medium.media_queries.len() != 1 {
        return false;
    }
    let query = medium.media_queries.pop().unwrap();
    let serialized = query.to_css_string();
    if list
        .media_queries
        .iter()
        .any(|existing| existing.to_css_string() == serialized)
    {
        return false;
    }
    list.media_queries.push(query);
    true
}

#[derive(Debug, PartialEq, Eq)]
pub struct MediaQueryNotFound;

pub fn delete_media_query_list_medium(
    list: &mut MediaList,
    medium: MediaList,
) -> Result<bool, MediaQueryNotFound> {
    let [query] = medium.media_queries.as_slice() else {
        return Ok(false);
    };
    let serialized = query.to_css_string();
    let original_len = list.media_queries.len();
    list.media_queries
        .retain(|existing| existing.to_css_string() != serialized);
    if list.media_queries.len() == original_len {
        return Err(MediaQueryNotFound);
    }
    Ok(true)
}

fn with_stylo_media_context<R>(
    base_url: &url::Url,
    quirks_mode: QuirksMode,
    f: impl FnOnce(&mut ParserContext) -> R,
) -> R {
    let url_data = UrlExtraData::from(base_url.clone());
    let mut context = ParserContext::new(
        Origin::Author,
        &url_data,
        Some(CssRuleType::Media),
        ParsingMode::DEFAULT,
        quirks_mode,
        Default::default(),
        None,
        None,
        Default::default(),
    );
    f(&mut context)
}

#[cfg(test)]
mod tests {
    use super::*;
    use parse_media_query_list as parse;

    #[test]
    fn append_medium_requires_one_query_and_preserves_duplicate_order() {
        let mut list = parse("screen, print");
        for input in ["screen, print", "screen", "", "PRINT"] {
            assert!(!append_media_query_list_medium(&mut list, parse(input)));
        }
        assert!(append_media_query_list_medium(&mut list, parse("speech")));
        assert!(append_media_query_list_medium(
            &mut list,
            parse("screen and")
        ));
        assert_eq!(list.to_css_string(), "screen, print, speech, not all");
    }

    #[test]
    fn delete_medium_distinguishes_an_unparsed_query_from_a_missing_query() {
        let mut list = parse("(min-width: 10px), print, (min-width: 10px)");
        for input in ["", "screen, print"] {
            assert_eq!(
                delete_media_query_list_medium(&mut list, parse(input)),
                Ok(false)
            );
        }
        assert_eq!(
            delete_media_query_list_medium(&mut list, parse("speech")),
            Err(MediaQueryNotFound)
        );
        assert_eq!(
            delete_media_query_list_medium(&mut list, parse("(min-width:10px)")),
            Ok(true)
        );
        assert_eq!(list.to_css_string(), "print");
    }

    #[test]
    fn media_queries_keep_document_viewport_screen_and_resolution_separate() {
        let matches =
            |media| screen_media_query_matches(media, false, (320.0, 200.0), (1920.0, 1080.0), 2.0);
        for media in [
            "",
            "/* empty */",
            "screen, print",
            "only screen",
            "not print",
            "(width: 320px) and (height: 200px)",
            "(device-width: 1920px) and (device-height: 1080px)",
            "screen and (color) and (resolution: 2dppx)",
            r"\73 creen,print",
        ] {
            assert!(matches(media), "media={media:?}");
        }
        for media in [
            "print",
            "(min-width: 768px)",
            "not screen",
            r#""print,screen""#,
        ] {
            assert!(!matches(media), "media={media:?}");
        }
    }
}
