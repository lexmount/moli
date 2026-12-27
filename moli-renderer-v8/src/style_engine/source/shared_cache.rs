use std::{
    hash::{Hash, Hasher},
    mem::size_of,
    sync::{Arc, LazyLock, OnceLock, Weak},
};

use indexmap::IndexMap;
use moli_crypto::Sha256Context;
use parking_lot::Mutex;

use super::super::{source_key::StyleSourceKey, stylesheet::stylesheet_may_have_css_lifecycle};
use super::store::StylesheetFontFaceDescriptor;

const RETAINED_BYTES_LIMIT: usize = 64 * 1024;

static CACHE: LazyLock<Mutex<SharedStyleSourceCache>> =
    LazyLock::new(|| Mutex::new(SharedStyleSourceCache::default()));

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct SharedStyleSourceCacheKey {
    css_fingerprint: [u8; 32],
    css_text_len: usize,
    base_url_fingerprint: [u8; 32],
    base_url_len: usize,
}

#[derive(Debug)]
pub(super) struct SharedStyleSourceContents {
    css_text: Arc<str>,
    base_url: Arc<url::Url>,
    css_fingerprint: [u8; 32],
    // Keep only the projections of the detached sheet. Live sheets own their rule trees.
    metadata: OnceLock<SharedStyleSourceMetadata>,
}

#[derive(Debug)]
struct SharedStyleSourceMetadata {
    import_urls: Arc<[url::Url]>,
    font_faces: Arc<[StylesheetFontFaceDescriptor]>,
    may_have_css_lifecycle: bool,
}

#[derive(Debug)]
struct SharedStyleSourceCache {
    entries: IndexMap<SharedStyleSourceCacheKey, Weak<SharedStyleSourceContents>>,
    retained_bytes: usize,
    retained_bytes_limit: usize,
}

pub(super) fn shared_style_source_contents(
    css_text: String,
    base_url: url::Url,
) -> Arc<SharedStyleSourceContents> {
    let key = SharedStyleSourceCacheKey::new(&css_text, &base_url);
    if let Some(cached) = CACHE.lock().lookup(&key, &css_text, &base_url) {
        return cached;
    }

    let source = Arc::new(SharedStyleSourceContents::new(
        css_text.into(),
        base_url,
        key.css_fingerprint,
    ));
    CACHE.lock().insert_or_get(key, source)
}

impl PartialEq for SharedStyleSourceContents {
    fn eq(&self, other: &Self) -> bool {
        self.matches_input(other.css_text(), other.base_url())
    }
}

impl Eq for SharedStyleSourceContents {}

impl Hash for SharedStyleSourceContents {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.css_fingerprint.hash(state);
        self.base_url.hash(state);
    }
}

impl SharedStyleSourceContents {
    fn new(css_text: Arc<str>, base_url: url::Url, css_fingerprint: [u8; 32]) -> Self {
        Self {
            css_text,
            base_url: Arc::new(base_url),
            css_fingerprint,
            metadata: OnceLock::new(),
        }
    }

    pub(super) fn css_text(&self) -> &str {
        self.css_text.as_ref()
    }

    pub(super) fn css_text_handle(&self) -> Arc<str> {
        Arc::clone(&self.css_text)
    }

    pub(super) fn base_url(&self) -> &url::Url {
        self.base_url.as_ref()
    }

    pub(super) fn base_url_handle(&self) -> Arc<url::Url> {
        Arc::clone(&self.base_url)
    }

    pub(super) fn css_fingerprint(&self) -> [u8; 32] {
        self.css_fingerprint
    }

    pub(super) fn may_have_css_lifecycle(&self) -> bool {
        self.metadata().may_have_css_lifecycle
    }

    pub(super) fn font_faces(&self) -> Arc<[StylesheetFontFaceDescriptor]> {
        Arc::clone(&self.metadata().font_faces)
    }

    pub(super) fn import_urls(&self) -> &[url::Url] {
        &self.metadata().import_urls
    }

    pub(super) fn import_urls_handle(&self) -> Arc<[url::Url]> {
        Arc::clone(&self.metadata().import_urls)
    }

