use std::{collections::HashSet, sync::atomic::AtomicBool};

use cssparser::SourceLocation;
use style::{
    context::QuirksMode,
    media_queries::MediaList,
    servo_arc::Arc,
    shared_lock::{Locked, SharedRwLock},
    stylesheets::{
        AllowImportRules, CssRule, Origin, Stylesheet, StylesheetContents, StylesheetInDocument,
        StylesheetLoader, UrlExtraData,
        import_rule::{ImportModifiers, ImportRule, ImportSheet},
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
        modifiers: ImportModifiers,
    ) -> Arc<Locked<ImportRule>> {
        let ImportModifiers {
            layer,
            scope,
            supports,
        } = modifiers;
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
            scope,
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

/// Copies a parsed response into the installing author's lock domain. Its
/// import placeholders have media lists of their own, so they must move with
/// the rules rather than retaining locks from the background parse.
pub fn clone_detached_stylesheet_contents_with_stylo(
    stylesheet: &Stylesheet,
    lock: &SharedRwLock,
) -> Arc<StylesheetContents> {
    let (contents, imports) = {
        let guard = stylesheet.shared_lock.read();
        let contents = stylesheet.contents(&guard);
        let imports = native_stylesheet_import_rules(contents.rules(&guard))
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
                        scope: rule.scope.clone(),
                        source_location: rule.source_location,
                    }))),
                ))
            })
            .collect::<Vec<_>>();
        (contents.deep_clone(lock, None, &guard), imports)
    };
    if !imports.is_empty() {
        let mut guard = lock.write();
        let rules = &mut contents.rules.write_with(&mut guard).0;
        for (index, rule) in imports {
            rules[index] = rule;
        }
    }
    contents
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct StylesheetImports {
    pub has_import_rules: bool,
    pub has_invalid_url: bool,
    pub urls: Vec<Url>,
}

/// Layer statements and named support conditions may precede imports.
/// Retain the original indices when walking this prelude for lock migration.
pub fn native_stylesheet_import_rules(
    rules: &[CssRule],
) -> impl Iterator<Item = (usize, &Arc<Locked<ImportRule>>)> {
    rules
        .iter()
        .take_while(|rule| {
            matches!(
                rule,
                CssRule::Import(_) | CssRule::LayerStatement(_) | CssRule::SupportsCondition(_)
            )
        })
        .enumerate()
        .filter_map(|(index, rule)| match rule {
            CssRule::Import(rule) => Some((index, rule)),
            _ => None,
        })
}

/// Resource identity shared by stylesheet imports whose URLs differ only by a fragment.
pub fn stylesheet_import_url_identity(url: &Url) -> Url {
    let mut identity = url.clone();
    identity.set_fragment(None);
    identity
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
        if identities.insert(stylesheet_import_url_identity(url.as_ref())) {
            imports.urls.push(url.as_ref().clone());
        }
    }
    imports
}

/// Build a detached tree only if import discovery may need one. An import
/// at-keyword must start with a literal '@' followed by i, I or an escape.
/// Leave every possible match (including comments and strings) to Stylo.
/// A leaf without a detached tree is parsed in its author's lock on a
/// contents-cache miss, avoiding both a redundant parse and lock migration.
pub fn parse_for_import_discovery_with_stylo(
    css_text: &str,
    base_url: &Url,
    quirks_mode: QuirksMode,
) -> Option<CssNativeStylesheet> {
    css_text
        .split('@')
        .skip(1)
        .any(|tail| matches!(tail.as_bytes().first(), Some(b'i' | b'I' | b'\\')))
        .then(|| parse_detached_author_stylesheet_with_stylo(css_text, base_url, quirks_mode))
}

