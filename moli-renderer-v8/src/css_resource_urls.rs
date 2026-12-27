use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use moli_crypto::Sha256Context;
use moli_css_parse::CssFontSource;
use moli_layout::WebFontFace;
use style::stylesheets::UrlExtraData;
use url::Url;

use crate::protocol_types::OptionalResourceFetchMask;
static NEXT_CSS_FONT_FACE: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum StylesheetLoadBlockingResourceKind {
    Image,
    Font,
}

/// Discovered resources. A font declaration may resolve entirely via local().
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum StylesheetLoadBlockingResource {
    Image(Url, StylesheetReferrer),
    Font(StylesheetWebFont),
}

impl StylesheetLoadBlockingResource {
    pub(crate) fn image(request_url: Url, base_url: Option<UrlExtraData>) -> Self {
        Self::Image(request_url, StylesheetReferrer(base_url))
    }

    pub(crate) fn request_url(&self) -> Option<&Url> {
        match self {
            Self::Image(url, _) => Some(url),
            Self::Font(font) => font.sources.iter().find_map(|source| match source {
                CssFontSource::Url(url) => Some(&**url),
                CssFontSource::Local(_) => None,
            }),
        }
    }

    pub(crate) fn web_font(&self) -> Option<&StylesheetWebFont> {
        match self {
            Self::Image(..) => None,
            Self::Font(font) => Some(font),
        }
    }

    pub(crate) fn with_registration_slot(mut self, slot: String) -> Self {
        if let Self::Font(font) = &mut self {
            font.registration_slot = slot;
        }
        self
    }

    pub(crate) fn inherit_registration_slot(&mut self, previous: &Self) {
        if let (Self::Font(font), Self::Font(old)) = (self, previous) {
            font.registration_slot.clone_from(&old.registration_slot);
        }
    }

    /// Records the stylesheet the `@font-face` rule was written in. It is not
    /// part of the resource identity: the same font from two sheets is one
    /// resource, and the first request's referrer wins (as with HTTP caching).
    pub(crate) fn with_stylesheet_url(mut self, url: Url) -> Self {
        if let Self::Font(font) = &mut self {
            font.stylesheet_url = StylesheetReferrer(Some(url.into()));
        }
        self
    }

    pub(crate) fn with_resource_timing_initiator(mut self, source: Option<String>) -> Self {
        if let Self::Font(font) = &mut self {
            font.resource_timing_initiator = source;
        }
        self
    }

    pub(crate) fn kind(&self) -> StylesheetLoadBlockingResourceKind {
        match self {
            Self::Image(..) => StylesheetLoadBlockingResourceKind::Image,
            Self::Font(_) => StylesheetLoadBlockingResourceKind::Font,
        }
    }
}

/// A selected network source, after local source resolution and request binding.
#[derive(Clone, Debug)]
pub(crate) struct StylesheetSubresourceRequest {
    url: Url,
    referrer: StylesheetReferrer,
    target: StylesheetSubresourceTarget,
}

/// The continuation retained after the request URL has moved into the network
/// loader. Image tracking is optional; font request identity is mandatory.
#[derive(Clone, Debug)]
pub(crate) enum StylesheetSubresourceTarget {
    Image(Option<crate::native_bridge::CssImageResourceRequestIdentity>),
    Font(BoundStylesheetWebFont),
}

impl StylesheetSubresourceTarget {
    pub(crate) fn resource_timing_initiator<'a>(
        &'a self,
        external_sheet: Option<&'a Url>,
    ) -> Option<&'a str> {
        match self {
            Self::Font(font) => font.font.resource_timing_initiator.as_deref(),
            Self::Image(_) => external_sheet.map(Url::as_str),
        }
    }
}

impl StylesheetSubresourceRequest {
    pub(crate) fn image(
        url: Url,
        referrer: StylesheetReferrer,
        identity: Option<crate::native_bridge::CssImageResourceRequestIdentity>,
    ) -> Self {
        Self {
            url,
            referrer,
            target: StylesheetSubresourceTarget::Image(identity),
        }
    }