    fn matches_input(&self, css_text: &str, base_url: &url::Url) -> bool {
        self.css_text.as_ref() == css_text && self.base_url.as_ref() == base_url
    }

    fn metadata(&self) -> &SharedStyleSourceMetadata {
        self.metadata
            .get_or_init(|| SharedStyleSourceMetadata::parse(self.css_text(), self.base_url()))
    }
}

impl SharedStyleSourceMetadata {
    fn parse(css_text: &str, base_url: &url::Url) -> Self {
        let sheet = moli_css_parse::parse_detached_author_stylesheet_with_stylo(
            css_text,
            base_url,
            style::context::QuirksMode::NoQuirks,
        );
        let imports = moli_css_parse::stylesheet_imports_from_native_with_stylo(&sheet);
        let may_have_css_lifecycle = stylesheet_may_have_css_lifecycle(&sheet);

        // This detached sheet is private to the parse. Move its top-level
        // descriptors after discovery. Live sheets select their own nested rules.
        let mut guard = sheet.shared_lock.write();
        let rules = sheet.contents.write_with(&mut guard).rules.clone();
        let font_faces = std::mem::take(&mut rules.write_with(&mut guard).0)
            .into_iter()
            .filter_map(|rule| {
                let style::stylesheets::CssRule::FontFace(rule) = rule else {
                    return None;
                };
                let descriptors = &mut rule.write_with(&mut guard).descriptors;
                descriptors.font_family.as_ref()?;
                descriptors.src.as_ref()?;
                Some(Arc::new(std::mem::take(descriptors)))
            })
            .collect();

        Self {
            import_urls: imports.urls.into(),
            may_have_css_lifecycle,
            font_faces,
        }
    }
}

impl SharedStyleSourceCacheKey {
    fn new(css_text: &str, base_url: &url::Url) -> Self {
        let base_url = base_url.as_str();
        Self {
            css_fingerprint: StyleSourceKey::css_fingerprint(css_text),
            css_text_len: css_text.len(),
            base_url_fingerprint: fingerprint(base_url),
            base_url_len: base_url.len(),
        }
    }
}

fn fingerprint(value: &str) -> [u8; 32] {
    let mut hasher = Sha256Context::new();
    hasher.update(value.len().to_le_bytes());
    hasher.update(value.as_bytes());
    hasher.finish()
}

impl Default for SharedStyleSourceCache {
    fn default() -> Self {
        Self::with_retained_bytes_limit(RETAINED_BYTES_LIMIT)
    }
}

impl SharedStyleSourceCache {
    fn with_retained_bytes_limit(retained_bytes_limit: usize) -> Self {
        Self {
            entries: IndexMap::new(),
            retained_bytes: 0,
            retained_bytes_limit,
        }
    }

    fn lookup(
        &mut self,
        key: &SharedStyleSourceCacheKey,
        css_text: &str,
        base_url: &url::Url,
    ) -> Option<Arc<SharedStyleSourceContents>> {
        let cached = self.remove_entry(key)?.upgrade()?;
        if !cached.matches_input(css_text, base_url) {
            return None;
        }
        self.insert_entry(*key, Arc::downgrade(&cached));
        Some(cached)
    }

    fn insert_or_get(
        &mut self,
        key: SharedStyleSourceCacheKey,
        source: Arc<SharedStyleSourceContents>,
    ) -> Arc<SharedStyleSourceContents> {
        if let Some(cached) = self.lookup(&key, source.css_text(), source.base_url()) {
            return cached;
        }
        if ENTRY_RETAINED_BYTES > self.retained_bytes_limit {
            return source;
        }
        self.insert_entry(key, Arc::downgrade(&source));
        self.evict_to_budget();
        source
    }

    fn insert_entry(
        &mut self,
        key: SharedStyleSourceCacheKey,
        source: Weak<SharedStyleSourceContents>,
    ) {
        self.retained_bytes = self.retained_bytes.saturating_add(ENTRY_RETAINED_BYTES);
        let replaced = self.entries.insert(key, source);
        debug_assert!(
            replaced.is_none(),
            "cache entry must be removed before insert"
        );
    }

