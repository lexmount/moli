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
pub struct CssDeclarationBlock(BlockStorage);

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
        self.with_declarations(|left| other.with_declarations(|right| left == right))
    }
}

impl CssDeclarationBlock {
    pub fn new(block: PropertyDeclarationBlock) -> Self {
        Self(BlockStorage::Owned(block))
    }

    pub fn into_inner(self) -> PropertyDeclarationBlock {
        match self.0 {
            BlockStorage::Owned(block) => block,
            BlockStorage::Published(block) => {
                block.read_with(&SharedRwLock::read_only().read()).clone()
            }
        }
    }

    pub fn publish(&mut self) -> Arc<Locked<PropertyDeclarationBlock>> {
        if let BlockStorage::Published(block) = &self.0 {
            return block.clone();
        }
        // A read-only Stylo lock permits use with the consuming style system's
        // read guard. No selector or stylesheet can mutate these declarations.
        let block = Arc::new(SharedRwLock::read_only().wrap(std::mem::take(self).into_inner()));
        self.0 = BlockStorage::Published(block.clone());
        block
    }

    pub(crate) fn with_declarations<T>(
        &self,
        read: impl FnOnce(&PropertyDeclarationBlock) -> T,
    ) -> T {
        match &self.0 {
            BlockStorage::Owned(block) => read(block),
            BlockStorage::Published(block) => {
                read(block.read_with(&SharedRwLock::read_only().read()))
            }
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
            let mut name = property_declaration_name(declaration.id()).into_owned();
            project_cssom_name(&mut name);
            Some(name)
        })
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

/// Use the public spelling for native mask axis identifiers.
pub fn project_cssom_name(name: &mut String) {
    match name.as_str() {
        "mask-position-x" => *name = "-webkit-mask-position-x".to_owned(),
        "mask-position-y" => *name = "-webkit-mask-position-y".to_owned(),
        _ => {}
    }
}

fn project_cssom_declaration_names(mut text: String) -> String {
    let replacements = {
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
                    let mut public_name = name.to_string();
                    project_cssom_name(&mut public_name);
                    if public_name != name.as_ref() {
                        replacements.push((start..parser.position().byte_index(), public_name));
                    }
                    declaration_start = false;
                }
                _ => declaration_start = false,
            }
        }
        replacements
    };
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
