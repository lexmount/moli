//! Operations on native CSS rules and their child collections.
//!
//! Callers choose the parsing context and validate the rule hierarchy. Before
//! editing, resolve the writable rule after any copy-on-write and ensure that
//! inserted or replacement children use the target tree's lock. Callers handle
//! wrapper rebinding, mutation records and stylesheet notifications as needed.

use super::*;
use style::{counter_style::CounterStyleRule, stylesheets::PageSelectors};

impl NativeStylesheetRule {
    pub(super) fn wrapper_seed(&self, lock: &SharedRwLock) -> LiveStylesheetRuleWrapperSeed {
        let guard = lock.read();
        match self {
            NativeStylesheetRule::Css(CssRule::Style(rule)) => {
                let rule = rule.read_with(&guard);
                LiveStylesheetRuleWrapperSeed::Style {
                    selector_text: cssparser::ToCss::to_css_string(&rule.selectors),
                }
            }
            NativeStylesheetRule::Keyframe(rule) => {
                let rule = rule.read_with(&guard);
                LiveStylesheetRuleWrapperSeed::Keyframe {
                    key_text: rule.selector.to_css_string(),
                }
            }
            NativeStylesheetRule::Css(CssRule::NestedDeclarations(_)) => {
                LiveStylesheetRuleWrapperSeed::NestedDeclarations
            }
            NativeStylesheetRule::Css(CssRule::Media(rule)) => {
                LiveStylesheetRuleWrapperSeed::Media {
                    media_text: rule.media_queries.read_with(&guard).to_css_string(),
                }
            }
            NativeStylesheetRule::Css(CssRule::Page(rule)) => LiveStylesheetRuleWrapperSeed::Page {
                declaration_text: serialize_declaration_block(
                    &rule.read_with(&guard).block,
                    &guard,
                ),
            },
            NativeStylesheetRule::Css(
                rule @ (CssRule::FontFace(_)
                | CssRule::FontFeatureValues(_)
                | CssRule::Margin(_)
                | CssRule::Property(_)),
            ) => LiveStylesheetRuleWrapperSeed::TypedAtRule(rule.rule_type()),
            NativeStylesheetRule::Css(
                rule @ (CssRule::Namespace(_)
                | CssRule::Import(_)
                | CssRule::CustomMedia(_)
                | CssRule::Container(_)
                | CssRule::FontPaletteValues(_)
                | CssRule::CounterStyle(_)
                | CssRule::Keyframes(_)
                | CssRule::Supports(_)
                | CssRule::Document(_)
                | CssRule::LayerBlock(_)
                | CssRule::LayerStatement(_)
                | CssRule::Scope(_)
                | CssRule::StartingStyle(_)
                | CssRule::AppearanceBase(_)
                | CssRule::PositionTry(_)
                | CssRule::ViewTransition(_)),
            ) => LiveStylesheetRuleWrapperSeed::GenericAtRule(rule.rule_type()),
        }
    }

    fn nested_rules(
        &self,
        guard: &SharedRwLockReadGuard<'_>,
    ) -> Option<ServoArc<Locked<CssRules>>> {
        match self {
            Self::Css(CssRule::Style(rule)) => rule.read_with(guard).rules.clone(),
            Self::Css(CssRule::Media(rule)) => Some(rule.rules.clone()),
            Self::Css(CssRule::Container(rule)) => Some(rule.rules.clone()),
            Self::Css(CssRule::Supports(rule)) => Some(rule.rules.clone()),
            Self::Css(CssRule::Page(rule)) => Some(rule.read_with(guard).rules.clone()),
            Self::Css(CssRule::Document(rule)) => Some(rule.rules.clone()),
            Self::Css(CssRule::LayerBlock(rule)) => Some(rule.rules.clone()),
            Self::Css(CssRule::Scope(rule)) => Some(rule.rules.clone()),
            Self::Css(CssRule::StartingStyle(rule)) => Some(rule.rules.clone()),
            Self::Css(CssRule::AppearanceBase(rule)) => Some(rule.rules.clone()),
            _ => None,
        }
    }

