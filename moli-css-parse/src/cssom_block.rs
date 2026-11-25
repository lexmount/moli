use std::collections::HashMap;

use crate::CssDeclaredNumericValues;
use style::{
    moli_declaration_block::{
        CssDeclarationBlock as NativeBlock, CssDeclarationEntry, CssMutationProjection,
        CssRemoveResult, CssSetResult, ParsedCssomProperty, declaration_block_css_text,
        declaration_entry, parse_declarations, property_declaration_name, property_value_by_id,
        with_detached_style_context,
    },
    properties::{
        PropertyDeclaration, PropertyDeclarationBlock, PropertyDeclarationId, PropertyId,
        SourcePropertyDeclarationUpdate,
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
    Published(Arc<Locked<PropertyDeclarationBlock>>),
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
            BlockStorage::Published(block) => {
                block.read_with(&SharedRwLock::read_only().read()).clone()
            }
        }
    }

    pub fn publish(&mut self) -> Arc<Locked<PropertyDeclarationBlock>> {
        if let BlockStorage::Published(block) = &self.storage {
            return block.clone();
        }
        // A read-only Stylo lock permits use with the consuming style system's
        // read guard. No selector or stylesheet can mutate these declarations.
        let block = Arc::new(SharedRwLock::read_only().wrap(self.take_declarations()));
        self.storage = BlockStorage::Published(block.clone());
        block
    }

    pub(crate) fn with_declarations<T>(
        &self,
        read: impl FnOnce(&PropertyDeclarationBlock) -> T,
    ) -> T {
        match &self.storage {
            BlockStorage::Owned(block) => read(block),
            BlockStorage::Published(block) => {
                read(block.read_with(&SharedRwLock::read_only().read()))
            }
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
        self.with_declarations(PropertyDeclarationBlock::len)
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
        self.with_declarations(|block| {
            let (declaration, _) = block.declaration_importance_iter().nth(index)?;
            let name = property_declaration_name(declaration.id());
            Some(crate::stylo_cssom_property_name(&name).to_owned())
        })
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

    pub fn style_resolution_text(&self) -> String {
        self.project_style_resolution_names(self.css_text())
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

    /// Copy declarations in the requested order and retain pending substitutions.
    pub fn select_properties<'a>(&self, names: impl IntoIterator<Item = &'a str>) -> Option<Self> {
        let mut selected = self.with_declarations(|source| {
            let mut selected = PropertyDeclarationBlock::new();
            for name in names {
                let property = PropertyId::parse_enabled_for_all_content(name).ok()?;
                let declaration_id = property.as_shorthand().err()?;
                let (declaration, importance) = source.get(declaration_id)?;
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

    /// Retain only native nodes whose pending substitutions cannot survive a
    /// CSSOM text round trip after another longhand replaces part of a shorthand.
    pub fn pending_substitutions(&self) -> Option<Self> {
        self.with_declarations(|source| {
            let mut pending = PropertyDeclarationBlock::new();
            for (declaration, importance) in source.declaration_importance_iter() {
                if matches!(declaration, PropertyDeclaration::WithVariables(..)) {
                    pending.push(declaration.clone(), importance);
                }
            }
            (!pending.is_empty()).then(|| Self::new(pending))
        })
    }

    pub fn restore_pending_substitutions(
        &self,
        block: &mut PropertyDeclarationBlock,
        url_data: &style::stylesheets::UrlExtraData,
    ) {
        let pending = NativeBlock::new(self.with_declarations(Clone::clone));
        pending.restore_pending_substitutions(block, url_data);
    }

    pub fn property_has_unparsed_value(&self, name: &str) -> bool {
        let Ok(property) = PropertyId::parse_enabled_for_all_content(name) else {
            return false;
        };
        self.with_declarations(|block| {
            let unparsed = |id| {
                block.get(id).is_some_and(|(declaration, _)| {
                    matches!(declaration, PropertyDeclaration::WithVariables(..))
                })
            };
            match property.as_shorthand() {
                Ok(shorthand) => shorthand
                    .longhands()
                    .any(|longhand| unparsed(PropertyDeclarationId::Longhand(longhand))),
                Err(id) => unparsed(id),
            }
        })
    }

    pub fn affected_names_for_property(name: &str) -> Option<Vec<String>> {
        let mut names = NativeBlock::affected_names_for_property(name)?;
        names.iter_mut().for_each(project_cssom_name);
        Some(names)
    }

    pub fn set_property(&mut self, name: &str, value: &str, priority: bool) -> CssSetResult {
        self.set_property_with_projection(name, value, priority)
            .set_result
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
        let mut change = if parsed.is_removal()
            && !self.with_declarations(|block| {
                block
                    .first_declaration_to_remove(parsed.property())
                    .is_some()
            }) {
            CssMutationProjection::removal(parsed.affected_names(), false)
        } else {
            self.mutate(|block| parsed.replace_with_projection(block))
        };
        self.forget_typed_numeric_values(&change.affected_names);
        for entry in &mut change.entries {
            project_cssom_name(&mut entry.name);
        }
        change
            .affected_names
            .iter_mut()
            .for_each(project_cssom_name);
        change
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
            let mut expected = oracle.set_property_with_projection(name, value, important);
            for entry in &mut expected.entries {
                project_cssom_name(&mut entry.name);
            }
            expected
                .affected_names
                .iter_mut()
                .for_each(project_cssom_name);
            assert_eq!(
                block.set_property_with_projection(name, value, important),
                expected,
                "{source:?} with {name}: {value:?}",
            );
            assert_eq!(
                block.css_text(),
                project_cssom_declaration_names(oracle.css_text()),
                "{name}: {value:?}"
            );
            assert_eq!(block.remove_property(name), oracle.remove_property(name));
            assert_eq!(
                block.css_text(),
                project_cssom_declaration_names(oracle.css_text())
            );
        }
    }

    #[test]
    fn cssom_mask_axis_names_leave_value_tokens_intact() {
        let text = "mask-position-x: 10px !important; --tokens: \"mask-position-y: keep; mask-position-x: keep\"; mask-position-y: var(--y); --nested: fn(mask-position-x; mask-position-y);";
        assert_eq!(
            project_cssom_declaration_names(text.to_owned()),
            "-webkit-mask-position-x: 10px !important; --tokens: \"mask-position-y: keep; mask-position-x: keep\"; -webkit-mask-position-y: var(--y); --nested: fn(mask-position-x; mask-position-y);"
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
            "height: 20px; width: 30px;"
        );
    }
}
