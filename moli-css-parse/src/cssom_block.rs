use cssparser::Parser;
use style::{
    moli_declaration_block::{
        CssDeclarationBlock as NativeBlock, CssDeclarationEntry, CssMutationProjection,
        CssRemoveResult, CssSetResult, ParsedCssomProperty, declaration_block_css_text,
        declaration_entry, parse_declarations, property_value_by_id, with_detached_style_context,
    },
    parser::ParserContext,
    properties::{
        PropertyDeclaration, PropertyDeclarationBlock, PropertyDeclarationId, PropertyId,
        SourcePropertyDeclarationUpdate, parse_cssom_declaration_list,
        parse_property_declaration_list,
    },
    servo_arc::Arc,
    shared_lock::{Locked, SharedRwLock},
};

/// A writable CSSOM block or the immutable block already shared with Stylo.
#[derive(Clone, Debug)]
pub struct CssDeclarationBlock(BlockStorage);

#[derive(Clone, Debug)]
enum BlockStorage {
    Owned(PropertyDeclarationBlock),
    Published(Arc<Locked<PropertyDeclarationBlock>>, SharedRwLock),
}

impl Default for CssDeclarationBlock {
    fn default() -> Self {
        Self::new(PropertyDeclarationBlock::new())
    }
}

impl PartialEq for CssDeclarationBlock {
    fn eq(&self, other: &Self) -> bool {
        self.with_declarations(|left| other.with_declarations(|right| left == right))
    }
}

impl CssDeclarationBlock {
    pub fn new(block: PropertyDeclarationBlock) -> Self {
        Self(BlockStorage::Owned(block))
    }

    /// Borrow the declaration already owned by a stylesheet rule.
    pub fn from_shared(block: Arc<Locked<PropertyDeclarationBlock>>, lock: SharedRwLock) -> Self {
        Self(BlockStorage::Published(block, lock))
    }

    /// Parse author source, including the text of a style attribute.
    pub fn parse(text: &str, context: &ParserContext<'_>) -> Self {
        Self::new(parse_property_declaration_list(
            context,
            &mut Parser::new(text),
            &[],
        ))
    }

    /// Parse the replacement supplied to a CSSStyleDeclaration's cssText setter.
    pub fn parse_css_text(text: &str, context: &ParserContext<'_>) -> Self {
        Self::new(parse_cssom_declaration_list(
            context,
            &mut Parser::new(text),
        ))
    }

    pub fn into_inner(self) -> PropertyDeclarationBlock {
        match self.0 {
            BlockStorage::Owned(block) => block,
            BlockStorage::Published(block, lock) => block.read_with(&lock.read()).clone(),
        }
    }

    pub fn publish(&mut self) -> Arc<Locked<PropertyDeclarationBlock>> {
        if let BlockStorage::Published(block, _) = &self.0 {
            return block.clone();
        }
        // A read-only Stylo lock permits use with the consuming style system's
        // read guard. No selector or stylesheet can mutate these declarations.
        let lock = SharedRwLock::read_only();
        let block = Arc::new(lock.wrap(std::mem::take(self).into_inner()));
        self.0 = BlockStorage::Published(block.clone(), lock);
        block
    }

    pub(crate) fn with_declarations<T>(
        &self,
        read: impl FnOnce(&PropertyDeclarationBlock) -> T,
    ) -> T {
        match &self.0 {
            BlockStorage::Owned(block) => read(block),
            BlockStorage::Published(block, lock) => read(block.read_with(&lock.read())),
        }
    }

    fn mutate<T>(&mut self, operation: impl FnOnce(&mut PropertyDeclarationBlock) -> T) -> T {
        let mut block = std::mem::take(self).into_inner();
        let result = operation(&mut block);
        *self = Self::new(block);
        result
    }

    pub fn is_empty(&self) -> bool {
        self.with_declarations(PropertyDeclarationBlock::is_empty)
    }

    pub fn len(&self) -> usize {
        self.with_declarations(PropertyDeclarationBlock::cssom_len)
    }

    pub fn css_text(&self) -> String {
        self.with_declarations(declaration_block_css_text)
    }

    pub fn item(&self, index: usize) -> Option<String> {
        self.with_declarations(|block| block.cssom_item(index).map(std::borrow::Cow::into_owned))
    }