    fn ensure_nested_rules(&self, lock: &SharedRwLock) -> Option<ServoArc<Locked<CssRules>>> {
        if let Some(rules) = self.nested_rules(&lock.read()) {
            return Some(rules);
        }
        let Self::Css(CssRule::Style(rule)) = self else {
            return None;
        };
        let mut guard = lock.write();
        Some(
            rule.write_with(&mut guard)
                .rules
                .get_or_insert_with(|| CssRules::new(Vec::new(), lock))
                .clone(),
        )
    }

    pub(super) fn child_rule_count(&self, lock: &SharedRwLock) -> Option<usize> {
        let guard = lock.read();
        if let Self::Css(CssRule::Keyframes(rule)) = self {
            return Some(rule.read_with(&guard).keyframes.len());
        }
        self.nested_rule_count(&guard)
    }

    pub(super) fn nested_rule_count(&self, guard: &SharedRwLockReadGuard<'_>) -> Option<usize> {
        if let Some(rules) = self.nested_rules(guard) {
            return Some(rules.read_with(guard).0.len());
        }
        matches!(self, Self::Css(CssRule::Style(_))).then_some(0)
    }

    pub(super) fn find_keyframe_rule_index(
        &self,
        lock: &SharedRwLock,
        selector: &str,
    ) -> Option<usize> {
        let Self::Css(CssRule::Keyframes(rule)) = self else {
            return None;
        };
        let selector = parse_keyframe_selectors(selector).ok()?;
        let guard = lock.read();
        rule.read_with(&guard)
            .keyframes
            .iter()
            .rposition(|rule| rule.read_with(&guard).selector == selector)
    }

    pub(super) fn parse_nested_rule(
        &self,
        lock: &SharedRwLock,
        contents: &StylesheetContents,
        rule_text: &str,
        index: usize,
        containing_rule_types: CssRuleTypes,
        parse_relative_rule_type: Option<CssRuleType>,
    ) -> Result<CssRule, CssRuleInsertError> {
        let guard = lock.read();
        let empty = CssRules(Vec::new());
        let rules = self.nested_rules(&guard);
        let rules = match &rules {
            Some(rules) => rules.read_with(&guard),
            None if matches!(self, Self::Css(CssRule::Style(_))) => &empty,
            None => return Err(CssRuleInsertError::HierarchyRequest),
        };
        rules
            .parse_rule_for_insert(
                lock,
                rule_text,
                contents,
                index,
                containing_rule_types,
                parse_relative_rule_type,
                None,
                AllowImportRules::No,
            )
            .map_err(Into::into)
    }

    pub(super) fn insert_child(
        &self,
        lock: &SharedRwLock,
        index: usize,
        child: Self,
    ) -> Result<(), CssRuleInsertError> {
        match (self, child) {
            (Self::Css(CssRule::Keyframes(parent)), Self::Keyframe(child)) => {
                let mut guard = lock.write();
                let children = &mut parent.write_with(&mut guard).keyframes;
                if index > children.len() {
                    return Err(CssRuleInsertError::IndexSize);
                }
                children.insert(index, child);
            }
            (_, Self::Css(child)) => {
                let children = self
                    .ensure_nested_rules(lock)
                    .ok_or(CssRuleInsertError::HierarchyRequest)?;
                let mut guard = lock.write();
                let children = &mut children.write_with(&mut guard).0;
                if index > children.len() {
                    return Err(CssRuleInsertError::IndexSize);
                }
                children.insert(index, child);
            }
            _ => return Err(CssRuleInsertError::HierarchyRequest),
        }
        Ok(())
    }

    pub(super) fn remove_child(
        &self,
        lock: &SharedRwLock,
        index: usize,
    ) -> Result<(), CssRuleInsertError> {
        if let Self::Css(CssRule::Keyframes(rule)) = self {
            let mut guard = lock.write();
            let children = &mut rule.write_with(&mut guard).keyframes;
            if index >= children.len() {
                return Err(CssRuleInsertError::IndexSize);
            }
            children.remove(index);
            return Ok(());
        }
        let children = self
            .nested_rules(&lock.read())
            .ok_or(CssRuleInsertError::HierarchyRequest)?;
        let mut guard = lock.write();
        children
            .write_with(&mut guard)
            .remove_rule(index)
            .map_err(Into::into)
    }

