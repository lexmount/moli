use crate::document_runtime::DomHandle;
use hashlink::LruCache;
use moli_css_parse::ParsedSourceSizes;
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
const MAX_SIZES_ENTRIES: usize = 32;
const MAX_SIZES_BYTES: usize = 4096;
type SizesCache = LruCache<Box<str>, (QuirksMode, Rc<ParsedSourceSizes>)>;

/// Standalone media evaluation must not mutate the stylist's dependency flags.
/// Keep one snapshot per Document and replace it when any device input changes.
pub(crate) struct DocumentMedia {
    snapshot: RefCell<Option<MediaSnapshot>>,
    sizes: RefCell<SizesCache>,
}

impl Default for DocumentMedia {
    fn default() -> Self {
        Self {
            snapshot: RefCell::default(),
            sizes: RefCell::new(LruCache::new(MAX_SIZES_ENTRIES)),
        }
    }
}

impl MoliStyleEngine {
    pub(crate) fn document_media(&self, document: DomHandle) -> Rc<DocumentMedia> {
        Rc::clone(&self.world_for_document(document).media)
    }
}

impl DocumentMedia {
    pub(super) fn clear(&self) {
        self.snapshot.take();
        self.sizes.borrow_mut().clear();
    }

    /// Source sizes depend on the syntax and parsing mode, not the current viewport.
    /// Return an owned handle so auto measurement can reenter without borrowing the cache.
    pub(crate) fn source_sizes(&self, text: &str, mode: QuirksMode) -> Rc<ParsedSourceSizes> {
        if text.len() <= MAX_SIZES_BYTES
            && let Some((parsed_mode, sizes)) = self.sizes.borrow_mut().get(text)
            && *parsed_mode == mode
        {
            return Rc::clone(sizes);
        }
        crate::style_engine::ensure_stylo_browser_compat_prefs();
        let sizes = Rc::new(moli_css_parse::parse_source_size_list(text, mode));
        if text.len() <= MAX_SIZES_BYTES {
            self.sizes
                .borrow_mut()
                .insert(text.into(), (mode, Rc::clone(&sizes)));
        }
        sizes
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
    evaluate_media_query_list_with_context(
        media_text,
        environment,
        viewport,
        &url::Url::parse("about:blank").expect("static URL"),
        QuirksMode::NoQuirks,
    )
}

pub(crate) fn evaluate_media_query_list_with_context(
    media_text: &str,
    environment: StyloStyleEnvironment,
    viewport: StyleViewport,
    base_url: &url::Url,
    quirks_mode: QuirksMode,
) -> bool {
    crate::style_engine::ensure_stylo_browser_compat_prefs();
    if media_text.is_empty() {
        return true;
    }

    let device = new_style_device_with_viewport(viewport, environment, quirks_mode);
    moli_css_parse::evaluate_media_query_list(media_text, &device, base_url, quirks_mode)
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
    let device = new_style_device_with_viewport(viewport, environment, quirks_mode);
    media_list_matches(media, &device)
}

pub(crate) fn media_list_matches(media: &MediaList, device: &Device) -> bool {
    media.evaluate(
        device,
        device.quirks_mode(),
        &mut style::stylesheets::CustomMediaEvaluator::none(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use moli_css_parse::{
        append_media_query_list_medium as append, delete_media_query_list_medium as delete,
        parse_media_query_list as parse,
    };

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
        for i in 0..=MAX_SIZES_ENTRIES {
            media.source_sizes(&format!("{i}px"), mode);
        }
        assert_eq!(media.sizes.borrow().len(), MAX_SIZES_ENTRIES);
        let large = " ".repeat(MAX_SIZES_BYTES + 1);
        assert!(!Rc::ptr_eq(
            &media.source_sizes(&large, mode),
            &media.source_sizes(&large, mode)
        ));
        media.clear();
        assert_eq!(media.sizes.borrow().len(), 0);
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