    pub fn entries(&self) -> Vec<CssDeclarationEntry> {
        self.with_declarations(|block| {
            block
                .declaration_importance_iter()
                .filter_map(|(declaration, importance)| declaration_entry(declaration, importance))
                .collect()
        })
    }

    pub fn property_value(&self, name: &str) -> Option<String> {
        let property = PropertyId::parse_enabled_for_all_content(name).ok()?;
        Some(self.with_declarations(|block| property_value_by_id(block, &property)))
    }

    pub fn property_priority(&self, name: &str) -> bool {
        let Ok(property) = PropertyId::parse_enabled_for_all_content(name) else {
            return false;
        };
        self.with_declarations(|block| block.property_priority(&property).important())
    }

    pub fn property_is_declared(&self, name: &str) -> bool {
        let Ok(property) = PropertyId::parse_enabled_for_all_content(name) else {
            return false;
        };
        self.with_declarations(|block| block.first_declaration_to_remove(&property).is_some())
    }

    pub fn shorthand_has_pending_substitutions(&self, name: &str) -> bool {
        let Some(shorthand) = PropertyId::parse_enabled_for_all_content(name)
            .ok()
            .and_then(|property| property.as_shorthand().ok())
        else {
            return false;
        };
        self.with_declarations(|block| {
            shorthand.longhands().any(|longhand| {
                block
                    .get(PropertyDeclarationId::Longhand(longhand))
                    .is_some_and(|(declaration, _)| {
                        matches!(declaration, PropertyDeclaration::WithVariables(..))
                    })
            })
        })
    }

    pub fn affected_names_for_property(name: &str) -> Option<Vec<String>> {
        NativeBlock::affected_names_for_property(name)
    }

    pub fn set_property(&mut self, name: &str, value: &str, priority: bool) -> CssSetResult {
        with_detached_style_context(|context| {
            self.set_property_in_context(name, value, priority, context)
        })
    }

    pub fn set_property_in_context(
        &mut self,
        name: &str,
        value: &str,
        priority: bool,
        context: &ParserContext<'_>,
    ) -> CssSetResult {
        let Some(parsed) = ParsedCssomProperty::parse(name, value, priority, context) else {
            return CssSetResult::ParseError;
        };
        self.set_parsed_property(parsed)
    }

    pub fn set_parsed_property(&mut self, mut parsed: ParsedCssomProperty) -> CssSetResult {
        if parsed.is_removal() {
            return if self.remove_property_by_id(parsed.property()).changed {
                CssSetResult::ChangedPropertySet
            } else {
                CssSetResult::Unchanged
            };
        }
        let mut updates = SourcePropertyDeclarationUpdate::default();
        let changes =
            self.with_declarations(|block| parsed.prepare_cssom_update(block, &mut updates));
        if !changes {
            return CssSetResult::Unchanged;
        }
        let existing = self.with_declarations(|block| {
            block
                .first_declaration_to_remove(parsed.property())
                .is_some()
        });
        self.mutate(|block| parsed.apply_update(block, &mut updates));
        if existing {
            CssSetResult::ModifiedExisting
        } else {
            CssSetResult::ChangedPropertySet
        }
    }

    pub fn set_property_with_projection(
        &mut self,
        name: &str,
        value: &str,
        priority: bool,
    ) -> CssMutationProjection {
        let Some(parsed) = with_detached_style_context(|context| {
            ParsedCssomProperty::parse(name, value, priority, context)
        }) else {
            return CssMutationProjection::parse_error();
        };
        if parsed.is_removal()
            && !self.with_declarations(|block| {
                block
                    .first_declaration_to_remove(parsed.property())
                    .is_some()
            })
        {
            return CssMutationProjection::removal(parsed.affected_names(), false);
        }
        self.mutate(|block| parsed.replace_with_projection(block))
    }

    pub fn apply_parsed_property(
        &mut self,
        parsed: ParsedCssomProperty,
        compare_single_declaration: bool,
    ) -> bool {
        if compare_single_declaration
            && parsed.is_single_declaration()
            && parsed.is_ordinary_declaration_list()
        {
            let mut updates = SourcePropertyDeclarationUpdate::default();
            if self.with_declarations(|block| parsed.prepare_for_update(block, &mut updates)) {
                self.mutate(|block| parsed.apply_update(block, &mut updates));
                return true;
            }
            if self.with_declarations(|block| parsed.has_same_specified_value(block)) {
                return false;
            }
        }
        self.mutate(|block| parsed.replace_expanded_declarations(block));
        true
    }

