// SPDX-License-Identifier: MIT OR Apache-2.0

//! Browser-compatible system font family substitutions for Fontique collections.
//!
//! Native matching supplies candidates; the matching policy accepts only exact
//! names, configured renames, and known metric-compatible replacements. An
//! unrelated best-effort match leaves the requested name unchanged so the caller
//! can try the next CSS family. Font list ordering, downloadable fonts, shaping,
//! and glyph fallback remain with the caller.

use std::collections::HashMap;

use fontique::{Collection, CollectionOptions};

mod metrics;
pub use metrics::FaceMetrics;

#[cfg(any(
    test,
    all(target_os = "linux", not(target_env = "ohos")),
    target_os = "freebsd"
))]
mod matching;

#[cfg(any(
    all(target_os = "linux", not(target_env = "ohos")),
    target_os = "freebsd"
))]
#[path = "fontconfig.rs"]
mod platform;

#[cfg(all(target_os = "ios", target_arch = "aarch64", target_abi = ""))]
mod ios;
#[cfg(all(target_os = "ios", target_arch = "aarch64", target_abi = ""))]
pub use ios::native_outline_font_name;

#[cfg(target_env = "ohos")]
mod ohos;
#[cfg(target_env = "ohos")]
pub use ohos::ohos_system_font_data;

/// Creates a per-document font collection using the platform's system fonts when requested.
pub fn font_collection(system_fonts: bool) -> Collection {
    #[cfg(target_env = "ohos")]
    if system_fonts {
        return ohos::SYSTEM_FONTS.clone();
    }

    let collection = Collection::new(CollectionOptions {
        shared: false,
        system_fonts,
    });
    #[cfg(any(
        target_os = "macos",
        all(target_os = "ios", target_arch = "aarch64", target_abi = "")
    ))]
    if system_fonts {
        let mut collection = collection;
        #[cfg(target_os = "macos")]
        prefer_macos_monospace(&mut collection);
        #[cfg(target_os = "ios")]
        ios::prefer_pingfang(&mut collection);
        return collection;
    }
    collection
}

// Chromium's macOS fixed font is Menlo. Fontique searches collection preferences
// before Core Text's generic families, so Courier remains available for fallback.
#[cfg(any(test, target_os = "macos"))]
fn prefer_macos_monospace(collection: &mut Collection) {
    if let Some(menlo) = collection.family_id("Menlo") {
        collection.set_generic_families(fontique::GenericFamily::Monospace, std::iter::once(menlo));
    }
}

/// Caches named-family substitutions for one font collection.
///
/// Create the resolver before registering downloadable fonts: the initial
/// snapshot limits native candidates to system families. Existing collection
/// families take precedence over platform substitutions. Recreate the resolver
/// when rebuilding the collection; invalidate substitutions when adding fonts
/// after a cached lookup.
pub struct SystemFontFamilyResolver {
    system_families: HashMap<String, String>,
    substitutions: HashMap<String, Option<String>>,
    #[cfg(test)]
    family_lookup_count: usize,
}

impl SystemFontFamilyResolver {
    /// Clears cached matches after font arrival without rescanning system families.
    pub fn invalidate_substitutions(&mut self) {
        self.substitutions.clear();
    }

    /// Snapshots the collection's system family names without performing matching.
    pub fn new(collection: &mut Collection) -> Self {
        let system_families = collection
            .family_names()
            .map(|name| (normalized_family_name(name), name.to_owned()))
            .collect();
        Self {
            system_families,
            substitutions: HashMap::new(),
            #[cfg(test)]
            family_lookup_count: 0,
        }
    }

    /// Returns an accepted replacement for a named CSS family.
    ///
    /// `None` means to preserve the requested name: either the collection already
    /// knows it, or no acceptable replacement exists. This does not establish
    /// whether a family is installed. Generic CSS families bypass this method.
    /// Both replacements and unchanged results are cached case-insensitively.
    pub fn substitute_family(
        &mut self,
        collection: &mut Collection,
        family: &str,
    ) -> Option<String> {
        let key = normalized_family_name(family);
        if let Some(cached) = self.substitutions.get(&key) {
            return cached.clone();
        }
        #[cfg(test)]
        {
            self.family_lookup_count = self.family_lookup_count.saturating_add(1);
        }
        if collection.family_id(family).is_some() {
            self.substitutions.insert(key, None);
            return None;
        }
        self.resolve_missing_family(family)
    }

