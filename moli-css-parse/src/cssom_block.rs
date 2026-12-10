use std::collections::HashMap;

use crate::CssDeclaredNumericValues;
use cssparser::Parser;
use style::{
    moli_declaration_block::{
        CssDeclarationBlock as NativeBlock, CssDeclarationEntry, CssRemoveResult, CssSetResult,
        ParsedCssomProperty, declaration_block_css_text, declaration_entry, parse_declarations,
        property_value_by_id, with_detached_style_context,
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
pub struct CssDeclarationBlock {
    storage: BlockStorage,
    pub(crate) typed_numeric: HashMap<&'static str, CssDeclaredNumericValues>,
}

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
        self.typed_numeric == other.typed_numeric
            && self.with_declarations(|left| other.with_declarations(|right| left == right))
    }
}

impl CssDeclarationBlock {
    pub fn new(block: PropertyDeclarationBlock) -> Self {
        Self {
            storage: BlockStorage::Owned(block),
            typed_numeric: HashMap::new(),
        }
    }

    /// Borrow the declaration already owned by a stylesheet rule.
    pub fn from_shared(block: Arc<Locked<PropertyDeclarationBlock>>, lock: SharedRwLock) -> Self {
        Self {
            storage: BlockStorage::Published(block, lock),
            typed_numeric: HashMap::new(),
        }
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
        Self::owned_declarations(self.storage)
    }

    pub(crate) fn take_declarations(&mut self) -> PropertyDeclarationBlock {
        let storage = std::mem::replace(
            &mut self.storage,
            BlockStorage::Owned(PropertyDeclarationBlock::new()),
        );
        Self::owned_declarations(storage)
    }

    pub(crate) fn set_declarations(&mut self, block: PropertyDeclarationBlock) {
        self.storage = BlockStorage::Owned(block);
    }

    fn owned_declarations(storage: BlockStorage) -> PropertyDeclarationBlock {
        match storage {
            BlockStorage::Owned(block) => block,
            BlockStorage::Published(block, lock) => block.read_with(&lock.read()).clone(),
        }
    }

    pub fn make_owned(&mut self) {
        if matches!(self.storage, BlockStorage::Published(..)) {
            let declarations = self.take_declarations();
            self.set_declarations(declarations);
        }
    }

    pub fn publish(&mut self) -> Arc<Locked<PropertyDeclarationBlock>> {
        if let BlockStorage::Published(block, _) = &self.storage {
            return block.clone();
        }
        // A read-only Stylo lock permits use with the consuming style system's
        // read guard. No selector or stylesheet can mutate these declarations.
        let lock = SharedRwLock::read_only();
        let block = Arc::new(lock.wrap(self.take_declarations()));
        self.storage = BlockStorage::Published(block.clone(), lock);
        block
    }

    /// Inspect parsed declarations without copying the block or serializing CSS text.
    pub fn with_declarations<T>(&self, read: impl FnOnce(&PropertyDeclarationBlock) -> T) -> T {
        match &self.storage {
            BlockStorage::Owned(block) => read(block),
            BlockStorage::Published(block, lock) => read(block.read_with(&lock.read())),
        }
    }

    fn mutate<T>(&mut self, operation: impl FnOnce(&mut PropertyDeclarationBlock) -> T) -> T {
        let mut block = self.take_declarations();
        let result = operation(&mut block);
        self.set_declarations(block);
        result
    }

    pub fn is_empty(&self) -> bool {
        self.with_declarations(PropertyDeclarationBlock::is_empty)
    }

    pub fn len(&self) -> usize {
        self.with_declarations(PropertyDeclarationBlock::cssom_len)
    }

    pub fn css_text(&self) -> String {
        let text = self.with_declarations(declaration_block_css_text);
        if self.property_is_declared("mask-position-x")
            || self.property_is_declared("mask-position-y")
        {
            project_cssom_declaration_names(text)
        } else {
            text
        }
    }

    pub fn item(&self, index: usize) -> Option<String> {
        self.with_declarations(|block| block.cssom_item(index).map(std::borrow::Cow::into_owned))
    }