pub fn stylesheet_import_urls_with_stylo(css_text: &str, base_url: &Url) -> Vec<Url> {
    parse_for_import_discovery_with_stylo(css_text, base_url, QuirksMode::NoQuirks)
        .map(|sheet| stylesheet_imports_from_native_with_stylo(&sheet).urls)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use style::shared_lock::ToCssWithGuard;

    #[test]
    fn import_discovery_skips_leaves_but_accepts_escaped_at_keywords() {
        let base = Url::parse("https://example.test/").unwrap();
        for css in ["", "b { color: red }", "@media all { .x { color: blue } }"] {
            assert!(
                parse_for_import_discovery_with_stylo(css, &base, QuirksMode::Quirks).is_none()
            );
        }
        for keyword in ["@import", "@IMPORT", r"@\69mport", r"@I\4d PORT"] {
            let css = format!(r#"@layer a; {keyword} "leaf.css";"#);
            assert_eq!(
                stylesheet_import_urls_with_stylo(&css, &base),
                [base.join("leaf.css").unwrap()]
            );
        }
        let css = r#"/* @import "ignored.css"; */ body { content: "@import" }"#;
        assert!(stylesheet_import_urls_with_stylo(css, &base).is_empty());
    }

    #[test]
    fn import_modifiers_survive_after_dropping_the_original_stylesheet() {
        let base = Url::parse("https://example.test/").unwrap();
        let lock = SharedRwLock::new();
        let copy = {
            let stylesheet = parse_detached_author_stylesheet_with_stylo(
                r#"@import "basic.css" layer;
                   @import "screen.css" layer(theme.colors) supports((display: block)) screen;
                   @import "print.css" print;"#,
                &base,
                QuirksMode::NoQuirks,
            );
            clone_detached_stylesheet_contents_with_stylo(&stylesheet, &lock)
        };
        let guard = lock.read();
        let serialized: Vec<_> = copy
            .rules(&guard)
            .iter()
            .map(|rule| rule.to_css_string(&guard))
            .collect();
        assert_eq!(
            serialized,
            [
                r#"@import url("basic.css") layer;"#,
                r#"@import url("screen.css") layer(theme.colors) supports((display: block)) screen;"#,
                r#"@import url("print.css") print;"#,
            ]
        );
    }

    #[test]
    fn named_supports_conditions_keep_import_discovery_open() {
        let base = Url::parse("https://example.test/").unwrap();
        let stylesheet = parse_detached_author_stylesheet_with_stylo(
            r#"@supports-condition --good { color: red; & { font-weight: bold; } }
               @supports-condition --bad { unknown-thing: invalid; }
               @import "good.css" supports(--good);
               @import "bad.css" supports(--bad);
               @import "plain.css";"#,
            &base,
            QuirksMode::NoQuirks,
        );
        assert_eq!(
            stylesheet_imports_from_native_with_stylo(&stylesheet).urls,
            [
                base.join("good.css").unwrap(),
                base.join("plain.css").unwrap()
            ]
        );
        let lock = SharedRwLock::new();
        let copy = clone_detached_stylesheet_contents_with_stylo(&stylesheet, &lock);
        let guard = lock.read();
        let imports: Vec<_> = native_stylesheet_import_rules(copy.rules(&guard))
            .map(|(index, rule)| {
                (
                    index,
                    rule.read_with(&guard).stylesheet.as_sheet().is_some(),
                )
            })
            .collect();
        assert_eq!(imports, [(2, true), (3, false), (4, true)]);
    }

    #[test]
    fn detached_stylesheet_clone_preserves_import_modifiers() {
        let base = Url::parse("https://example.test/").unwrap();
        let stylesheet = parse_detached_author_stylesheet_with_stylo(
            r#"@import "implicit.css" scope;
               @import "root.css" scope(.card);
               @import "bounded.css" supports((display: block)) scope((.card) to (.stop)) layer(theme) screen;"#,
            &base,
            QuirksMode::NoQuirks,
        );
        let lock = SharedRwLock::new();
        let copy = clone_detached_stylesheet_contents_with_stylo(&stylesheet, &lock);
        let guard = lock.read();
        let serialized: Vec<_> = copy
            .rules(&guard)
            .iter()
            .map(|rule| rule.to_css_string(&guard))
            .collect();
        assert_eq!(
            serialized,
            [
                r#"@import url("implicit.css") scope;"#,
                r#"@import url("root.css") scope((.card));"#,
                r#"@import url("bounded.css") layer(theme) scope((.card) to (.stop)) supports((display: block)) screen;"#,
            ]
        );
    }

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