    pub(crate) fn font(url: Url, font: BoundStylesheetWebFont) -> Self {
        Self {
            url,
            referrer: font.font().stylesheet_url.clone(),
            target: StylesheetSubresourceTarget::Font(font),
        }
    }

    pub(crate) fn stylesheet_url(&self) -> Option<&Url> {
        self.referrer.url()
    }

    pub(crate) fn url(&self) -> &Url {
        &self.url
    }

    pub(crate) fn target(&self) -> &StylesheetSubresourceTarget {
        &self.target
    }

    pub(crate) fn into_parts(self) -> (Url, StylesheetSubresourceTarget) {
        (self.url, self.target)
    }
}

/// Parsed declaration metadata, before any network source is selected.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct StylesheetWebFont {
    resource_timing_initiator: Option<String>,
    resource_key: String,
    registration_slot: String,
    face: Arc<WebFontFace>,
    sources: Vec<CssFontSource>,
    /// See [`StylesheetLoadBlockingResource::with_stylesheet_url`].
    stylesheet_url: StylesheetReferrer,
}

/// Request metadata, not declaration identity: always compares equal so
/// projection and resource equality are unchanged by where a rule was read.
#[derive(Clone, Debug, Default)]
pub(crate) struct StylesheetReferrer(Option<UrlExtraData>);

impl StylesheetReferrer {
    fn url(&self) -> Option<&Url> {
        self.0.as_ref().map(|base| &*base.0)
    }
}

impl PartialEq for StylesheetReferrer {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl StylesheetWebFont {
    pub(crate) fn stylesheet_url(&self) -> Option<&Url> {
        self.stylesheet_url.url()
    }

    pub(crate) fn bind_request(self, request_id: u64) -> BoundStylesheetWebFont {
        BoundStylesheetWebFont {
            font: self,
            request_id,
        }
    }

    pub(crate) fn sources(&self) -> &[CssFontSource] {
        &self.sources
    }

    pub(crate) fn resource_key(&self) -> &str {
        &self.resource_key
    }

    pub(crate) fn registration_slot(&self) -> &str {
        &self.registration_slot
    }

    pub(crate) fn face(&self) -> &Arc<WebFontFace> {
        &self.face
    }

    pub(crate) fn declaration(&self) -> moli_layout::WebFontDeclaration<'_> {
        moli_layout::WebFontDeclaration {
            slot: self.registration_slot(),
            source_key: self.resource_key(),
            face: self.face(),
        }
    }
}

/// Declaration metadata tied to one exact pending request in its Document.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct BoundStylesheetWebFont {
    font: StylesheetWebFont,
    request_id: u64,
}

impl BoundStylesheetWebFont {
    pub(crate) fn request_id(&self) -> u64 {
        self.request_id
    }

    pub(crate) fn font(&self) -> &StylesheetWebFont {
        &self.font
    }

    pub(crate) fn into_font(self) -> StylesheetWebFont {
        self.font
    }
}

#[derive(Clone, Debug)]
pub(crate) struct CompletedStylesheetWebFont {
    request: BoundStylesheetWebFont,
    bytes: Option<Vec<u8>>,
}

impl CompletedStylesheetWebFont {
    pub(crate) fn response(request: BoundStylesheetWebFont, bytes: Vec<u8>) -> Self {
        Self {
            request,
            bytes: Some(bytes),
        }
    }

    pub(crate) fn failure(request: BoundStylesheetWebFont) -> Self {
        Self {
            request,
            bytes: None,
        }
    }

    pub(crate) fn into_parts(self) -> (BoundStylesheetWebFont, Option<Vec<u8>>) {
        (self.request, self.bytes)
    }
}

