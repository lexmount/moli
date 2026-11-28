use crate::document_runtime::DomHandle;
use hashlink::LruCache;
use moli_css_parse::ParsedSourceSizes;
pub(crate) use moli_css_parse::media_list_matches;
use std::{cell::RefCell, rc::Rc};
use style::{context::QuirksMode, device::Device, media_queries::MediaList};

use super::stylesheet::new_style_device_with_viewport;
use super::{MoliStyleEngine, StyleViewport, StyloStyleEnvironment};

struct MediaSnapshot {
    viewport: StyleViewport,
    environment: StyloStyleEnvironment,
    device: Rc<Device>,
}

// Bound both the number and the size of author-controlled strings retained by a Document.
const MAX_SYNTAX_ENTRIES: usize = 32;
const MAX_SYNTAX_BYTES: usize = 4096;
type SyntaxCache<T> = LruCache<Box<str>, (QuirksMode, Rc<T>)>;

fn cached_syntax<T>(
    cache: &RefCell<SyntaxCache<T>>,
    text: &str,
    mode: QuirksMode,
    parse: impl FnOnce() -> T,
) -> Rc<T> {
    if text.len() <= MAX_SYNTAX_BYTES
        && let Some((parsed_mode, syntax)) = cache.borrow_mut().get(text)
        && *parsed_mode == mode
    {
        return Rc::clone(syntax);
    }
    crate::style_engine::ensure_stylo_browser_compat_prefs();
    let syntax = Rc::new(parse());
    if text.len() <= MAX_SYNTAX_BYTES {
        cache
            .borrow_mut()
            .insert(text.into(), (mode, Rc::clone(&syntax)));
    }
    syntax
}

/// Standalone media evaluation must not mutate the stylist's dependency flags.
/// Keep one snapshot per Document and replace it when any device input changes.
pub(crate) struct DocumentMedia {
    snapshot: RefCell<Option<MediaSnapshot>>,
    sizes: RefCell<SyntaxCache<ParsedSourceSizes>>,
    queries: RefCell<SyntaxCache<MediaList>>,
    query_base: RefCell<Option<url::Url>>,
}

impl std::fmt::Debug for DocumentMedia {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DocumentMedia").finish_non_exhaustive()
    }
}

impl Default for DocumentMedia {
    fn default() -> Self {
        Self {
            snapshot: RefCell::default(),
            sizes: RefCell::new(LruCache::new(MAX_SYNTAX_ENTRIES)),
            queries: RefCell::new(LruCache::new(MAX_SYNTAX_ENTRIES)),
            query_base: RefCell::default(),
        }
    }
}

impl MoliStyleEngine {
    pub(crate) fn document_media(&self, document: DomHandle) -> Rc<DocumentMedia> {
        Rc::clone(&self.world_for_document(document).media)
    }
}

impl DocumentMedia {
    #[cfg(test)]
    pub(crate) fn current_device_for_test(&self) -> Option<Rc<Device>> {
        Some(self.snapshot.borrow().as_ref()?.device.clone())
    }

    pub(super) fn clear(&self) {
        self.snapshot.take();
        self.sizes.borrow_mut().clear();
        self.queries.borrow_mut().clear();
        self.query_base.take();
    }

    /// Source sizes depend on the syntax and parsing mode, not the current viewport.
    /// Return an owned handle so auto measurement can reenter without borrowing the cache.
    pub(crate) fn source_sizes(&self, text: &str, mode: QuirksMode) -> Rc<ParsedSourceSizes> {
        cached_syntax(&self.sizes, text, mode, || {
            moli_css_parse::parse_source_size_list(text, mode)
        })
    }

    // The same media attribute may be evaluated by the parser, image
    // selection and later DOM reads. Always match against the current device.
    pub(crate) fn media_attribute(
        &self,
        text: &str,
        base: &url::Url,
        mode: QuirksMode,
    ) -> Rc<MediaList> {
        let parse = || moli_css_parse::parse_media_query_list_with_context(text, base, mode);
        if base.as_str().len() > MAX_SYNTAX_BYTES {
            crate::style_engine::ensure_stylo_browser_compat_prefs();
            return Rc::new(parse());
        }
        if self.query_base.borrow().as_ref() != Some(base) {
            self.queries.borrow_mut().clear();
            self.query_base.replace(Some(base.clone()));
        }
        cached_syntax(&self.queries, text, mode, parse)
    }

