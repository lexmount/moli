use std::{collections::HashSet, sync::atomic::AtomicBool};

use cssparser::SourceLocation;
use style::{
    context::QuirksMode,
    media_queries::MediaList,
    servo_arc::Arc,
    shared_lock::{DeepCloneWithLock, Locked, SharedRwLock, SharedRwLockReadGuard},
    stylesheets::{
        AllowImportRules, CssRule, NestedDeclarationsRule, Origin, Stylesheet, StylesheetContents,
        StylesheetInDocument, StylesheetLoader, UrlExtraData,
        import_rule::{ImportLayer, ImportRule, ImportSheet, ImportSupportsCondition},
    },
    values::CssUrl,
};
use url::Url;

use crate::CssNativeStylesheet;

/// Accepts native import rules during parsing. The resource owner schedules
/// requests and replaces accepted placeholders with their response sheets.
pub struct StylesheetImportPlaceholderLoader;

impl StylesheetLoader for StylesheetImportPlaceholderLoader {
    fn request_stylesheet(
        &self,
        url: CssUrl,
        location: SourceLocation,
        lock: &SharedRwLock,
        media: Arc<Locked<MediaList>>,
        supports: Option<ImportSupportsCondition>,
        layer: ImportLayer,
    ) -> Arc<Locked<ImportRule>> {
        let stylesheet = match url.url() {
            Some(base) if supports.as_ref().is_none_or(|condition| condition.enabled) => {
                let contents = StylesheetContents::from_str(
                    "",
                    UrlExtraData::from(base.as_ref().clone()),
                    Origin::Author,
                    lock,
                    None,
                    None,
                    QuirksMode::NoQuirks,
                    AllowImportRules::No,
                    None,
                );
                ImportSheet::new(Arc::new(Stylesheet {
                    contents: lock.wrap(contents),
                    shared_lock: lock.clone(),
                    media,
                    disabled: AtomicBool::new(false),
                }))
            }
            _ => ImportSheet::new_refused(),
        };
        Arc::new(lock.wrap(ImportRule {
            url,
            stylesheet,
            supports,
            layer,
            source_location: location,
        }))
    }
}

pub fn parse_detached_author_stylesheet_with_stylo(
    css_text: &str,
    base_url: &Url,
    quirks_mode: QuirksMode,
) -> CssNativeStylesheet {
    crate::stylo_stylesheet::ensure_stylo_cssom_parsing_prefs();
    let lock = SharedRwLock::new();
    let media = Arc::new(lock.wrap(MediaList::empty()));
    Arc::new(Stylesheet::from_str(
        css_text,
        UrlExtraData::from(base_url.clone()),
        Origin::Author,
        media,
        lock,
        Some(&StylesheetImportPlaceholderLoader),
        None,
        quirks_mode,
        AllowImportRules::Yes,
    ))
}

/// Copies a parsed response into the installing author's lock domain, including
/// the import placeholders and nested declaration blocks that Stylo's clone
/// can leave attached to the background parse lock.
pub fn clone_detached_stylesheet_contents_with_stylo(
    stylesheet: &Stylesheet,
    lock: &SharedRwLock,
) -> Arc<StylesheetContents> {
    let (contents, imports, nested_declarations) = {
        let guard = stylesheet.shared_lock.read();
        let original = stylesheet.contents(&guard);
        let imports = native_stylesheet_import_rules(original.rules(&guard))
            .filter_map(|(index, rule)| {
                let rule = rule.read_with(&guard);
                let child = rule.stylesheet.as_sheet()?;
                let child_contents = child.contents(&guard);
                debug_assert!(child_contents.rules(&guard).is_empty());
                let child = Stylesheet {
                    contents: lock.wrap(child_contents.deep_clone(lock, None, &guard)),
                    shared_lock: lock.clone(),
                    media: Arc::new(lock.wrap(child.media.read_with(&guard).clone())),
                    disabled: AtomicBool::new(false),
                };
                Some((
                    index,
                    CssRule::Import(Arc::new(lock.wrap(ImportRule {
                        url: rule.url.clone(),
                        stylesheet: ImportSheet::new(Arc::new(child)),
                        supports: rule.supports.clone(),
                        layer: rule.layer.clone(),
                        source_location: rule.source_location,
                    }))),
                ))
            })
            .collect::<Vec<_>>();
        let contents = original.deep_clone(lock, None, &guard);
        let target_guard = lock.read();
        let mut nested_declarations = Vec::new();
        collect_nested_declaration_copies(
            original.rules(&guard),
            contents.rules(&target_guard),
            &guard,
            &target_guard,
            lock,
            &mut nested_declarations,
        );
        (contents, imports, nested_declarations)
    };
    if !imports.is_empty() || !nested_declarations.is_empty() {
        let mut guard = lock.write();
        let rules = &mut contents.rules.write_with(&mut guard).0;
        for (index, rule) in imports {
            rules[index] = rule;
        }
        for (rule, declaration) in nested_declarations {
            *rule.write_with(&mut guard) = declaration;
        }
    }
    contents
}