    /// Preserve the native grammar when CSSOM text is reused as style input.
    pub fn project_style_resolution_names(&self, text: String) -> String {
        let legacy = self.with_declarations(|block| {
            let (declaration, importance) = block.get(PropertyDeclarationId::Longhand(
                style::properties::LonghandId::MaskComposite,
            ))?;
            let mut selected = PropertyDeclarationBlock::new();
            selected.push(declaration.clone(), importance);
            Some(NativeBlock::new(selected))
        });
        if let Some(block) = legacy {
            block.project_style_resolution_names(text)
        } else {
            text
        }
    }

    pub fn entries(&self) -> Vec<CssDeclarationEntry> {
        self.with_declarations(|block| {
            block
                .declaration_importance_iter()
                .filter_map(|(declaration, importance)| declaration_entry(declaration, importance))
                .map(|mut entry| {
                    project_cssom_name(&mut entry.name);
                    entry
                })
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

    /// Check for pending variable substitution, including shorthand components.
    pub fn property_has_unparsed_value(&self, name: &str) -> bool {
        let Ok(property) = PropertyId::parse_enabled_for_all_content(name) else {
            return false;
        };
        self.with_declarations(|block| {
            let is_unparsed = |id| {
                block.get(id).is_some_and(|(declaration, _)| {
                    matches!(declaration, PropertyDeclaration::WithVariables(..))
                })
            };
            match property.as_shorthand() {
                Ok(shorthand) => shorthand
                    .longhands()
                    .map(PropertyDeclarationId::Longhand)
                    .any(is_unparsed),
                Err(id) => is_unparsed(id),
            }
        })
    }

    /// Copy declarations in the requested order, preserving native values.
    /// A missing property or a shorthand makes the entire selection fail.
    pub fn select_properties<'a>(&self, names: impl IntoIterator<Item = &'a str>) -> Option<Self> {
        let mut selected = self.with_declarations(|source| {
            let mut selected = PropertyDeclarationBlock::new();
            for name in names {
                let property = PropertyId::parse_enabled_for_all_content(name).ok()?;
                let id = property.as_shorthand().err()?;
                let (declaration, importance) = source.get(id)?;
                selected.push(declaration.clone(), importance);
            }
            Some(Self::new(selected))
        })?;
        selected.typed_numeric = self
            .typed_numeric
            .iter()
            .filter(|(name, _)| selected.property_is_declared(name))
            .map(|(&name, value)| (name, value.clone()))
            .collect();
        Some(selected)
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
        let typed_count = self.typed_numeric.len();
        if typed_count != 0 {
            self.forget_typed_numeric_values(&parsed.affected_names());
        }
        let typed_changed = self.typed_numeric.len() != typed_count;
        if parsed.is_removal() {
            return if self.remove_property_by_id(parsed.property()).changed {
                CssSetResult::ChangedPropertySet
            } else if typed_changed {
                CssSetResult::ModifiedExisting
            } else {
                CssSetResult::Unchanged
            };
        }
        let mut updates = SourcePropertyDeclarationUpdate::default();
        let changes =
            self.with_declarations(|block| parsed.prepare_cssom_update(block, &mut updates));
        if !changes {
            return if typed_changed {
                CssSetResult::ModifiedExisting
            } else {
                CssSetResult::Unchanged
            };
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

    pub(crate) fn affected_names_for_property(name: &str) -> Option<Vec<String>> {
        with_detached_style_context(|context| {
            ParsedCssomProperty::parse(name, "", false, context)
                .map(|property| property.affected_names())
        })
    }

    pub fn restore_typed_numeric_values(&mut self, previous: &Self) {
        if previous.has_typed_numeric_values()
            && self.with_declarations(|current| previous.with_declarations(|old| current == old))
        {
            self.typed_numeric.clone_from(&previous.typed_numeric);
        }
    }

    pub fn remove_property(&mut self, name: &str) -> CssRemoveResult {
        let Ok(property) = PropertyId::parse_enabled_for_all_content(name) else {
            return CssRemoveResult::default();
        };
        let change = self.remove_property_by_id(&property);
        self.invalidate_typed_numeric_values_for_property(name);
        change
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

/// Replace a native property name with its public CSSOM spelling when needed.
pub fn project_cssom_name(name: &mut String) {
    let public = crate::stylo_cssom_property_name(name);
    if public != name.as_str() {
        *name = public.to_owned();
    }
}

/// Change only declaration-name token ranges in native serialization. Values
/// stay byte-for-byte intact, including custom tokens and pending substitution.
fn project_cssom_declaration_names(mut text: String) -> String {
    let mut parser = cssparser::Parser::new(&text);
    let mut declaration_start = true;
    let mut replacements = Vec::new();
    loop {
        let start = parser.position().byte_index();
        let Ok(token) = parser.next_including_whitespace_and_comments().cloned() else {
            break;
        };
        match token {
            cssparser::Token::WhiteSpace(_) | cssparser::Token::Comment(_) => {}
            cssparser::Token::Semicolon => declaration_start = true,
            cssparser::Token::Ident(name) if declaration_start => {
                let public = crate::stylo_cssom_property_name(&name);
                if public != name.as_ref() {
                    replacements.push((start..parser.position().byte_index(), public.to_owned()));
                }
                declaration_start = false;
            }
            _ => declaration_start = false,
        }
    }
    drop(parser);
    for (range, name) in replacements.into_iter().rev() {
        text.replace_range(range, &name);
    }
    text
}

pub fn parse_declaration_block(text: &str) -> CssDeclarationBlock {
    CssDeclarationBlock::new(parse_declarations(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_declarations_preserve_priority_order_and_pending_substitution() {
        let mut source = parse_declaration_block(
            "color: red; margin: var(--gap) !important; --gap: 4px; display: block;",
        );
        let snapshot = source.publish();
        let mut selected = source
            .select_properties(["--gap", "margin-left", "color"])
            .unwrap();
        assert_eq!(selected.len(), 3);
        assert_eq!(selected.item(0).as_deref(), Some("--gap"));
        assert_eq!(selected.item(1).as_deref(), Some("margin-left"));
        assert!(selected.property_priority("margin-left"));
        assert!(selected.property_has_unparsed_value("margin-left"));
        assert!(source.property_has_unparsed_value("margin"));
        assert!(!selected.property_has_unparsed_value("color"));
        assert!(!selected.property_is_declared("display"));
        selected.set_property("color", "blue", false);
        assert_eq!(source.property_value("color").as_deref(), Some("red"));
        assert_eq!(selected.property_value("color").as_deref(), Some("blue"));
        assert!(Arc::ptr_eq(&snapshot, &source.publish()));
    }

    #[test]
    fn declaration_selection_requires_every_requested_longhand() {
        let block = parse_declaration_block("margin: 1px; color: red;");
        for invalid in ["margin", "font-size", "--missing", "unknown-name"] {
            assert!(
                block.select_properties(["color", invalid]).is_none(),
                "{invalid}"
            );
        }
        assert!(block.select_properties([]).unwrap().is_empty());
        assert_eq!(
            block
                .select_properties(["margin-left"])
                .unwrap()
                .property_value("margin-left")
                .as_deref(),
            Some("1px")
        );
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
    fn css_text_compacts_redundant_longhands_without_reordering_unaffected_properties() {
        with_detached_style_context(|context| {
            let block = CssDeclarationBlock::parse_css_text(
                "width: 100px; --a: a; all: inherit; --b: b; height: inherit; direction: rtl; unicode-bidi: plaintext;",
                context,
            );
            assert_eq!(
                block.css_text(),
                "--a: a; all: inherit; --b: b; direction: rtl; unicode-bidi: plaintext;"
            );
            assert_eq!(block.property_value("height").as_deref(), Some("inherit"));
            let pending = CssDeclarationBlock::parse_css_text(
                "all: var(--value); height: var(--value);",
                context,
            );
            assert_eq!(
                pending.css_text(),
                "all: var(--value); height: var(--value);"
            );
        });
    }

    #[test]
    fn font_family_round_trip_preserves_literal_generic_names() {
        with_detached_style_context(|context| {
            let families = r#""math", "ui-serif", "ui-rounded", serif"#;
            let mut block = CssDeclarationBlock::default();
            block.set_property("font-family", families, false);
            let parsed = CssDeclarationBlock::parse(&block.css_text(), context);
            assert_eq!(
                parsed.property_value("font-family").as_deref(),
                Some(families)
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