    pub fn remove_property(&mut self, name: &str) -> CssRemoveResult {
        let Ok(property) = PropertyId::parse_enabled_for_all_content(name) else {
            return CssRemoveResult::default();
        };
        self.remove_property_by_id(&property)
    }

    fn remove_property_by_id(&mut self, property: &PropertyId) -> CssRemoveResult {
        let Some(first) =
            self.with_declarations(|block| block.first_declaration_to_remove(property))
        else {
            return CssRemoveResult::default();
        };
        let old_value = self.with_declarations(|block| property_value_by_id(block, property));
        self.mutate(|block| block.remove_property(property, first));
        CssRemoveResult {
            changed: true,
            old_value: Some(old_value),
        }
    }
}

pub fn parse_declaration_block(text: &str) -> CssDeclarationBlock {
    CssDeclarationBlock::new(parse_declarations(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declaration_projection_matches_the_stylo_mutation_api() {
        crate::ensure_stylo_browser_compat_prefs();
        for (source, name, value, important) in [
            ("width: 10px; color: red", "width", "10px", false),
            ("width: 10px !important", "width", "10px", false),
            ("width: 10px", "width", "10px\u{00a0}", false),
            ("width: 10px", "width", "", false),
            ("color: red", "width", "", false),
            (
                "margin-left: 3px; margin-top: 6px",
                "margin",
                "10px 2px",
                true,
            ),
            (
                "border-image: url(a.png) 3",
                "border",
                "1px solid red",
                false,
            ),
            (
                "background-image: url(a.png)",
                "background-image",
                "url(./a.png)",
                false,
            ),
            (
                "--Token: old !important",
                "--Token",
                "var(--data, red)",
                false,
            ),
            ("--Token: old", "--Token", " ", false),
            ("", "all", "initial", false),
            ("", "all", "var(--values)", true),
        ] {
            let mut block = parse_declaration_block(source);
            let mut oracle = style::moli_declaration_block::parse_declaration_block(source);
            block.publish();
            assert_eq!(
                block.set_property_with_projection(name, value, important),
                oracle.set_property_with_projection(name, value, important),
                "{source:?} with {name}: {value:?}",
            );
            assert_eq!(block.css_text(), oracle.css_text(), "{name}: {value:?}");
            assert_eq!(block.remove_property(name), oracle.remove_property(name));
            assert_eq!(block.css_text(), oracle.css_text());
        }
    }

    #[test]
    fn published_block_keeps_its_values_after_the_next_edit() {
        let mut block = parse_declaration_block("width: 10px; height: 20px;");
        let published = block.publish();
        assert!(Arc::ptr_eq(&published, &block.publish()));
        assert_eq!(block.property_value("width").as_deref(), Some("10px"));
        assert_eq!(
            block.set_property("margin", "", false),
            CssSetResult::Unchanged
        );
        assert!(Arc::ptr_eq(&published, &block.publish()));
        assert!(block.set_property("width", "30px", false) != CssSetResult::ParseError);
        let next = block.publish();
        assert!(!Arc::ptr_eq(&published, &next));
        let lock = SharedRwLock::new();
        let guard = lock.read();
        assert_eq!(
            declaration_block_css_text(published.read_with(&guard)),
            "width: 10px; height: 20px;"
        );
        assert_eq!(
            declaration_block_css_text(next.read_with(&guard)),
            "width: 30px; height: 20px;"
        );
    }

    #[test]
    fn edits_preserve_pending_sources_and_separate_values_from_priority() {
        let mut block = parse_declaration_block("margin: var(--gap) !important; color: red;");
        assert_eq!(
            block.property_value("margin").as_deref(),
            Some("var(--gap)")
        );
        assert_eq!(block.property_value("margin-top").as_deref(), Some(""));
        assert!(block.property_priority("margin-top"));
        assert!(block.property_is_declared("margin-top"));
        block.publish();
        block.set_property("overflow", "overlay", false);
        assert_eq!(
            block.property_value("margin").as_deref(),
            Some("var(--gap)")
        );
        let round_trip = parse_declaration_block(&block.css_text());
        assert_eq!(
            round_trip.property_value("margin").as_deref(),
            Some("var(--gap)")
        );
        assert!(round_trip.property_priority("margin"));
        block.set_property("margin-left", "2px", true);
        assert_eq!(block.property_value("margin").as_deref(), Some(""));
        assert!(block.property_priority("margin"));
        block.remove_property("margin-right");
        assert!(!block.property_priority("margin"));
        assert!(!block.property_is_declared("margin-right"));
        block.set_property("margin", "var(--gap)", true);
        assert_eq!(
            block.property_value("margin").as_deref(),
            Some("var(--gap)")
        );
        assert!(block.property_priority("margin"));
    }

    #[test]
    fn replacing_css_text_and_setting_a_property_use_distinct_cascade_rules() {
        with_detached_style_context(|context| {
            let mut block = CssDeclarationBlock::parse_css_text(
                "color: red !important; width: 10px; color: blue;",
                context,
            );
            assert_eq!(block.css_text(), "width: 10px; color: red !important;");
            assert_eq!(
                block.set_property("color", "blue", false),
                CssSetResult::ModifiedExisting
            );
            assert_eq!(block.css_text(), "width: 10px; color: blue;");
            assert_eq!(
                block.set_property("--test", "x; color: red", false),
                CssSetResult::ParseError
            );
            assert_eq!(
                block.set_property("color", "red !important", false),
                CssSetResult::ParseError
            );
        });
    }

    #[test]
    fn all_is_enumerated_in_author_order_and_excludes_unaffected_properties() {
        with_detached_style_context(|context| {
            let text = "color: red; all: initial; --Token: mask-position-x; direction: rtl;";
            let authored = CssDeclarationBlock::parse(text, context);
            let mut css_text = CssDeclarationBlock::parse_css_text(text, context);
            assert_eq!(authored.len(), 4);
            assert_eq!(css_text.len(), 3);
            assert_eq!(css_text.item(0).as_deref(), Some("all"));
            assert_eq!(css_text.property_value("color").as_deref(), Some("initial"));
            assert!(!css_text.property_priority("color"));
            css_text.set_property("color", "red", false);
            assert_eq!(css_text.property_value("all").as_deref(), Some(""));
            css_text.set_property("all", "inherit", true);
            assert_eq!(
                css_text.css_text(),
                "all: inherit !important; --Token: mask-position-x; direction: rtl;"
            );
            assert_eq!(
                css_text.remove_property("all").old_value.as_deref(),
                Some("inherit")
            );
            assert_eq!(css_text.len(), 2);
        });
    }

    #[test]
    fn context_controls_urls_quirks_and_keyframes() {
        use style::{
            context::QuirksMode,
            moli_declaration_block::style_context,
            stylesheets::{CssRuleType, Origin, UrlExtraData},
        };
        use style_traits::ParsingMode;

        let first = UrlExtraData::from(url::Url::parse("https://example.test/first/").unwrap());
        let second = UrlExtraData::from(url::Url::parse("https://example.test/second/").unwrap());
        let standards = style_context(&first, QuirksMode::NoQuirks);
        let quirks = style_context(&second, QuirksMode::Quirks);
        let first_image = CssDeclarationBlock::parse("background-image: url(test.png)", &standards);
        let second_image = CssDeclarationBlock::parse("background-image: url(test.png)", &quirks);
        assert_eq!(first_image.css_text(), second_image.css_text());
        assert!(first_image != second_image);
        assert!(CssDeclarationBlock::parse("width: 10", &standards).is_empty());
        assert_eq!(
            CssDeclarationBlock::parse("width: 10", &quirks).css_text(),
            "width: 10px;"
        );

        let keyframe = ParserContext::new(
            Origin::Author,
            &first,
            Some(CssRuleType::Keyframe),
            ParsingMode::DEFAULT,
            QuirksMode::NoQuirks,
            Default::default(),
            None,
            None,
            Default::default(),
        );
        let mut block =
            CssDeclarationBlock::parse_css_text("opacity: .2 !important; color: red", &keyframe);
        assert!(!block.property_is_declared("opacity"));
        assert_eq!(
            block.set_property_in_context("opacity", ".5", true, &keyframe),
            CssSetResult::ChangedPropertySet
        );
        assert!(block.property_priority("opacity"));
    }
}