fn collect_nested_declaration_copies(
    original: &[CssRule],
    copied: &[CssRule],
    original_guard: &SharedRwLockReadGuard<'_>,
    copied_guard: &SharedRwLockReadGuard<'_>,
    lock: &SharedRwLock,
    replacements: &mut Vec<(Arc<Locked<NestedDeclarationsRule>>, NestedDeclarationsRule)>,
) {
    for (original, copied) in original.iter().zip(copied) {
        match (original, copied) {
            (CssRule::NestedDeclarations(original), CssRule::NestedDeclarations(copied)) => {
                let original = original.read_with(original_guard);
                // Stylo clones the rule wrapper but can share its declaration block.
                if Arc::ptr_eq(&original.block, &copied.read_with(copied_guard).block) {
                    replacements.push((
                        copied.clone(),
                        original.deep_clone_with_lock(lock, original_guard),
                    ));
                }
            }
            // Detached imports are empty placeholders and are replaced separately.
            (CssRule::Import(_), _) => {}
            _ => collect_nested_declaration_copies(
                original.children(original_guard),
                copied.children(copied_guard),
                original_guard,
                copied_guard,
                lock,
                replacements,
            ),
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct StylesheetImports {
    pub has_import_rules: bool,
    pub has_invalid_url: bool,
    pub urls: Vec<Url>,
}

/// Stylo keeps imports in the initial rule sequence, alongside layer statements.
pub fn native_stylesheet_import_rules(
    rules: &[CssRule],
) -> impl Iterator<Item = (usize, &Arc<Locked<ImportRule>>)> {
    rules
        .iter()
        .take_while(|rule| matches!(rule, CssRule::Import(_) | CssRule::LayerStatement(_)))
        .enumerate()
        .filter_map(|(index, rule)| match rule {
            CssRule::Import(rule) => Some((index, rule)),
            _ => None,
        })
}

/// Discover requests from Stylo's top-level import rules. Keep the first URL
/// for each fragment-independent fetch identity in source order.
pub fn stylesheet_imports_from_native_with_stylo(stylesheet: &Stylesheet) -> StylesheetImports {
    let guard = stylesheet.shared_lock.read();
    let mut imports = StylesheetImports::default();
    let mut identities = HashSet::new();
    for (_, rule) in native_stylesheet_import_rules(stylesheet.contents(&guard).rules(&guard)) {
        imports.has_import_rules = true;
        let rule = rule.read_with(&guard);
        if rule
            .supports
            .as_ref()
            .is_some_and(|condition| !condition.enabled)
        {
            continue;
        }
        let Some(url) = rule.url.url() else {
            imports.has_invalid_url = true;
            continue;
        };
        if matches!(rule.stylesheet, ImportSheet::Refused) {
            continue;
        }
        let mut identity = url.as_ref().clone();
        identity.set_fragment(None);
        if identities.insert(identity) {
            imports.urls.push(url.as_ref().clone());
        }
    }
    imports
}

pub fn stylesheet_import_urls_with_stylo(css_text: &str, base_url: &Url) -> Vec<Url> {
    let stylesheet =
        parse_detached_author_stylesheet_with_stylo(css_text, base_url, QuirksMode::NoQuirks);
    stylesheet_imports_from_native_with_stylo(&stylesheet).urls
}

#[cfg(test)]
mod tests {
    use super::*;
    use style::shared_lock::ToCssWithGuard;

    #[test]
    fn detached_stylesheet_clone_preserves_nested_declarations() {
        let base = Url::parse("https://example.test/").unwrap();
        let stylesheet = parse_detached_author_stylesheet_with_stylo(
            r#"@import "child.css" screen;
               @layer theme {
                   .target {
                       & .child { color: blue; }
                       color: red;
                   }
               }"#,
            &base,
            QuirksMode::NoQuirks,
        );
        let lock = SharedRwLock::new();
        let copy = clone_detached_stylesheet_contents_with_stylo(&stylesheet, &lock);
        let (original, copied) = {
            let original_guard = stylesheet.shared_lock.read();
            let guard = lock.read();
            let original = &stylesheet.contents(&original_guard).rules(&original_guard)[1];
            let copied = &copy.rules(&guard)[1];
            assert_eq!(
                copied.to_css_string(&guard),
                original.to_css_string(&original_guard)
            );
            let declaration_block = |rule: &CssRule, guard: &_| {
                let style_rule = &rule.children(guard)[0];
                let CssRule::NestedDeclarations(rule) = &style_rule.children(guard)[1] else {
                    panic!("expected a nested declarations rule");
                };
                rule.read_with(guard).block.clone()
            };
            (
                declaration_block(original, &original_guard),
                declaration_block(copied, &guard),
            )
        };
        *copied.write_with(&mut lock.write()) = Default::default();
        assert!(copied.read_with(&lock.read()).is_empty());
        assert!(
            !original
                .read_with(&stylesheet.shared_lock.read())
                .is_empty()
        );
    }

    #[test]
    fn discovers_native_imports_in_rule_order_and_resolves_the_parser_base() {
        let base = Url::parse("https://example.test/processing/").unwrap();
        let urls = stylesheet_import_urls_with_stylo(
            r#"@charset "utf-8";
               @layer reset, theme;
               @IM\50 ORT "root.css#a" layer(theme);
               @import url("root.css#b");
               @import url("../other.css") print;
               .target { content: '@import "literal.css";' }
               @import url("too-late.css");
               @media screen { @import url("nested.css"); }"#,
            &base,
        );
        assert_eq!(
            urls,
            [
                base.join("root.css#a").unwrap(),
                base.join("../other.css").unwrap(),
            ]
        );
    }

    #[test]
    fn native_imports_distinguish_refused_supports_and_invalid_urls() {
        let base = Url::parse("https://example.test/").unwrap();
        let parse_imports =
            |css| {
                stylesheet_imports_from_native_with_stylo(
                    &parse_detached_author_stylesheet_with_stylo(css, &base, QuirksMode::NoQuirks),
                )
            };
        assert_eq!(
            parse_imports(r#"@import "http://[" supports(unknown-property: impossible);"#),
            StylesheetImports {
                has_import_rules: true,
                ..StylesheetImports::default()
            }
        );
        assert_eq!(
            parse_imports(r#"@import "http://["; @import "valid.css" supports(display: block);"#),
            StylesheetImports {
                has_import_rules: true,
                has_invalid_url: true,
                urls: vec![base.join("valid.css").unwrap()],
            }
        );
    }
}