/// Discovers load-blocking web fonts from a newly completed stylesheet.
///
/// CSS images deliberately do not use this rule traversal. Paint layout
/// reports the computed image URLs of boxes that actually participate in the
/// rendered tree, so unmatched rules and `display: none` subtrees never start
/// image requests merely because their URL appears in stylesheet text.
pub(crate) fn stylesheet_load_blocking_font_resources(
    stylesheet: &moli_css_parse::CssNativeStylesheet,
    optional_resource_fetch_mask: OptionalResourceFetchMask,
) -> Vec<StylesheetLoadBlockingResource> {
    if !optional_resource_fetch_mask.contains(OptionalResourceFetchMask::FONT) {
        return Vec::new();
    }
    crate::style_engine::native_font_face_rules_for_stylesheet(stylesheet)
        .into_iter()
        .filter_map(|rule| {
            stylesheet_web_font_resource_with_resolved_sources(&rule.descriptors, rule.sources)
                .map(|resource| resource.with_stylesheet_url(rule.stylesheet_url))
        })
        .collect()
}

/// Projects a native Stylo `@font-face` rule using the URL already resolved
/// in that rule's own parser context.
///
/// Imported rules retain their imported stylesheet's URL context inside
/// `SpecifiedUrl`. Callers must use this entry point instead of resolving the
/// serialized, relative `src` value against the root stylesheet again.
pub(crate) fn stylesheet_web_font_resource_with_resolved_sources(
    descriptors: &style::font_face::Descriptors,
    sources: Vec<CssFontSource>,
) -> Option<StylesheetLoadBlockingResource> {
    if sources.is_empty() {
        return None;
    }
    let family = descriptors.font_family.as_ref()?;
    let face = WebFontFace::new(family.name.to_string()).with_font_face_descriptors(descriptors);
    // Resource identity includes the complete resolved source list, independently
    // of mutable face descriptors and declaration/registration identity.
    // Length-prefix strings so source boundaries cannot collide.
    let mut digest = Sha256Context::new();
    for source in &sources {
        let (kind, value) = match source {
            CssFontSource::Local(value) => (0, value.as_str()),
            CssFontSource::Url(value) => (1, value.as_str()),
        };
        digest.update([kind]);
        digest.update((value.len() as u64).to_le_bytes());
        digest.update(value.as_bytes());
    }
    let slot = format!("stylesheet-font:{}", digest.finish_hex());
    Some(StylesheetLoadBlockingResource::Font(StylesheetWebFont {
        resource_timing_initiator: None,
        resource_key: slot,
        registration_slot: format!(
            "stylesheet-font-face:anonymous:{}",
            NEXT_CSS_FONT_FACE.fetch_add(1, Ordering::Relaxed)
        ),
        face: Arc::new(face),
        sources,
        stylesheet_url: StylesheetReferrer::default(),
    }))
}

/// The owning document's request client authorizes file access at load time.
pub(crate) fn font_source_url_is_fetchable(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https" | "data" | "blob" | "file")
}

#[cfg(test)]
mod tests {
    use super::*;
    use moli_layout::{WebFontStyle, WebFontUnicodeRange};
    use style::servo_arc::Arc as ServoArc;

    fn font_resources(
        css: &str,
        url: &Url,
        mask: OptionalResourceFetchMask,
    ) -> Vec<StylesheetLoadBlockingResource> {
        let sheet = moli_css_parse::parse_detached_author_stylesheet_with_stylo(
            css,
            url,
            style::context::QuirksMode::NoQuirks,
        );
        stylesheet_load_blocking_font_resources(&sheet, mask)
    }

    fn stylesheet_web_font_resource(
        css: &str,
        url: &Url,
    ) -> Option<StylesheetLoadBlockingResource> {
        font_resources(css, url, OptionalResourceFetchMask::FONT)
            .into_iter()
            .next()
    }

    fn native_descriptors(css: &str) -> Arc<style::font_face::Descriptors> {
        let sheet = moli_css_parse::parse_detached_author_stylesheet_with_stylo(
            css,
            &base_url(),
            style::context::QuirksMode::NoQuirks,
        );
        crate::style_engine::native_font_face_rules_for_stylesheet(&sheet)
            .pop()
            .unwrap()
            .descriptors
    }

    fn base_url() -> Url {
        Url::parse("https://example.test/assets/app.css").expect("base URL should parse")
    }