    pub(super) fn replace_child(
        &self,
        lock: &SharedRwLock,
        index: usize,
        child: Self,
    ) -> Result<(), CssRuleInsertError> {
        match (self, child) {
            (Self::Css(CssRule::Keyframes(parent)), Self::Keyframe(child)) => {
                let mut guard = lock.write();
                let children = &mut parent.write_with(&mut guard).keyframes;
                *children
                    .get_mut(index)
                    .ok_or(CssRuleInsertError::IndexSize)? = child;
            }
            (_, Self::Css(child)) => {
                let children = self
                    .nested_rules(&lock.read())
                    .ok_or(CssRuleInsertError::HierarchyRequest)?;
                let mut guard = lock.write();
                let children = &mut children.write_with(&mut guard).0;
                *children
                    .get_mut(index)
                    .ok_or(CssRuleInsertError::IndexSize)? = child;
            }
            _ => return Err(CssRuleInsertError::HierarchyRequest),
        }
        Ok(())
    }

    pub(super) fn replace_declarations(
        &self,
        lock: &SharedRwLock,
        declarations: PropertyDeclarationBlock,
    ) -> Result<(), CssRuleInsertError> {
        let block = match self {
            Self::Css(CssRule::Page(rule)) => rule.read_with(&lock.read()).block.clone(),
            Self::Css(CssRule::Margin(rule)) => rule.block.clone(),
            _ => self
                .declaration_block(lock)
                .ok_or(CssRuleInsertError::HierarchyRequest)?,
        };
        *block.write_with(&mut lock.write()) = declarations;
        Ok(())
    }

    pub(super) fn replace_font_face_descriptors(
        &self,
        lock: &SharedRwLock,
        parsed: FontFaceRule,
    ) -> Result<(), CssRuleInsertError> {
        let Self::Css(CssRule::FontFace(rule)) = self else {
            return Err(CssRuleInsertError::HierarchyRequest);
        };
        let mut guard = lock.write();
        let rule = rule.write_with(&mut guard);
        rule.descriptors = parsed.descriptors;
        rule.descriptor_importance = parsed.descriptor_importance;
        Ok(())
    }

    pub(super) fn replace_style_selectors(
        &self,
        lock: &SharedRwLock,
        selectors: SelectorList<SelectorImpl>,
    ) -> Result<(), CssRuleInsertError> {
        let Self::Css(CssRule::Style(rule)) = self else {
            return Err(CssRuleInsertError::HierarchyRequest);
        };
        rule.write_with(&mut lock.write()).selectors = selectors;
        Ok(())
    }

    pub(super) fn replace_page_selectors(
        &self,
        lock: &SharedRwLock,
        selectors: PageSelectors,
    ) -> Result<(), CssRuleInsertError> {
        let Self::Css(CssRule::Page(rule)) = self else {
            return Err(CssRuleInsertError::HierarchyRequest);
        };
        rule.write_with(&mut lock.write()).selectors = selectors;
        Ok(())
    }

    pub(super) fn replace_keyframe_selectors(
        &self,
        lock: &SharedRwLock,
        selectors: KeyframeSelectors,
    ) -> Result<(), CssRuleInsertError> {
        let Self::Keyframe(rule) = self else {
            return Err(CssRuleInsertError::IndexSize);
        };
        rule.write_with(&mut lock.write()).selector = selectors;
        Ok(())
    }

    pub(super) fn replace_keyframes_name(
        &self,
        lock: &SharedRwLock,
        name: &str,
    ) -> Result<(), CssRuleInsertError> {
        let Self::Css(CssRule::Keyframes(rule)) = self else {
            return Err(CssRuleInsertError::HierarchyRequest);
        };
        rule.write_with(&mut lock.write()).name = KeyframesName::from_ident(name);
        Ok(())
    }