    pub(crate) fn device(
        &self,
        viewport: StyleViewport,
        environment: StyloStyleEnvironment,
        quirks_mode: QuirksMode,
    ) -> Rc<Device> {
        if let Some(snapshot) = self.snapshot.borrow().as_ref()
            && snapshot.viewport == viewport
            && snapshot.environment == environment
            && snapshot.device.quirks_mode() == quirks_mode
        {
            return Rc::clone(&snapshot.device);
        }
        crate::style_engine::ensure_stylo_browser_compat_prefs();
        let device = Rc::new(new_style_device_with_viewport(
            viewport,
            environment,
            quirks_mode,
            None,
        ));
        self.snapshot.replace(Some(MediaSnapshot {
            viewport,
            environment,
            device: Rc::clone(&device),
        }));
        device
    }
}

pub(crate) fn evaluate_media_query_list(
    media_text: &str,
    environment: StyloStyleEnvironment,
    viewport: StyleViewport,
) -> bool {
    if media_text.is_empty() {
        return true;
    }
    crate::style_engine::ensure_stylo_browser_compat_prefs();
    evaluate_parsed_media_list(
        &moli_css_parse::parse_media_query_list(media_text),
        environment,
        viewport,
        QuirksMode::NoQuirks,
    )
}

pub(crate) fn evaluate_parsed_media_list(
    media: &MediaList,
    environment: StyloStyleEnvironment,
    viewport: StyleViewport,
    quirks_mode: QuirksMode,
) -> bool {
    if media.is_empty() {
        return true;
    }
    crate::style_engine::ensure_stylo_browser_compat_prefs();
    let device = new_style_device_with_viewport(viewport, environment, quirks_mode, None);
    media_list_matches(media, &device)
}

#[cfg(test)]
mod tests {
    use super::*;
    use moli_css_parse::{
        append_media_query_list_medium as append, delete_media_query_list_medium as delete,
        parse_media_query_list as parse,
    };

    fn evaluate_source_size_list(
        text: &str,
        environment: StyloStyleEnvironment,
        viewport: StyleViewport,
        mode: QuirksMode,
    ) -> f64 {
        crate::style_engine::ensure_stylo_browser_compat_prefs();
        let media = DocumentMedia::default();
        media
            .source_sizes(text, mode)
            .evaluate(&media.device(viewport, environment, mode))
    }

    #[test]
    fn source_sizes_share_syntax_only_within_a_document_and_parsing_mode() {
        let media = DocumentMedia::default();
        let mode = QuirksMode::NoQuirks;
        let text = "auto, (width < 500px) 10px, 50vw";
        let syntax = media.source_sizes(text, mode);
        assert!(syntax.leading_auto);
        assert!(Rc::ptr_eq(&syntax, &media.source_sizes(text, mode)));
        assert!(!Rc::ptr_eq(
            &syntax,
            &DocumentMedia::default().source_sizes(text, mode)
        ));
        assert!(!Rc::ptr_eq(
            &syntax,
            &media.source_sizes(text, QuirksMode::Quirks)
        ));
        for i in 0..=MAX_SYNTAX_ENTRIES {
            media.source_sizes(&format!("{i}px"), mode);
        }
        assert_eq!(media.sizes.borrow().len(), MAX_SYNTAX_ENTRIES);
        let large = " ".repeat(MAX_SYNTAX_BYTES + 1);
        assert!(!Rc::ptr_eq(
            &media.source_sizes(&large, mode),
            &media.source_sizes(&large, mode)
        ));
        media.clear();
        assert_eq!(media.sizes.borrow().len(), 0);
    }