    #[test]
    fn native_ranges_keep_descriptor_order_and_ignore_invalid_overrides() {
        let resource = stylesheet_web_font_resource(
            r#"@font-face {
                font-family: "Esc\61 ped";
                src: local("A;B");
                font-weight: 200 700;
                font-weight: bad;
                font-stretch: expanded semi-condensed;
                font-style: oblique 20deg -5deg;
                unicode-range: U+30-39, U+4??;
            }"#,
            &base_url(),
        )
        .unwrap();
        let face = resource.web_font().unwrap().face();
        assert_eq!(face.family_name(), "Escaped");
        let caps = face.css_capabilities().unwrap();
        assert_eq!((caps.weight.min, caps.weight.max), (200., 700.));
        assert_eq!((caps.width.min, caps.width.max), (87.5, 125.));
        assert_eq!((caps.slope.min, caps.slope.max), (-5., 20.));
        assert_eq!(
            face.unicode_ranges(),
            [
                WebFontUnicodeRange::new(0x30, 0x39),
                WebFontUnicodeRange::new(0x400, 0x4ff)
            ]
        );
    }

    #[test]
    fn stylesheet_font_sources_skip_invalid_and_disallowed_urls_before_local_fallbacks() {
        let resource = stylesheet_web_font_resource(
            r#"@font-face {
                font-family: Sources;
                src: url("http://["), url("javascript:foo"), local(First),
                     url("ftp://example.test/skip"), url("../second.woff2");
            }"#,
            &base_url(),
        )
        .unwrap();
        let resolved = Url::parse("https://example.test/second.woff2").unwrap();
        assert_eq!(resource.request_url(), Some(&resolved));
        assert_eq!(
            resource.web_font().unwrap().sources(),
            [
                CssFontSource::Local("First".into()),
                CssFontSource::Url(ServoArc::new(resolved)),
            ]
        );
    }

    #[test]
    fn local_only_declarations_do_not_require_a_network_url() {
        let resources = font_resources(
            r#"@font-face { font-family: LocalOnly; src: local("First"), local("Second"); }"#,
            &base_url(),
            OptionalResourceFetchMask::FONT,
        );
        assert_eq!(resources.len(), 1);
        assert_eq!(resources[0].request_url(), None);
        let font = resources[0].web_font().expect("local-only declaration");
        assert_eq!(font.face().family_name(), "LocalOnly");
        assert_eq!(
            font.sources(),
            [
                CssFontSource::Local("First".into()),
                CssFontSource::Local("Second".into()),
            ]
        );
    }

    #[test]
    fn selects_one_supported_source_per_font_face_and_keeps_descriptors() {
        let resources = font_resources(
            r#"
                @font-face {
                    font-family: Demo;
                    src: local("Demo"),
                         url(fonts/demo.svg) format("svg"),
                         url(fonts/demo.woff2) format("woff2"),
                         url("/fonts/demo.woff") format("woff");
                    font-weight: 625 800;
                    font-stretch: semi-condensed expanded;
                    font-style: oblique 30deg 45deg;
                    unicode-range: U+0000-00FF, U+4E??;
                }
                @font-face {
                    font-family: DemoBold;
                    src: url(fonts/demo.woff2);
                }
                @media screen {
                    @font-face {
                        font-family: NestedDemo;
                        src: url(fonts/nested.woff2);
                    }
                }
                @font-face {
                    font-family: DataFace;
                    src: url("data:font/woff2;base64,AA==") format("woff2");
                }
                body { background-image: url(hero.png); }
            "#,
            &base_url(),
            OptionalResourceFetchMask::FONT,
        );
        assert_eq!(
            resources
                .iter()
                .map(|resource| resource.request_url().expect("URL source").to_string())
                .collect::<Vec<_>>(),
            vec![
                "https://example.test/assets/fonts/demo.woff2",
                "https://example.test/assets/fonts/demo.woff2",
                "https://example.test/assets/fonts/nested.woff2",
                "data:font/woff2;base64,AA==",
            ]
        );
        let web_font = resources[0]
            .web_font()
            .expect("font resource should retain its descriptors");
        assert!(web_font.resource_key().starts_with("stylesheet-font:"));
        assert_eq!(web_font.face().family_name(), "Demo");
        assert_eq!(web_font.face().weight(), Some(625.0));
        assert_eq!(web_font.face().stretch(), Some(87.5));
        assert_eq!(
            web_font.face().style(),
            Some(WebFontStyle::Oblique(Some(30.0)))
        );
        assert_eq!(
            web_font.face().unicode_ranges(),
            [
                WebFontUnicodeRange::new(0x0000, 0x00ff),
                WebFontUnicodeRange::new(0x4e00, 0x4eff),
            ]
        );
    }

    #[test]
    fn invalid_unicode_range_falls_back_to_the_full_font_face_range() {
        let resources = font_resources(
            r#"
                @font-face {
                    font-family: Demo;
                    src: url(fonts/demo.woff2);
                    unicode-range: U+110000-120000;
                }
            "#,
            &base_url(),
            OptionalResourceFetchMask::FONT,
        );
        assert_eq!(resources.len(), 1);
        assert!(
            resources[0]
                .web_font()
                .expect("font metadata")
                .face()
                .unicode_ranges()
                .is_empty()
        );
    }

    #[test]
    fn native_resolved_font_projection_converges_with_import_response_slot() {
        let css_text = r#"
            @font-face {
                font-family: Imported;
                src: local("Imported"),
                     url("./fonts/imported.svg") format("svg"),
                     url("./fonts/imported.woff2") format("woff2");
                font-weight: 625 800;
                unicode-range: U+20-7E;
            }
        "#;
        let imported_base =
            Url::parse("https://example.test/theme/imported.css").expect("imported base URL");
        let resolved = Url::parse("https://example.test/theme/fonts/imported.woff2")
            .expect("resolved native font URL");

        let response_projection = stylesheet_web_font_resource(css_text, &imported_base)
            .expect("the import response should project its font");
        let native_projection = stylesheet_web_font_resource_with_resolved_sources(
            &native_descriptors(css_text),
            vec![
                CssFontSource::Local("Imported".to_owned()),
                CssFontSource::Url(ServoArc::new(resolved.clone())),
            ],
        )
        .expect("the retained native rule should project its resolved font");

        assert_eq!(response_projection.request_url(), Some(&resolved));
        assert_eq!(native_projection.request_url(), Some(&resolved));
        assert_eq!(
            response_projection
                .web_font()
                .expect("response font")
                .resource_key(),
            native_projection
                .web_font()
                .expect("native font")
                .resource_key(),
            "the early import-response registration and retained manifest must keep one slot",
        );
        assert_eq!(
            response_projection
                .web_font()
                .expect("response font")
                .face(),
            native_projection.web_font().expect("native font").face(),
        );
    }

    #[test]
    fn resolved_request_url_keeps_identical_relative_rules_in_distinct_slots() {
        let css_text = "@font-face { font-family: Shared; src: url(./fonts/shared.woff2); }";
        let first_url = Url::parse("https://example.test/first/fonts/shared.woff2").unwrap();
        let second_url = Url::parse("https://example.test/second/fonts/shared.woff2").unwrap();
        let first = stylesheet_web_font_resource_with_resolved_sources(
            &native_descriptors(css_text),
            vec![CssFontSource::Url(ServoArc::new(first_url))],
        )
        .expect("first native resource");
        let second = stylesheet_web_font_resource_with_resolved_sources(
            &native_descriptors(css_text),
            vec![CssFontSource::Url(ServoArc::new(second_url))],
        )
        .expect("second native resource");

        assert_ne!(
            first.web_font().expect("first font").resource_key(),
            second.web_font().expect("second font").resource_key(),
            "equal relative text parsed in different stylesheet directories must not alias",
        );
    }

    #[test]
    fn font_slot_includes_every_resolved_fallback_in_source_order() {
        use CssFontSource::{Local, Url as SourceUrl};
        let css =
            "@font-face{font-family:Fallback;src:url(data:font/woff2;base64,YmFk),url(font.woff2)}";
        let first = stylesheet_web_font_resource(
            css,
            &Url::parse("https://example.test/a/style.css").unwrap(),
        )
        .unwrap();
        let second = stylesheet_web_font_resource(
            css,
            &Url::parse("https://example.test/b/style.css").unwrap(),
        )
        .unwrap();
        assert_eq!(first.request_url(), second.request_url());
        assert_ne!(
            first.web_font().unwrap().resource_key(),
            second.web_font().unwrap().resource_key()
        );
        let descriptors = native_descriptors(css);
        let slot = |sources| {
            stylesheet_web_font_resource_with_resolved_sources(&descriptors, sources)
                .unwrap()
                .web_font()
                .unwrap()
                .resource_key()
                .to_owned()
        };
        let url = ServoArc::new(Url::parse("https://example.test/font.woff2").unwrap());
        let other = ServoArc::new(Url::parse("https://example.test/other.woff2").unwrap());
        // Preserve the key of the original length-prefixed byte stream.
        assert_eq!(
            slot(vec![Local("First".into()), SourceUrl(url.clone())]),
            "stylesheet-font:3376db90dca8f1d605476b2e243a92f0278be547a17081766aff326f9c91c67e",
        );
        assert_ne!(
            slot(vec![SourceUrl(url.clone()), SourceUrl(other.clone())]),
            slot(vec![SourceUrl(other.clone()), SourceUrl(url.clone())]),
        );
        assert_ne!(
            slot(vec![SourceUrl(url.clone()), Local(other.to_string())]),
            slot(vec![SourceUrl(url), SourceUrl(other)]),
        );
    }

    #[test]
    fn load_blocking_font_selection_ignores_image_and_unrelated_bits() {
        let css = r#"
            @font-face {
                font-family: Demo;
                src: url(fonts/demo.woff2);
            }
            body { background-image: url(images/hero.png); }
        "#;
        let selected = |mask| {
            font_resources(css, &base_url(), mask)
                .into_iter()
                .map(|resource| {
                    (
                        resource.kind(),
                        resource.request_url().expect("URL source").to_string(),
                    )
                })
                .collect::<Vec<_>>()
        };

        assert!(selected(OptionalResourceFetchMask::NONE).is_empty());
        assert!(selected(OptionalResourceFetchMask::IMAGE).is_empty());
        assert_eq!(
            selected(OptionalResourceFetchMask::FONT),
            vec![(
                StylesheetLoadBlockingResourceKind::Font,
                "https://example.test/assets/fonts/demo.woff2".to_owned(),
            )]
        );
        assert_eq!(
            selected(OptionalResourceFetchMask::IMAGE | OptionalResourceFetchMask::FONT),
            vec![(
                StylesheetLoadBlockingResourceKind::Font,
                "https://example.test/assets/fonts/demo.woff2".to_owned(),
            )]
        );
        for unrelated in [
            OptionalResourceFetchMask::AUDIO,
            OptionalResourceFetchMask::VIDEO,
            OptionalResourceFetchMask::MEDIA,
            OptionalResourceFetchMask::TEXT_TRACK,
        ] {
            assert!(
                selected(unrelated).is_empty(),
                "{unrelated:?} must not enable stylesheet font requests"
            );
        }
    }

    #[test]
    fn legacy_variations_format_hints_select_their_container_format() {
        let resources = font_resources(
            r#"
                @font-face { font-family: Variable; src: url(fonts/variable.woff2) format('woff2-variations'); }
                @font-face { font-family: VariableTtf;
                    src: url(fonts/variable.ttf) format("truetype-variations"),
                         url(fonts/fallback.ttf) format("truetype"); }
                @font-face { font-family: Unknown; src: url(fonts/unknown.bin) format("svg-variations"); }
            "#,
            &base_url(),
            OptionalResourceFetchMask::FONT,
        );
        assert_eq!(
            resources
                .iter()
                .map(|resource| resource.request_url().expect("URL source").to_string())
                .collect::<Vec<_>>(),
            vec![
                "https://example.test/assets/fonts/variable.woff2",
                "https://example.test/assets/fonts/variable.ttf",
            ]
        );
    }
}