    pub(super) fn media_list(
        &self,
        lock: &SharedRwLock,
    ) -> Option<(SharedRwLock, ServoArc<Locked<MediaList>>)> {
        use style::stylesheets::CustomMediaCondition;
        match self {
            Self::Css(CssRule::Media(rule)) => Some((lock.clone(), rule.media_queries.clone())),
            Self::Css(CssRule::Import(rule)) => {
                let guard = lock.read();
                let sheet = rule.read_with(&guard).stylesheet.as_sheet()?;
                Some((sheet.shared_lock.clone(), sheet.media.clone()))
            }
            Self::Css(CssRule::CustomMedia(rule)) => match &rule.condition {
                CustomMediaCondition::MediaList(list) => Some((lock.clone(), list.clone())),
                _ => None,
            },
            _ => None,
        }
    }

    pub(super) fn replace_media(
        &self,
        lock: &SharedRwLock,
        media: MediaList,
    ) -> Result<(), CssRuleInsertError> {
        let (media_lock, list) = self
            .media_list(lock)
            .ok_or(CssRuleInsertError::HierarchyRequest)?;
        *list.write_with(&mut media_lock.write()) = media;
        Ok(())
    }

    pub(super) fn counter_style(&self, lock: &SharedRwLock) -> Option<CounterStyleRule> {
        let Self::Css(CssRule::CounterStyle(rule)) = self else {
            return None;
        };
        Some(rule.read_with(&lock.read()).clone())
    }

    pub(super) fn replace_counter_style(
        &self,
        lock: &SharedRwLock,
        updated: CounterStyleRule,
    ) -> Result<(), CssRuleInsertError> {
        let Self::Css(CssRule::CounterStyle(rule)) = self else {
            return Err(CssRuleInsertError::HierarchyRequest);
        };
        *rule.write_with(&mut lock.write()) = updated;
        Ok(())
    }
}