    #[test]
    fn media_attributes_share_only_syntax_with_the_same_context() {
        let media = DocumentMedia::default();
        let base = url::Url::parse("https://example.org/a/").unwrap();
        let other = base.join("../b/").unwrap();
        let mode = QuirksMode::NoQuirks;
        let text = "(min-width: 500px)";
        let syntax = media.media_attribute(text, &base, mode);
        for width in [640., 320., 800.] {
            let device = media.device(
                StyleViewport::new(Some(width), Some(480.)),
                StyloStyleEnvironment::default(),
                mode,
            );
            let reuse = media.media_attribute(text, &base, mode);
            assert!(Rc::ptr_eq(&syntax, &reuse));
            assert_eq!(media_list_matches(&reuse, &device), width >= 500.);
        }
        assert!(!Rc::ptr_eq(
            &syntax,
            &media.media_attribute(text, &other, mode)
        ));
        let quirks = media.media_attribute(text, &other, QuirksMode::Quirks);
        assert!(!Rc::ptr_eq(
            &quirks,
            &media.media_attribute(text, &other, mode)
        ));
        let large = base.join(&"x".repeat(MAX_SYNTAX_BYTES)).unwrap();
        assert!(!Rc::ptr_eq(
            &media.media_attribute(text, &large, mode),
            &media.media_attribute(text, &large, mode)
        ));
        media.clear();
        assert!(media.queries.borrow().is_empty());
        assert!(media.query_base.borrow().is_none());
    }

    #[test]
    fn media_device_belongs_to_the_document_and_current_environment() {
        let mut engine = MoliStyleEngine::new();
        let document = DomHandle::new(1);
        let first = engine.document_media(document);
        let viewport = StyleViewport::new(Some(640.0), Some(480.0));
        let env = StyloStyleEnvironment::default();
        let mode = QuirksMode::NoQuirks;
        let initial = first.device(viewport, env, mode);
        let again = engine.document_media(document).device(viewport, env, mode);
        assert!(Rc::ptr_eq(&initial, &again));
        let other = engine
            .document_media(DomHandle::new(2))
            .device(viewport, env, mode);
        assert!(!Rc::ptr_eq(&initial, &other));
        let query = parse("(width: 640px) and (resolution: 1dppx)");
        assert!(media_list_matches(&query, &initial));
        let narrow = StyleViewport::new(Some(320.0), Some(480.0));
        assert!(!media_list_matches(
            &query,
            &first.device(narrow, env, mode)
        ));
        let high_dpi = viewport.with_device_pixel_ratio(Some(2.0));
        assert!(!media_list_matches(
            &query,
            &first.device(high_dpi, env, mode)
        ));
        let wide = viewport.with_screen_size(Some(1000.0), Some(600.0));
        let screen = first.device(wide, env, mode);
        assert!(media_list_matches(
            &parse("(device-width: 1000px)"),
            &screen
        ));
        let print = StyloStyleEnvironment::from_emulated_media(
            &crate::protocol_types::EmulatedMediaOverrides {
                media: Some("print".to_owned()),
                ..Default::default()
            },
        );
        assert!(media_list_matches(
            &parse("print"),
            &first.device(wide, print, mode)
        ));
        let quirks = first.device(wide, print, QuirksMode::Quirks);
        assert_eq!(quirks.quirks_mode(), QuirksMode::Quirks);
        // A reader that retained the previous sample must still see its inputs.
        assert!(media_list_matches(&query, &initial));
        engine.retire_document_style_world(document);
        assert!(!Rc::ptr_eq(&first, &engine.document_media(document)));
    }

    #[test]
    fn source_sizes_resolve_css_math_units_comments_and_escapes() {
        let viewport = StyleViewport::new(Some(1_000.0), Some(500.0));
        for (text, expected) in [
            ("calc(100vw - 20px)", 980.0),
            ("min(100px, max(20px, 5vw)), 200px", 50.0),
            ("clamp(20px, 5vw, 100px)", 50.0),
            ("2em", 32.0),
            ("1in", 96.0),
            ("10vmin", 50.0),
            ("/**/ 1\\70 x /**/", 1.0),
            ("calc(1px", 1.0),
        ] {
            assert_eq!(
                evaluate_source_size_list(
                    text,
                    StyloStyleEnvironment::default(),
                    viewport,
                    QuirksMode::NoQuirks
                ),
                expected,
                "{text}"
            );
        }
    }

