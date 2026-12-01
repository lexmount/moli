use std::collections::HashMap;

use style::{
    moli_declaration_block::{
        CssDeclarationBlock as NativeBlock, CssDeclarationEntry, CssMutationProjection,
        CssRemoveResult, CssSetResult, ParsedCssomProperty, declaration_block_css_text,
        declaration_entry, parse_declarations, property_declaration_name, property_value_by_id,
        with_detached_style_context,
    },
    properties::{PropertyDeclarationBlock, PropertyId, SourcePropertyDeclarationUpdate},
    servo_arc::Arc,
    shared_lock::{Locked, SharedRwLock},
};

use crate::CssDeclaredNumericValue;

/// A writable CSSOM block or the immutable block already shared with Stylo.
#[derive(Clone, Debug)]
pub struct CssDeclarationBlock {
    storage: BlockStorage,
    #[expect(
        clippy::box_collection,
        reason = "Keep the field pointer-sized when Typed OM has not written numeric values"
    )]
    typed_numeric_values: Option<Box<HashMap<&'static str, CssDeclaredNumericValue>>>,
}

#[derive(Clone, Debug)]
enum BlockStorage {
    Owned(PropertyDeclarationBlock),
    Published(Arc<Locked<PropertyDeclarationBlock>>),
}

impl BlockStorage {
    fn empty() -> Self {
        Self::Owned(PropertyDeclarationBlock::new())
    }

    fn into_declarations(self) -> PropertyDeclarationBlock {
        match self {
            Self::Owned(block) => block,
            Self::Published(block) => block.read_with(&SharedRwLock::read_only().read()).clone(),
        }
    }
}

impl Default for CssDeclarationBlock {
    fn default() -> Self {
        Self::new(PropertyDeclarationBlock::new())
    }
}

impl PartialEq for CssDeclarationBlock {
    fn eq(&self, other: &Self) -> bool {
        self.typed_numeric_values == other.typed_numeric_values
            && self.with_declarations(|left| other.with_declarations(|right| left == right))
    }
}

impl CssDeclarationBlock {
    pub fn new(block: PropertyDeclarationBlock) -> Self {
        Self {
            storage: BlockStorage::Owned(block),
            typed_numeric_values: None,
        }
    }

    pub fn into_inner(self) -> PropertyDeclarationBlock {
        self.storage.into_declarations()
    }

    pub fn publish(&mut self) -> Arc<Locked<PropertyDeclarationBlock>> {
        if let BlockStorage::Published(block) = &self.storage {
            return block.clone();
        }
        let storage = std::mem::replace(&mut self.storage, BlockStorage::empty());
        // A read-only Stylo lock permits use with the consuming style system's
        // read guard. No selector or stylesheet can mutate these declarations.
        let block = Arc::new(SharedRwLock::read_only().wrap(storage.into_declarations()));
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
        let storage = std::mem::replace(&mut self.storage, BlockStorage::empty());
        let mut block = storage.into_declarations();
        let result = operation(&mut block);
        self.storage = BlockStorage::Owned(block);
        result
    }

    pub fn is_empty(&self) -> bool {
        self.with_declarations(PropertyDeclarationBlock::is_empty)
    }

    pub fn len(&self) -> usize {
        self.with_declarations(PropertyDeclarationBlock::len)
    }

    pub fn css_text(&self) -> String {
        self.with_declarations(declaration_block_css_text)
    }

    pub fn item(&self, index: usize) -> Option<String> {
        self.with_declarations(|block| {
            let (declaration, _) = block.declaration_importance_iter().nth(index)?;
            Some(property_declaration_name(declaration.id()).into_owned())
        })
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

    pub fn affected_names_for_property(name: &str) -> Option<Vec<String>> {
        NativeBlock::affected_names_for_property(name)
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
        if parsed.is_removal()
            && !self.with_declarations(|block| {
                block
                    .first_declaration_to_remove(parsed.property())
                    .is_some()
            })
        {
            return CssMutationProjection::removal(parsed.affected_names(), false);
        }
        let result = self.mutate(|block| parsed.replace_with_projection(block));
        self.forget_typed_numeric_values(&result.affected_names);
        result
    }

    pub fn apply_parsed_property(
        &mut self,
        parsed: ParsedCssomProperty,
        compare_single_declaration: bool,
    ) -> bool {
        if self.typed_numeric_values.is_some() {
            self.forget_typed_numeric_values(&parsed.affected_names());
        }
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
        let result = self.remove_property_by_id(&property);
        if result.changed {
            self.invalidate_typed_numeric_values_for_property(name);
        }
        result
    }

    pub fn typed_numeric_value(&self, name: &str) -> Option<&CssDeclaredNumericValue> {
        let values = self.typed_numeric_values.as_ref()?;
        let key = PropertyId::parse_enabled_for_all_content(name)
            .ok()?
            .longhand_id()?
            .name();
        values.get(key)
    }

    /// Retain the native Typed OM source for a declaration already accepted by Stylo.
    pub fn retain_typed_numeric_value(
        &mut self,
        name: &str,
        value: CssDeclaredNumericValue,
    ) -> bool {
        let valid = match &value {
            CssDeclaredNumericValue::Unit(unit)
            | CssDeclaredNumericValue::RangeRestrictedUnit(unit) => unit.value.is_finite(),
            CssDeclaredNumericValue::Expression(source) => !source.is_empty(),
        };
        if !valid || !self.property_is_declared(name) {
            return false;
        }
        let Some(id) = PropertyId::parse_enabled_for_all_content(name)
            .ok()
            .and_then(|id| id.longhand_id())
        else {
            return false;
        };
        self.typed_numeric_values
            .get_or_insert_with(Default::default)
            .insert(id.name(), value);
        true
    }

    /// Carry metadata across a CSS compatibility rewrite when the
    /// corresponding native declaration survived.
    pub fn retain_unaffected_typed_numeric_values(
        &mut self,
        previous: &Self,
        changed_property: &str,
    ) {
        let Some(previous_values) = previous.typed_numeric_values.as_ref() else {
            return;
        };
        let affected = Self::affected_names_for_property(changed_property).unwrap_or_default();
        for (&name, value) in previous_values.iter() {
            if name != changed_property
                && !affected.iter().any(|affected| affected == name)
                && self.property_is_declared(name)
                && self.property_value(name) == previous.property_value(name)
            {
                self.typed_numeric_values
                    .get_or_insert_with(Default::default)
                    .insert(name, value.clone());
            }
        }
    }

    pub fn invalidate_typed_numeric_values_for_property(&mut self, name: &str) -> bool {
        if self.typed_numeric_values.is_some()
            && let Some(affected) = Self::affected_names_for_property(name)
        {
            return self.forget_typed_numeric_values(&affected);
        }
        false
    }

    fn forget_typed_numeric_values(&mut self, affected: &[String]) -> bool {
        let Some(values) = self.typed_numeric_values.as_mut() else {
            return false;
        };
        let before = values.len();
        for name in affected {
            values.remove(name.as_str());
        }
        let changed = values.len() != before;
        if values.is_empty() {
            self.typed_numeric_values = None;
        }
        changed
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
            "height: 20px; width: 30px;"
        );
    }
}