    fn resolve_missing_family(&mut self, family: &str) -> Option<String> {
        let key = normalized_family_name(family);
        if let Some(cached) = self.substitutions.get(&key) {
            return cached.clone();
        }
        let substitution = platform::match_family(family, &self.system_families);
        self.substitutions.insert(key, substitution.clone());
        substitution
    }
}

fn normalized_family_name(name: &str) -> String {
    name.chars().flat_map(char::to_lowercase).collect()
}

#[cfg(not(any(
    all(target_os = "linux", not(target_env = "ohos")),
    target_os = "freebsd"
)))]
mod platform {
    pub(super) fn match_family(
        _family: &str,
        _available_families: &std::collections::HashMap<String, String>,
    ) -> Option<String> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_monospace_prefers_available_menlo_without_changing_ui_fonts() {
        use fontique::{Blob, FontInfoOverride, GenericFamily};

        let font = Blob::new(std::sync::Arc::new(
            include_bytes!("../tests/fixtures/moli-ahem.ttf").as_slice(),
        ));
        let register = |collection: &mut Collection, name| {
            collection.register_fonts(
                font.clone(),
                Some(FontInfoOverride {
                    family_name: Some(name),
                    ..Default::default()
                }),
            )[0]
            .0
        };
        let mut collection = font_collection(false);
        let ui = register(&mut collection, "System Font");
        let courier = register(&mut collection, "Courier");
        collection.set_generic_families(GenericFamily::SystemUi, std::iter::once(ui));
        collection.set_generic_families(GenericFamily::Monospace, std::iter::once(courier));
        prefer_macos_monospace(&mut collection);
        assert_eq!(
            collection.generic_families(GenericFamily::Monospace).next(),
            Some(courier)
        );

        let menlo = register(&mut collection, "Menlo");
        prefer_macos_monospace(&mut collection);
        assert_eq!(
            collection.generic_families(GenericFamily::Monospace).next(),
            Some(menlo)
        );
        assert_eq!(
            collection.generic_families(GenericFamily::SystemUi).next(),
            Some(ui)
        );
        assert_eq!(collection.family_id("Courier"), Some(courier));
    }

    #[test]
    fn font_arrival_clears_substitutions_but_preserves_the_platform_inventory() {
        let mut resolver = SystemFontFamilyResolver {
            system_families: HashMap::from([("fallback".to_owned(), "Fallback".to_owned())]),
            substitutions: HashMap::from([
                ("arriving".to_owned(), Some("Fallback".to_owned())),
                ("missing".to_owned(), None),
            ]),
            family_lookup_count: 2,
        };
        resolver.invalidate_substitutions();
        assert!(resolver.substitutions.is_empty());
        assert_eq!(resolver.system_families["fallback"], "Fallback");
        assert_eq!(resolver.family_lookup_count, 2);
    }

    #[test]
    fn successful_family_lookup_is_cached() {
        let mut collection = font_collection(true);
        let family = collection
            .family_names()
            .next()
            .expect("the system font collection should expose at least one family")
            .to_owned();
        let mut resolver = SystemFontFamilyResolver::new(&mut collection);

        for _ in 0..2 {
            assert_eq!(resolver.substitute_family(&mut collection, &family), None);
        }

        assert_eq!(
            resolver.family_lookup_count, 1,
            "a known family must not rebuild Fontique's normalized lookup key"
        );
    }

    #[test]
    fn missing_family_lookup_is_cached_without_replacing_the_css_fallback() {
        let mut collection = font_collection(true);
        let mut resolver = SystemFontFamilyResolver::new(&mut collection);
        let family = "__moli_missing_font_family_cache_3bb2__";
        for _ in 0..2 {
            assert_eq!(resolver.substitute_family(&mut collection, family), None);
        }
        assert_eq!(resolver.family_lookup_count, 1);
    }

    #[cfg(any(
        all(target_os = "linux", not(target_env = "ohos")),
        target_os = "freebsd"
    ))]
    #[test]
    fn fontconfig_aliases_do_not_convert_an_unknown_family_to_default_sans() {
        let mut collection = font_collection(true);
        let mut resolver = SystemFontFamilyResolver::new(&mut collection);
        assert_eq!(
            resolver.resolve_missing_family("__moli_another_missing_family_92a6__"),
            None
        );

        if resolver
            .system_families
            .contains_key(&normalized_family_name("Liberation Sans"))
        {
            assert_eq!(
                resolver.resolve_missing_family("Arial").as_deref(),
                Some("Liberation Sans")
            );
        }
    }
}