    #[test]
    fn source_sizes_follow_media_conditions_and_invalid_component_boundaries() {
        let viewport = StyleViewport::new(Some(1_000.0), Some(500.0));
        for (text, expected) in [
            ("(max-width: 1200px) 25vw, 80vw", 250.0),
            ("(max-width: 800px) 25vw, 80vw", 800.0),
            ("not (unknown-feature) 1px, 2px", 2.0),
            ("(width: 1000px) or (unknown-feature) 1px, 2px", 1.0),
            ("all 1px, 2px", 2.0),
            ("(unknown-feature) 1px, 10%", 1_000.0),
            ("1/**/px, 2px", 2.0),
            ("((),1px", 1_000.0),
            ("var(--size), 2px", 2.0),
        ] {
            assert_eq!(
                evaluate_source_size_list(
                    text,
                    StyloStyleEnvironment::default(),
                    viewport,
                    QuirksMode::NoQuirks
                ),
                expected,
                "{text}"
            );
        }
    }

    #[test]
    fn source_sizes_use_the_document_viewport_and_emulated_media_features() {
        let viewport = StyleViewport::new(Some(1_000.0), Some(500.0))
            .with_screen_size(Some(1_920.0), Some(1_080.0));
        let dark = crate::protocol_types::EmulatedMediaOverrides {
            color_scheme: Some("dark".into()),
            ..Default::default()
        };
        let sizes = "(prefers-color-scheme: dark) 25vw, 80vw";
        assert_eq!(
            evaluate_source_size_list(
                sizes,
                StyloStyleEnvironment::from_emulated_media(&dark),
                viewport,
                QuirksMode::NoQuirks
            ),
            250.0
        );
        assert_eq!(
            evaluate_source_size_list(
                sizes,
                StyloStyleEnvironment::default(),
                viewport,
                QuirksMode::NoQuirks
            ),
            800.0
        );
        assert_eq!(
            evaluate_source_size_list(
                "(device-width: 1920px) 1px, 2px",
                StyloStyleEnvironment::default(),
                viewport,
                QuirksMode::NoQuirks
            ),
            1.0
        );
    }

    #[test]
    fn source_sizes_validate_math_before_property_clamping() {
        let viewport = StyleViewport::new(Some(1_000.0), Some(500.0));
        for (text, expected) in [
            ("calc(1px / 0), 17px", 17.0),
            ("calc(0px / 0), 17px", 17.0),
            ("calc(-1px / 0), 17px", 17.0),
            ("calc(0), 23px", 23.0),
            ("min(-100px, 1px), 17px", 0.0),
        ] {
            assert_eq!(
                evaluate_source_size_list(
                    text,
                    StyloStyleEnvironment::default(),
                    viewport,
                    QuirksMode::NoQuirks
                ),
                expected,
                "{text}"
            );
        }
    }

    #[test]
    fn source_sizes_media_zero_math_keeps_units_and_unknown_conditions() {
        let viewport = StyleViewport::new(Some(1_000.0), Some(500.0));
        for (text, expected) in [
            ("(min-width: calc(0)) 1px, 2px", 1.0),
            ("(min-width: max(0, -1)) 1px, 2px", 1.0),
            ("(min-width: calc(2 / 2 - 1)) 1px, 2px", 1.0),
            ("(min-width: calc(1px - 1px)) 1px, 2px", 1.0),
            (
                "/*☃*/ (min-width: calc(0)) and (min-height: max(0, -1)) 1px, 2px",
                1.0,
            ),
            ("(min-width: calc(1)) 1px, 2px", 2.0),
            ("(min-width: calc(0 / 0)) 1px, 2px", 2.0),
            ("not (unknown-feature: calc(0)) 1px, 2px", 2.0),
        ] {
            assert_eq!(
                evaluate_source_size_list(
                    text,
                    StyloStyleEnvironment::default(),
                    viewport,
                    QuirksMode::NoQuirks
                ),
                expected,
                "{text}"
            );
        }
    }

    #[test]
    fn media_query_list_normalization_uses_stylo_serialization() {
        use style_traits::ToCss;

        let list = parse("screen  and  (min-width: 480px),print");
        assert_eq!(list.to_css_string(), "screen and (min-width: 480px), print");
        assert_eq!(
            list.media_queries[0].to_css_string(),
            "screen and (min-width: 480px)"
        );
        assert_eq!(list.media_queries[1].to_css_string(), "print");
        for (query, expected) in [
            ("spEech", "speech"),
            ("all and (WiDtH)", "(width)"),
            ("all and (cOLor)", "(color)"),
            ("all and (not-a-real-feature)", "(not-a-real-feature)"),
        ] {
            assert_eq!(parse(query).to_css_string(), expected);
        }
    }