pub(super) fn with_rule_parser_context<R>(
    contents: &StylesheetContents,
    rule_type: CssRuleType,
    parse_relative_rule_type: Option<CssRuleType>,
    f: impl FnOnce(&mut ParserContext<'_>) -> R,
) -> R {
    let mut context = ParserContext::new(
        contents.origin,
        &contents.url_data,
        Some(rule_type),
        ParsingMode::DEFAULT,
        contents.quirks_mode,
        Cow::Borrowed(&contents.namespaces),
        None,
        None,
        AttrTaint::default(),
    );
    context.nesting_context =
        NestingContext::new(CssRuleTypes::from(rule_type), parse_relative_rule_type);
    f(&mut context)
}

pub(super) fn parse_rule_declarations(
    context: &ParserContext<'_>,
    text: &str,
) -> PropertyDeclarationBlock {
    let mut input = Parser::new(text);
    parse_property_declaration_list(context, &mut input, &[])
}

pub(super) fn parse_rule_selectors(
    context: &ParserContext<'_>,
    text: &str,
) -> Result<SelectorList<SelectorImpl>, CssRuleInsertError> {
    let selector_parser = SelectorParser {
        stylesheet_origin: context.stylesheet_origin,
        namespaces: &context.namespaces,
        url_data: context.url_data,
        for_supports_rule: false,
    };
    Parser::new(text)
        .parse_entirely(|input| {
            SelectorList::parse(
                &selector_parser,
                input,
                context.nesting_context.parse_relative,
            )
        })
        .map_err(|_| CssRuleInsertError::Syntax)
}

pub(super) fn parse_margin_declarations(
    lock: &SharedRwLock,
    contents: &StylesheetContents,
    rule_name: &str,
    descriptors: &str,
) -> Result<PropertyDeclarationBlock, CssRuleInsertError> {
    let rule = CssRules(Vec::new()).parse_rule_for_insert(
        lock,
        &format!("@page {{ {rule_name} {{ {descriptors} }} }}"),
        contents,
        0,
        CssRuleTypes::default(),
        None,
        None,
        AllowImportRules::No,
    )?;
    let CssRule::Page(rule) = rule else {
        return Err(CssRuleInsertError::Syntax);
    };
    let guard = lock.read();
    let Some(CssRule::Margin(rule)) = rule.read_with(&guard).rules.read_with(&guard).0.first()
    else {
        return Err(CssRuleInsertError::Syntax);
    };
    Ok(rule.block.read_with(&guard).clone())
}

pub(super) enum FontFeatureValuesEntryEdit {
    Annotation(style::Atom, SingleValue),
    Ornaments(style::Atom, SingleValue),
    Stylistic(style::Atom, SingleValue),
    Swash(style::Atom, SingleValue),
    CharacterVariant(style::Atom, PairValues),
    Styleset(style::Atom, VectorValues),
}

impl FontFeatureValuesEntryEdit {
    pub(super) fn parse(
        group: FontFeatureValuesMapGroup,
        name: &str,
        values: &[u32],
    ) -> Result<Self, CssRuleInsertError> {
        use FontFeatureValuesMapGroup as Group;
        let name = style::Atom::from(name);
        Ok(match (group, values) {
            (Group::Annotation, [value]) => Self::Annotation(name, SingleValue(*value)),
            (Group::Ornaments, [value]) => Self::Ornaments(name, SingleValue(*value)),
            (Group::Stylistic, [value]) => Self::Stylistic(name, SingleValue(*value)),
            (Group::Swash, [value]) => Self::Swash(name, SingleValue(*value)),
            (Group::CharacterVariant, [first]) => {
                Self::CharacterVariant(name, PairValues(*first, None))
            }
            (Group::CharacterVariant, [first, second]) => {
                Self::CharacterVariant(name, PairValues(*first, Some(*second)))
            }
            (Group::Styleset, [_, ..]) => Self::Styleset(name, VectorValues(values.to_vec())),
            _ => return Err(CssRuleInsertError::Syntax),
        })
    }

    pub(super) fn apply(self, rule: &mut FontFeatureValuesRule) {
        match self {
            Self::Annotation(name, value) => {
                update_font_feature_values_entry(&mut rule.annotation, name, value)
            }
            Self::Ornaments(name, value) => {
                update_font_feature_values_entry(&mut rule.ornaments, name, value)
            }
            Self::Stylistic(name, value) => {
                update_font_feature_values_entry(&mut rule.stylistic, name, value)
            }
            Self::Swash(name, value) => {
                update_font_feature_values_entry(&mut rule.swash, name, value)
            }
            Self::CharacterVariant(name, value) => {
                update_font_feature_values_entry(&mut rule.character_variant, name, value)
            }
            Self::Styleset(name, value) => {
                update_font_feature_values_entry(&mut rule.styleset, name, value)
            }
        }
    }
}

impl FontFeatureValuesMapGroup {
    pub(super) fn delete_entry(self, rule: &mut FontFeatureValuesRule, name: &style::Atom) -> bool {
        match self {
            Self::Annotation => delete_font_feature_values_entry(&mut rule.annotation, name),
            Self::Ornaments => delete_font_feature_values_entry(&mut rule.ornaments, name),
            Self::Stylistic => delete_font_feature_values_entry(&mut rule.stylistic, name),
            Self::Styleset => delete_font_feature_values_entry(&mut rule.styleset, name),
            Self::CharacterVariant => {
                delete_font_feature_values_entry(&mut rule.character_variant, name)
            }
            Self::Swash => delete_font_feature_values_entry(&mut rule.swash, name),
        }
    }

    pub(super) fn is_empty(self, rule: &FontFeatureValuesRule) -> bool {
        match self {
            Self::Annotation => rule.annotation.is_empty(),
            Self::Ornaments => rule.ornaments.is_empty(),
            Self::Stylistic => rule.stylistic.is_empty(),
            Self::Styleset => rule.styleset.is_empty(),
            Self::CharacterVariant => rule.character_variant.is_empty(),
            Self::Swash => rule.swash.is_empty(),
        }
    }

    pub(super) fn clear_entries(self, rule: &mut FontFeatureValuesRule) {
        match self {
            Self::Annotation => rule.annotation.clear(),
            Self::Ornaments => rule.ornaments.clear(),
            Self::Stylistic => rule.stylistic.clear(),
            Self::Styleset => rule.styleset.clear(),
            Self::CharacterVariant => rule.character_variant.clear(),
            Self::Swash => rule.swash.clear(),
        }
    }
}