    fn remove_entry(
        &mut self,
        key: &SharedStyleSourceCacheKey,
    ) -> Option<Weak<SharedStyleSourceContents>> {
        let entry = self.entries.shift_remove(key)?;
        self.retained_bytes = self.retained_bytes.saturating_sub(ENTRY_RETAINED_BYTES);
        Some(entry)
    }

    fn evict_to_budget(&mut self) {
        let previous_len = self.entries.len();
        self.entries.retain(|_, source| source.strong_count() > 0);
        let removed = previous_len.saturating_sub(self.entries.len());
        self.retained_bytes = self
            .retained_bytes
            .saturating_sub(removed.saturating_mul(ENTRY_RETAINED_BYTES));

        while self.retained_bytes > self.retained_bytes_limit {
            let Some((_, _)) = self.entries.shift_remove_index(0) else {
                break;
            };
            self.retained_bytes = self.retained_bytes.saturating_sub(ENTRY_RETAINED_BYTES);
        }
    }
}

// Logical bytes retained solely by the fixed-size weak index. Shared CSS text
// and metadata are owner-held and therefore are not released by cache eviction.
const ENTRY_RETAINED_BYTES: usize = size_of::<SharedStyleSourceCacheKey>()
    + size_of::<Weak<SharedStyleSourceContents>>()
    + 2 * size_of::<usize>();

#[cfg(test)]
mod tests {
    use super::*;
    use style_traits::ToCss;

    fn test_source(
        css_text: &str,
        base_url: &str,
    ) -> (
        SharedStyleSourceCacheKey,
        Arc<SharedStyleSourceContents>,
        url::Url,
    ) {
        let base_url = url::Url::parse(base_url).expect("valid test base URL");
        let key = SharedStyleSourceCacheKey::new(css_text, &base_url);
        let source = Arc::new(SharedStyleSourceContents::new(
            css_text.into(),
            base_url.clone(),
            key.css_fingerprint,
        ));
        (key, source, base_url)
    }

    #[test]
    fn weak_cache_does_not_keep_source_contents_alive() {
        let mut cache = SharedStyleSourceCache::with_retained_bytes_limit(ENTRY_RETAINED_BYTES);
        let css_text = ".probe { color: red; }";
        let (key, source, base_url) = test_source(css_text, "https://weak-cache.test/style.css");
        let weak_source = Arc::downgrade(&source);

        let retained = cache.insert_or_get(key, source);
        assert!(retained.metadata.get().is_none());
        assert!(retained.font_faces().is_empty());
        assert!(retained.metadata.get().is_some());
        assert_eq!(cache.entries.len(), 1);
        assert_eq!(cache.retained_bytes, ENTRY_RETAINED_BYTES);
        drop(retained);

        assert!(weak_source.upgrade().is_none());
        assert!(cache.lookup(&key, css_text, &base_url).is_none());
        assert!(cache.entries.is_empty());
        assert_eq!(cache.retained_bytes, 0);
    }

    #[test]
    fn weak_cache_evicts_oldest_index_to_byte_budget() {
        let mut cache = SharedStyleSourceCache::with_retained_bytes_limit(2 * ENTRY_RETAINED_BYTES);
        let first = test_source(".first {}", "https://byte-cache.test/first.css");
        let second = test_source(".second {}", "https://byte-cache.test/second.css");
        let third = test_source(".third {}", "https://byte-cache.test/third.css");

        let retained_sources = [
            cache.insert_or_get(first.0, Arc::clone(&first.1)),
            cache.insert_or_get(second.0, Arc::clone(&second.1)),
            cache.insert_or_get(third.0, Arc::clone(&third.1)),
        ];

        assert_eq!(retained_sources.len(), 3);
        assert!(!cache.entries.contains_key(&first.0));
        assert!(cache.entries.contains_key(&second.0));
        assert!(cache.entries.contains_key(&third.0));
        assert_eq!(cache.entries.len(), 2);
        assert_eq!(cache.retained_bytes, 2 * ENTRY_RETAINED_BYTES);
        assert!(cache.retained_bytes <= cache.retained_bytes_limit);
    }