    #[test]
    fn media_query_list_mutation_follows_cssom_order_and_lookup() {
        let mut list = parse("screen, print");
        assert!(!append(&mut list, parse("screen")));
        assert_eq!(delete(&mut list, parse("screen")), Ok(true));
        assert_eq!(style_traits::ToCss::to_css_string(&list), "print");
        assert!(delete(&mut list, parse("screen")).is_err());
        assert!(!append(&mut list, parse("")));
    }

    #[test]
    fn media_query_list_evaluation_uses_stylo_device() {
        assert!(evaluate_media_query_list(
            "(width >= 768px) and (color)",
            StyloStyleEnvironment::default(),
            StyleViewport::new(Some(1920.0), Some(1080.0)),
        ));
        assert!(!evaluate_media_query_list(
            "print and (width >= 768px)",
            StyloStyleEnvironment::default(),
            StyleViewport::new(Some(1920.0), Some(1080.0)),
        ));
        assert!(evaluate_media_query_list(
            "print and (prefers-color-scheme: dark)",
            StyloStyleEnvironment::from_emulated_media(
                &crate::protocol_types::EmulatedMediaOverrides {
                    media: Some("print".to_owned()),
                    color_scheme: Some("dark".to_owned()),
                    ..Default::default()
                }
            ),
            StyleViewport::new(Some(1920.0), Some(1080.0)),
        ));
        assert!(evaluate_media_query_list(
            "(prefers-color-scheme: dark) and (prefers-reduced-motion: reduce)",
            StyloStyleEnvironment::from_emulated_media(
                &crate::protocol_types::EmulatedMediaOverrides {
                    color_scheme: Some("dark".to_owned()),
                    reduced_motion: Some("reduce".to_owned()),
                    ..Default::default()
                }
            ),
            StyleViewport::new(Some(1920.0), Some(1080.0)),
        ));
        assert!(!evaluate_media_query_list(
            "(prefers-reduced-motion) and (prefers-contrast)",
            StyloStyleEnvironment::default(),
            StyleViewport::new(Some(1920.0), Some(1080.0)),
        ));
        assert!(evaluate_media_query_list(
            "(prefers-reduced-motion: no-preference) and (prefers-contrast: no-preference)",
            StyloStyleEnvironment::default(),
            StyleViewport::new(Some(1920.0), Some(1080.0)),
        ));
        assert!(evaluate_media_query_list(
            "(prefers-reduced-motion: no-preference) and (forced-colors: active)",
            StyloStyleEnvironment::from_emulated_media(
                &crate::protocol_types::EmulatedMediaOverrides {
                    reduced_motion: Some("no-preference".to_owned()),
                    forced_colors: Some("active".to_owned()),
                    ..Default::default()
                }
            ),
            StyleViewport::new(Some(1920.0), Some(1080.0)),
        ));
        assert!(evaluate_media_query_list(
            "(prefers-reduced-transparency: reduce)",
            StyloStyleEnvironment::from_emulated_media(
                &crate::protocol_types::EmulatedMediaOverrides {
                    reduced_transparency: Some("reduce".to_owned()),
                    ..Default::default()
                }
            ),
            StyleViewport::new(Some(1920.0), Some(1080.0)),
        ));
    }

    #[test]
    fn media_query_list_evaluation_keeps_viewport_and_screen_size_separate() {
        let viewport = StyleViewport::new(Some(800.0), Some(600.0))
            .with_screen_size(Some(1920.0), Some(1080.0));

        assert!(evaluate_media_query_list(
            "(width: 800px) and (height: 600px)",
            StyloStyleEnvironment::default(),
            viewport,
        ));
        assert!(evaluate_media_query_list(
            "(device-width: 1920px) and (device-height: 1080px)",
            StyloStyleEnvironment::default(),
            viewport,
        ));
        assert!(evaluate_media_query_list(
            "(device-aspect-ratio: 16 / 9)",
            StyloStyleEnvironment::default(),
            viewport,
        ));
        assert!(!evaluate_media_query_list(
            "(device-width: 800px) or (device-height: 600px)",
            StyloStyleEnvironment::default(),
            viewport,
        ));
    }
}
