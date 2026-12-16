use url::Url;

use crate::helpers::normalize_module_specifier;
use crate::types::{ImportMapRegistryState, ResolvedModuleRecord};

impl ImportMapRegistryState {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn register_import_map(
        &mut self,
        source: &str,
        base_url: &Url,
    ) -> std::result::Result<(), String> {
        self.import_map
            .register_from_json(source, base_url, &self.resolved_module_set)?;
        Ok(())
    }

    /// Merge a single freshly allocated URL using the same rules as an import
    /// map. The caller can release the URL when an earlier mapping wins.
    pub fn register_inline_module(&mut self, specifier: &str, url: &str, base_url: &Url) -> bool {
        let source = serde_json::json!({"imports": { (specifier): url }});
        if self
            .register_import_map(&source.to_string(), base_url)
            .is_err()
        {
            return false;
        }
        // Resolving here would incorrectly add the declaration to the set of
        // already resolved modules, preventing later scoped mappings.
        let (key, _) = normalize_module_specifier(specifier, base_url);
        self.import_map.inner.imports().entries().any(|entry| {
            entry.key == key && entry.value.is_some_and(|target| target.as_str() == url)
        })
    }

    pub fn resolve_module_specifier(
        &mut self,
        specifier: &str,
        base_url: &Url,
    ) -> std::result::Result<Url, String> {
        let (normalized_specifier, as_url) = normalize_module_specifier(specifier, base_url);
        let resolved = self
            .import_map
            .resolve(specifier, base_url)?
            .expect("import_map::ImportMap::resolve should return a URL or an error");
        self.record_resolved_module(base_url, &normalized_specifier, as_url.as_ref());
        Ok(resolved)
    }

    pub fn resolve_module_integrity(&self, url: &Url) -> Option<String> {
        self.import_map.resolve_integrity(url)
    }

    fn record_resolved_module(
        &mut self,
        base_url: &Url,
        normalized_specifier: &str,
        specifier_url: Option<&Url>,
    ) {
        let record = ResolvedModuleRecord {
            base_url: base_url.as_str().to_owned(),
            normalized_specifier: normalized_specifier.to_owned(),
            specifier_url: specifier_url.cloned(),
        };
        if self.resolved_module_keys.insert(record.clone()) {
            self.resolved_module_set.push(record);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_registration_respects_normalized_keys_and_earlier_mappings() {
        let mut registry = ImportMapRegistryState::default();
        let base = Url::parse("https://example.test/dir/page.html").unwrap();
        let first = "blob:https://example.test/first";
        let second = "blob:https://example.test/second";
        assert!(registry.register_inline_module("./style", first, &base));
        assert!(!registry.register_inline_module("/dir/style", second, &base));
        assert_eq!(
            registry
                .resolve_module_specifier("./style", &base)
                .unwrap()
                .as_str(),
            first
        );
        registry.reset();
        assert!(registry.register_inline_module("./style", second, &base));
    }

    #[test]
    fn registering_an_inline_module_does_not_freeze_later_scopes() {
        let mut registry = ImportMapRegistryState::default();
        let base = Url::parse("https://example.test/dir/page.html").unwrap();
        let url = "blob:https://example.test/inline";
        assert!(registry.register_inline_module("theme", url, &base));
        assert!(registry.resolved_module_set.is_empty());
        registry
            .register_import_map(r#"{"scopes":{"./":{"theme":"./scoped.css"}}}"#, &base)
            .unwrap();
        assert_eq!(
            registry.resolve_module_specifier("theme", &base).unwrap(),
            base.join("scoped.css").unwrap()
        );
        let outside = base.join("/outside.html").unwrap();
        assert_eq!(
            registry
                .resolve_module_specifier("theme", &outside)
                .unwrap()
                .as_str(),
            url
        );
    }
}