    #[test]
    fn weak_cache_checks_full_input_after_fingerprint_hit() {
        let mut cache = SharedStyleSourceCache::with_retained_bytes_limit(ENTRY_RETAINED_BYTES);
        let first = test_source(".first {}", "https://collision.test/first.css");
        let second = test_source(".second {}", "https://collision.test/second.css");

        let retained_first = cache.insert_or_get(first.0, Arc::clone(&first.1));
        let retained_second = cache.insert_or_get(first.0, Arc::clone(&second.1));

        assert!(Arc::ptr_eq(&retained_first, &first.1));
        assert!(Arc::ptr_eq(&retained_second, &second.1));
        assert!(!Arc::ptr_eq(&retained_second, &first.1));
        assert!(
            cache
                .lookup(&first.0, first.1.css_text(), &first.2)
                .is_none()
        );
    }

    #[test]
    fn text_sources_share_imports_lifecycle_and_top_level_faces_in_either_order() {
        for fonts_first in [false, true] {
            let (_, source, _) = test_source(
                r#"@import "other.css";
                   @font-face { font-family: Top; src: local("Top"); }
                   @media all {
                       @font-face { font-family: Nested; src: local("Nested"); }
                   }"#,
                "https://fonts.test/path/style.css",
            );
            assert!(source.metadata.get().is_none());
            if fonts_first {
                assert_eq!(source.font_faces().len(), 1);
            } else {
                assert_eq!(source.import_urls().len(), 1);
            }
            let metadata = source.metadata.get().unwrap();
            assert_eq!(
                metadata.import_urls[0].as_str(),
                "https://fonts.test/path/other.css"
            );
            assert!(source.may_have_css_lifecycle());
            assert!(Arc::ptr_eq(
                &metadata.import_urls,
                &source.import_urls_handle()
            ));
            assert!(Arc::ptr_eq(&metadata.font_faces, &source.font_faces()));
            assert_eq!(metadata.font_faces.len(), 1);
            assert_eq!(
                metadata.font_faces[0]
                    .font_family
                    .as_ref()
                    .unwrap()
                    .name
                    .to_string(),
                "Top"
            );
        }
    }

    #[test]
    fn reading_fonts_first_keeps_lifecycle_without_imports() {
        let (_, source, _) = test_source(
            "@media all { .probe { animation: pulse 1s; } }",
            "https://animation.test/style.css",
        );
        assert!(source.font_faces().is_empty());
        assert!(source.import_urls().is_empty());
        assert!(source.may_have_css_lifecycle());
    }

    #[test]
    fn css_font_face_parser_uses_cssparser_rule_boundaries() {
        let (_, source, _) = test_source(
            r#"
            .ignored { content: "@font-face { font-family: Bad; src: url(bad.woff2); }"; }
            @font-face {
                font-family: "A; B";
                src: url("data:font/woff2;base64;a;b");
            }
            @FONT-FACE {
                font-family: CaseFace;
                src: local("Case Face");
            }
            "#,
            "https://fonts.test/style.css",
        );
        let entries = source.font_faces();

        assert_eq!(entries.len(), 2);
        assert!(!source.may_have_css_lifecycle());
        assert_eq!(
            entries[0].font_family.as_ref().unwrap().name.to_string(),
            "A; B"
        );
        assert_eq!(
            entries[0].src.as_ref().unwrap().to_css_string(),
            r#"url("data:font/woff2;base64;a;b")"#
        );
        assert_eq!(
            entries[1].font_family.as_ref().unwrap().name.to_string(),
            "CaseFace"
        );
        assert_eq!(
            entries[1].src.as_ref().unwrap().to_css_string(),
            r#"local("Case Face")"#
        );
    }

    #[test]
    fn css_font_face_parser_filters_invalid_and_incomplete_faces() {
        let (_, source, _) = test_source(
            r#"
            @font-face { font-family: serif; src: url(generic.woff2); }
            @font-face { font-family: MissingSource; }
            @font-face { src: url(missing-family.woff2); }
            @font-face { font-family: Valid; src: url(valid.woff2); }
            "#,
            "https://fonts.test/style.css",
        );
        let entries = source.font_faces();

        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0].font_family.as_ref().unwrap().name.to_string(),
            "Valid"
        );
        assert_eq!(
            entries[0].src.as_ref().unwrap().to_css_string(),
            r#"url("valid.woff2")"#
        );
    }
}
