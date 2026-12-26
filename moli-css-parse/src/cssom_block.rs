use cssparser::Parser;
use style::{
    moli_declaration_block::{
        CssRemoveResult, CssSetResult, ParsedCssomProperty, declaration_block_css_text,
        parse_declarations, property_value_by_id, with_detached_style_context,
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

    /// Inspect parsed declarations without copying the block or serializing CSS text.
    pub fn with_declarations<T>(&self, read: impl FnOnce(&PropertyDeclarationBlock) -> T) -> T {
        match &self.0 {
            BlockStorage::Owned(block) => read(block),
            BlockStorage::Published(block, lock) => read(block.read_with(&lock.read())),
        }
    }

    fn mutate<T>(&mut self, operation: impl FnOnce(&mut PropertyDeclarationBlock) -> T) -> T {
        if let BlockStorage::Owned(block) = &mut self.0 {
            return operation(block);
        }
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
        self.with_declarations(|source| {
            let mut selected = PropertyDeclarationBlock::new();
            for name in names {
                let property = PropertyId::parse_enabled_for_all_content(name).ok()?;
                let id = property.as_shorthand().err()?;
                let (declaration, importance) = source.get(id)?;
                selected.push(declaration.clone(), importance);
            }
            Some(Self::new(selected))
        })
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

    fn parse_css_text(text: &str) -> CssDeclarationBlock {
        crate::ensure_stylo_browser_compat_prefs();
        with_detached_style_context(|context| CssDeclarationBlock::parse_css_text(text, context))
    }

    #[test]
    fn escaped_custom_property_names_and_values_round_trip_through_css_text() {
        let mut block = parse_css_text("");
        assert_eq!(
            block.set_property("--x", "Hello; world!", false),
            CssSetResult::ParseError
        );
        assert_eq!(
            block.set_property("cont", "unknown", false),
            CssSetResult::ParseError
        );
        for (name, value) in [(r"--a;b", r"Hello\; world\!"), (r"--\", "other")] {
            assert_eq!(
                block.set_property(name, value, false),
                CssSetResult::ChangedPropertySet
            );
        }
        let text = block.css_text();
        assert_eq!(text, r"--a\;b: Hello\; world\!; --\\: other;");
        let parsed = parse_css_text(&text);
        assert_eq!(parsed.len(), 2);
        assert_eq!(
            parsed.property_value("--a;b").as_deref(),
            Some(r"Hello\; world\!")
        );
        assert_eq!(parsed.property_value(r"--\").as_deref(), Some("other"));
    }

    #[test]
    fn specified_values_use_the_property_grammar_for_numbers_and_keywords() {
        for (input, expected) in [
            (
                "width: 0; height: 0; top: -0; left: 0; color: 0;",
                "width: 0px; height: 0px; top: 0px; left: 0px;",
            ),
            ("flex-basis: 0;", "flex-basis: 0px;"),
            (
                "flex: initial; flex-basis: 0px; flex-shrink: 2;",
                "flex-grow: initial; flex-basis: 0px; flex-shrink: 2;",
            ),
            (
                "flex: initial; flex-basis: initial; flex-shrink: initial;",
                "flex: initial;",
            ),
            (
                r"width: \69 nherit/**/; height: unset auto;",
                "width: inherit;",
            ),
        ] {
            assert_eq!(parse_css_text(input).css_text(), expected, "{input}");
        }
        let flex = parse_css_text("flex: 0;");
        assert_eq!(flex.property_value("flex-grow").as_deref(), Some("0"));
        assert_eq!(flex.property_value("flex-basis").as_deref(), Some("0%"));
    }

    #[test]
    fn pending_shorthand_components_survive_partial_overrides() {
        for (input, expected) in [
            (
                "margin: var(--prop); margin-top: 10px;",
                "margin-right: ; margin-bottom: ; margin-left: ; margin-top: 10px;",
            ),
            (
                "border-width: var(--width); border-left-width: 3px;",
                "border-top-width: ; border-right-width: ; border-bottom-width: ; border-left-width: 3px;",
            ),
        ] {
            assert_eq!(parse_css_text(input).css_text(), expected, "{input}");
        }
        let border = parse_css_text("border: var(--edge); border-top: 1px;");
        assert!(border.property_has_unparsed_value("border-right-width"));
        assert!(border.property_has_unparsed_value("border-image-source"));
        assert!(!border.property_has_unparsed_value("border-top-width"));
        assert_eq!(
            border.property_value("border-top-width").as_deref(),
            Some("1px")
        );
        assert_eq!(
            border.property_value("border-right-width").as_deref(),
            Some("")
        );
    }

    #[test]
    fn shorthand_components_follow_the_complete_property_grammar() {
        for (source, property, expected) in [
            (
                "background: url(bg.png) no-repeat green;",
                "background-color",
                "green",
            ),
            (
                "background: linear-gradient(red, blue) #0f0;",
                "background-color",
                "rgb(0, 255, 0)",
            ),
            (
                "background: left / cover rgb(1, 2, 3);",
                "background-color",
                "rgb(1, 2, 3)",
            ),
            ("border: solid thick red;", "border-top-width", "thick"),
            ("border: 5px DOTTED red;", "border-left-style", "dotted"),
            (
                "border: solid rgb(1, 2, 3);",
                "border-right-color",
                "rgb(1, 2, 3)",
            ),
        ] {
            assert_eq!(
                parse_css_text(source).property_value(property).as_deref(),
                Some(expected),
                "{source}"
            );
        }
        let border = parse_css_text(r"border: 2px s\6flid color-mix(in srgb, red, blue);");
        assert_eq!(
            border.property_value("border-top-width").as_deref(),
            Some("2px")
        );
        assert_eq!(
            border.property_value("border-top-style").as_deref(),
            Some("solid")
        );
        assert!(
            border
                .property_value("border-top-color")
                .unwrap()
                .starts_with("color-mix(")
        );
        for invalid in ["border: 4deg solid red;", "border: dotted solid;"] {
            assert!(parse_css_text(invalid).is_empty(), "{invalid}");
        }
    }

    #[test]
    fn shorthands_preserve_nested_component_boundaries() {
        for (property, value) in [
            ("margin", "calc(10px + 5px) var(--gap, 1px 2px)"),
            (
                "box-shadow",
                "1px 1px menutext, 2px 2px linktext, inset var(--shadow, 1px, 2px)",
            ),
            ("font", "var(--font, 16px/2) / var(--line, 1.5) Ahem"),
        ] {
            let mut block = parse_css_text("");
            assert_eq!(
                block.set_property(property, value, false),
                CssSetResult::ChangedPropertySet
            );
            assert_eq!(
                block.property_value(property).as_deref(),
                Some(value),
                "{property}"
            );
        }
        let font = parse_css_text(r#"font: italic small-caps bold 16px /2 "A,B", serif;"#);
        assert_eq!(font.property_value("font-size").as_deref(), Some("16px"));
        assert_eq!(font.property_value("line-height").as_deref(), Some("2"));
        assert_eq!(
            font.property_value("font-family").as_deref(),
            Some(r#""A,B", serif"#)
        );
        assert!(parse_css_text("box-shadow: 1px 1px,;").is_empty());
    }

    #[test]
    fn css_text_respects_logical_margin_group_boundaries() {
        let separated = parse_css_text(
            "margin: 10px; margin-inline: 10px; margin-block: 10px; margin-inline-end: 10px; margin-bottom: 10px;",
        );
        assert_eq!(
            separated.css_text(),
            "margin-top: 10px; margin-right: 10px; margin-left: 10px; margin-inline-start: 10px; margin-block: 10px; margin-inline-end: 10px; margin-bottom: 10px;"
        );
        let grouped = parse_css_text(
            "margin-top: 10px; margin-left: 10px; margin-right: 10px; margin-bottom: 10px; margin-inline-start: 10px; margin-inline-end: 10px; margin-block-start: 10px; margin-block-end: 10px;",
        );
        assert_eq!(
            grouped.css_text(),
            "margin: 10px; margin-inline: 10px; margin-block: 10px;"
        );
    }

    #[test]
    fn css_text_combines_longhands_into_shorthands() {
        let block = parse_css_text(
            "outline-width: 2px; outline-style: dotted; outline-color: blue; \
             list-style-type: circle; list-style-position: inside; list-style-image: none; \
             overscroll-behavior-x: contain; overscroll-behavior-y: contain; \
             padding-top: 1px; padding-right: 2px; padding-bottom: 3px; padding-left: 4px;",
        );
        assert_eq!(
            block.css_text(),
            "outline: blue dotted 2px; list-style: inside circle; overscroll-behavior: contain; padding: 1px 2px 3px 4px;"
        );
    }

    #[test]
    fn css_text_canonicalizes_border_shorthands() {
        let cases = [
            ("border: 1px; border-top: 1px;", "border: 1px;"),
            (
                "border-top: 1px; border-right: 1px; border-bottom: 1px; border-left: 1px; border-image: none;",
                "border: 1px;",
            ),
            (
                "border-top: 1px; border-right: 2px; border-bottom: 3px; border-left: 4px;",
                "border-width: 1px 2px 3px 4px; border-style: none; border-color: currentcolor;",
            ),
            (
                "border-top-width: 1px; border-top-style: none; border-top-color: currentcolor; border-right-width: 1px; border-right-style: none; border-right-color: currentcolor; border-bottom-width: 1px; border-bottom-style: none; border-bottom-color: currentcolor; border-left-width: 1px; border-left-style: none; border-left-color: currentcolor; border-image: none;",
                "border: 1px;",
            ),
            (
                "border-top-width: 1px; border-right-width: 1px; border-bottom-width: 1px; border-left-width: 1px; border-top-style: none; border-right-style: none; border-bottom-style: none; border-left-style: none; border-top-color: currentcolor; border-right-color: currentcolor; border-bottom-color: currentcolor; border-left-color: currentcolor; border-image: none;",
                "border: 1px;",
            ),
            (
                "border-width: 1px; border-top-style: none; border-right-style: none; border-bottom-style: none; border-left-style: none; border-top-color: currentcolor; border-right-color: currentcolor; border-bottom-color: currentcolor; border-left-color: currentcolor; border-image: none;",
                "border: 1px;",
            ),
            (
                "border-width: 1px; border-top-style: none; border-right-style: none; border-bottom-style: none; border-left-style: none; border-top-color: currentcolor; border-right-color: currentcolor; border-bottom-color: currentcolor; border-left-color: currentcolor;",
                "border-width: 1px; border-style: none; border-color: currentcolor;",
            ),
            (
                "border: 1px; border-top: 2px;",
                "border-width: 2px 1px 1px; border-style: none; border-color: currentcolor; border-image: none;",
            ),
            (
                "border-top-width: 1px; border-top-style: none; border-top-color: red; border-right-width: 1px; border-right-style: none; border-right-color: currentcolor; border-bottom-width: 1px; border-bottom-style: none; border-bottom-color: currentcolor; border-left-width: 1px; border-left-style: none; border-left-color: currentcolor;",
                "border-width: 1px; border-style: none; border-color: red currentcolor currentcolor;",
            ),
            (
                "border-width: 1px; border-top-style: none; border-right-style: none; border-bottom-style: none; border-left-style: none; border-top-color: red; border-right-color: currentcolor; border-bottom-color: currentcolor; border-left-color: currentcolor;",
                "border-width: 1px; border-style: none; border-color: red currentcolor currentcolor;",
            ),
            (
                "border: 1px; border-top: 1px !important;",
                "border-right: 1px; border-bottom: 1px; border-left: 1px; border-image: none; border-top: 1px !important;",
            ),
            (
                "border: 1px; border-top-color: red;",
                "border-width: 1px; border-style: none; border-color: red currentcolor currentcolor; border-image: none;",
            ),
            ("border: solid; border-style: dotted;", "border: dotted;"),
        ];

        for (input, expected) in cases {
            assert_eq!(parse_css_text(input).css_text(), expected, "{input}");
        }
    }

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
    fn edits_detach_one_published_copy_and_keep_the_original_declarations() {
        let mut source = parse_declaration_block("width: 10px; height: 20px;");
        let published = source.publish();
        let mut copy = source.clone();
        assert!(Arc::ptr_eq(&published, &copy.publish()));
        copy.set_property("width", "30px", true);
        assert!(matches!(copy.0, BlockStorage::Owned(_)));
        copy.remove_property("height");
        copy.set_property("color", "blue", false);
        assert!(copy.property_priority("width"));
        assert!(!copy.property_is_declared("height"));
        assert_eq!(copy.property_value("color").as_deref(), Some("blue"));
        assert_eq!(source.css_text(), "width: 10px; height: 20px;");
        assert!(Arc::ptr_eq(&published, &source.publish()));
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
